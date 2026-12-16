//! 文件监视。防抖后记录文件大小，稳定满三秒才交给整理流程。
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

use futures::stream::{FuturesUnordered, StreamExt};
use notify_debouncer_mini::{new_debouncer, DebounceEventResult};
use tokio::time::{sleep_until, Instant};
use tracing::{error, info};

use crate::config::Config;
use crate::processor::{wait_for_quit, Processor};
use crate::scanner::{is_video, VideoFile};
use crate::tui::event::{AppEvent, Reporter};

struct Candidate {
    path: PathBuf,
    size: u64,
    ready: Instant,
}

impl Candidate {
    fn inspect(path: PathBuf, min_size: u64) -> Option<Self> {
        if !is_video(&path) {
            return None;
        }
        let meta = path.symlink_metadata().ok()?;
        if !meta.is_file() || meta.len() < min_size {
            return None;
        }
        Some(Self {
            path,
            size: meta.len(),
            ready: Instant::now() + Duration::from_secs(3),
        })
    }

    async fn process(self, processor: &Processor<'_>) -> PathBuf {
        sleep_until(self.ready).await;
        let path = self.path;
        let stable = tokio::fs::symlink_metadata(&path)
            .await
            .is_ok_and(|m| m.is_file() && m.len() == self.size);
        if stable {
            processor
                .process(VideoFile {
                    filename: path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                    path: path.clone(),
                    size: self.size,
                })
                .await;
        } else {
            info!("文件已变化或移除，等待新事件: {}", path.display());
        }
        path
    }
}

pub async fn run_watch(
    config: &Config,
    reporter: Arc<dyn Reporter>,
    quit_flag: &AtomicBool,
) -> anyhow::Result<()> {
    let processor = Processor::new(config, reporter.clone())?;
    let min_size = config.min_size_bytes();
    let watch_dir = std::path::absolute(&config.jav_download)?;
    let output = std::path::absolute(&config.jav_output)?;
    let failed = std::path::absolute(&config.jav_failed)?;
    let (tx, mut rx) = tokio::sync::mpsc::channel(128);
    let debouncer = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        let mut debouncer = new_debouncer(
            Duration::from_secs(5),
            move |events: DebounceEventResult| match events {
                Ok(events) => {
                    for event in events {
                        if event.path.starts_with(&output) || event.path.starts_with(&failed) {
                            continue;
                        }
                        if let Some(candidate) = Candidate::inspect(event.path, min_size) {
                            if tx.blocking_send(candidate).is_err() {
                                break;
                            }
                        }
                    }
                }
                Err(e) => error!("文件监视出错: {e}"),
            },
        )?;
        debouncer
            .watcher()
            .watch(&watch_dir, notify::RecursiveMode::Recursive)?;
        Ok(debouncer)
    })
    .await??;
    info!("正在监视文件夹: {}", config.jav_download.display());
    reporter.emit(AppEvent::WatchReady {
        path: config.jav_download.clone(),
    });

    let mut active = HashSet::new();

    let mut jobs = FuturesUnordered::new();
    let quit = wait_for_quit(quit_flag);
    tokio::pin!(quit);
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            _ = &mut quit => break,
            Some(path) = jobs.next(), if !jobs.is_empty() => { active.remove(&path); }
            event = rx.recv(), if jobs.len() < config.concurrency => {
                let Some(candidate) = event else { break };
                if active.insert(candidate.path.clone()) {
                    jobs.push(candidate.process(&processor));
                }
            }
        }
    }
    rx.close();
    drop(debouncer);
    info!("已停止文件监视");
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use crate::config::{Config, RunMode};
    use crate::tui::event::{AppEvent, FileStatus, Reporter};

    use super::run_watch;

    #[tokio::test]
    async fn test_watch_processes_new_file_and_stops() {
        struct WatchProbe(AtomicBool);

        impl Reporter for WatchProbe {
            fn emit(&self, event: AppEvent) {
                match event {
                    // 等监视器就绪再创建文件。A 会被作为后缀移除，无需访问服务。
                    AppEvent::WatchReady { path } => {
                        fs::write(path.join("A.mp4"), b"video").unwrap()
                    }
                    AppEvent::FileDone {
                        filename, status, ..
                    } => {
                        assert_eq!(filename, "A.mp4");
                        assert!(matches!(status, FileStatus::Failed));
                        self.0.store(true, Ordering::Relaxed);
                    }
                    _ => {}
                }
            }
        }

        let root = tempfile::tempdir().unwrap();
        let config = Config {
            mode: RunMode::Watch,
            jav_download: root.path().join("in"),
            jav_output: root.path().join("out"),
            jav_failed: root.path().join("failed"),
            unknown_actress_dir: "unknown".into(),
            server_url: "http://127.0.0.1:1".into(),
            token: None,
            proxy: None,
            min_size_mb: 0,
            cron_expr: None,
            concurrency: 1,
            dry_run: false,
            no_tui: true,
            actor_name_normalization: false,
        };
        fs::create_dir(&config.jav_download).unwrap();
        let probe = Arc::new(WatchProbe(AtomicBool::new(false)));
        tokio::time::timeout(
            Duration::from_secs(30),
            run_watch(&config, probe.clone(), &probe.0),
        )
        .await
        .expect("监视器未在超时前完成处理并退出")
        .unwrap();
        assert!(probe.0.load(Ordering::Relaxed));
        assert_eq!(
            fs::read(config.jav_download.join("A.mp4")).unwrap(),
            b"video"
        );
    }
}

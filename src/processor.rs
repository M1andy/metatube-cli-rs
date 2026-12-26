use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures::{stream, FutureExt, StreamExt};
use tracing::{debug, error, info, instrument, warn};

use crate::api::Client;
use crate::archive;
use crate::config::{Config, RunMode};
use crate::error::Error;
use crate::naming;
use crate::number;
use crate::scanner::{scan, VideoFile};
use crate::tui::event::{failure_reason, AppEvent, FileStatus, Reporter, Stage};

/// Group directory for a video: normalized actress names joined by ",",
/// or the configured unknown-actress directory when none could be scraped.
fn actress_group_dir(actresses: &[String], unknown_dir: &str) -> String {
    if actresses.is_empty() {
        unknown_dir.to_string()
    } else {
        actresses.join(",")
    }
}

/// 所有运行模式共用请求、进度上报和归档流程。
pub struct Processor<'a> {
    config: &'a Config,
    client: Client,
    reporter: Arc<dyn Reporter>,
    parts: naming::Parts,
}

impl<'a> Processor<'a> {
    pub fn new(config: &'a Config, reporter: Arc<dyn Reporter>) -> anyhow::Result<Self> {
        let client = Client::new(
            config.server_url.clone(),
            config.token.clone(),
            config.proxy.as_deref(),
        )?;
        Ok(Self {
            config,
            client,
            reporter,
            parts: naming::Parts::default(),
        })
    }

    /// 等同批任务都完成后检查分段，避免把并发处理中的第一段误报为缺失。
    pub fn check_parts(&self) {
        self.parts.check();
    }

    #[instrument(skip_all, fields(file = %video.path.display()))]
    pub async fn process(&self, video: VideoFile) -> FileStatus {
        let filename = video.filename.clone();
        self.reporter.emit(AppEvent::FileStart {
            path: video.path.clone(),
            size: video.size,
        });
        let source = match naming::parse(&video.path) {
            Ok(source) => source,
            Err(err) => {
                warn!("{filename} 解析失败，保留源文件: {err:#}");
                self.reporter.emit(AppEvent::FileDone {
                    path: video.path,
                    output: None,
                    status: FileStatus::Skipped,
                    reason: Some(failure_reason(&err)),
                });
                return FileStatus::Skipped;
            }
        };
        let label = source.display_label();
        let action = if source.local() {
            "本地归档"
        } else {
            "搜索番号"
        };
        info!("{filename} [{label}] {action} {}", source.search_number);
        self.reporter.emit(AppEvent::FileAttributes {
            path: video.path.clone(),
            number: source.search_number.clone(),
            label,
        });
        debug!("命中规则: {:?}", source.matched_rules);
        let result = std::panic::AssertUnwindSafe(self.organize(&video, &source))
            .catch_unwind()
            .await
            .unwrap_or_else(|_| Err(anyhow::anyhow!("文件处理任务异常")));
        let status = match &result {
            Ok(dest) => {
                let label = if self.config.dry_run {
                    "[预览]"
                } else {
                    "✓"
                };
                info!("{label} {filename} → {}", dest.display());
                FileStatus::Success
            }
            Err(err) if matches!(err.downcast_ref::<Error>(), Some(Error::Io(e)) if e.kind() == std::io::ErrorKind::AlreadyExists) =>
            {
                warn!("目标或分段已存在，保留原文件: {}", video.path.display());
                FileStatus::Skipped
            }
            Err(err) => {
                error!("✗ {filename} 处理失败: {err:#}");
                if !self.config.dry_run && self.config.mode != RunMode::Watch {
                    archive::record_failure(
                        self.config.jav_failed.clone(),
                        &video,
                        &source.search_number,
                        err,
                    )
                    .await;
                }
                FileStatus::Failed
            }
        };
        self.reporter.emit(AppEvent::FileDone {
            path: video.path,
            output: result.as_ref().ok().cloned(),
            status,
            reason: result.as_ref().err().map(failure_reason),
        });
        status
    }

    async fn lookup(&self, video: &VideoFile, id: &str) -> anyhow::Result<(String, String)> {
        let client = &self.client;
        let reporter = &self.reporter;
        let config = self.config;
        if id.is_empty() {
            return Err(Error::IdExtraction(video.filename.clone()).into());
        }

        reporter.emit(AppEvent::FileStage {
            path: video.path.clone(),
            stage: Stage::Search,
        });
        let search_result = client.search_movie(id).await?;
        debug!(
            "→ 找到: {} ({}) 来源: {}",
            search_result.number, search_result.title, search_result.provider
        );

        reporter.emit(AppEvent::FileStage {
            path: video.path.clone(),
            stage: Stage::Detail,
        });
        let movie_info = client
            .get_movie_info(&search_result.provider, &search_result.id)
            .await?;

        let movie_number = number::strip_censor_marker(&movie_info.number);

        reporter.emit(AppEvent::FileStage {
            path: video.path.clone(),
            stage: Stage::Normalize,
        });
        let actresses = normalize_actresses(client, movie_info.actors, config).await;

        if actresses.is_empty() {
            warn!("⚠ {} — 未找到演员，归入未知演员目录", movie_number);
        }

        let actress_dir = actress_group_dir(&actresses, &config.unknown_actress_dir);
        Ok((movie_number, actress_dir))
    }

    async fn organize(
        &self,
        video: &VideoFile,
        source: &naming::Source,
    ) -> anyhow::Result<PathBuf> {
        let config = self.config;
        let dest = if source.local() {
            naming::destination(
                &config.jav_output,
                "",
                &source.search_number,
                &video.path,
                source,
            )?
        } else {
            let (number, actors) = self.lookup(video, &source.search_number).await?;
            naming::destination(&config.jav_output, &actors, &number, &video.path, source)?
        };

        let dir = dest.parent().expect("归档路径包含文件名");
        if source.local() && !self.parts.reserve(source, dir).await? {
            return Err(Error::Io(std::io::ErrorKind::AlreadyExists.into()).into());
        }
        let result = if config.dry_run {
            Ok(dest.clone())
        } else {
            self.reporter.emit(AppEvent::FileStage {
                path: video.path.clone(),
                stage: Stage::Move,
            });
            archive::move_video(video.path.clone(), dest.clone()).await
        };
        if source.local() {
            self.parts.finish(source, dir, result.is_ok());
        }
        result
    }
}

async fn normalize_actresses(client: &Client, actors: Vec<String>, config: &Config) -> Vec<String> {
    if !config.actor_name_normalization {
        return actors;
    }
    // 并发查询时保留演员在影片中的排列顺序。
    stream::iter(actors.iter().map(|name| client.normalize_actor_name(name)))
        .buffered(config.concurrency)
        .collect()
        .await
}

pub async fn wait_for_quit(quit_flag: &AtomicBool) {
    while !quit_flag.load(Ordering::Relaxed) {
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

#[instrument(skip_all)]
pub async fn run(
    config: &Config,
    reporter: Arc<dyn Reporter>,
    quit_flag: &AtomicBool,
) -> anyhow::Result<()> {
    let processor = Processor::new(config, reporter.clone())?;
    reporter.emit(AppEvent::ScanStart);
    let mut videos = scan(
        &config.jav_download,
        &[&config.jav_output, &config.jav_failed],
        config.min_size_bytes(),
        reporter.clone(),
    )
    .await?;
    if !config.dry_run && !quit_flag.load(Ordering::Relaxed) {
        videos.extend(
            archive::recover(config.jav_failed.clone(), config.jav_download.clone()).await?,
        );
    }
    reporter.emit(AppEvent::ScanDone);
    let total = videos.len();
    info!("→ 找到 {} 个视频文件，开始处理...", total);
    reporter.start_round(&videos);

    // 只在有可用并发槽位时创建 future，按完成顺序消费结果。
    let mut pending = stream::iter(videos)
        .map(|video| processor.process(video))
        .buffer_unordered(config.concurrency);
    let (mut success, mut skipped, mut failed) = (0, 0, 0);
    let quit = wait_for_quit(quit_flag);
    tokio::pin!(quit);
    let interrupted = loop {
        tokio::select! {
            biased;
            _ = &mut quit => break true,
            status = pending.next() => match status {
                Some(FileStatus::Success) => success += 1,
                Some(FileStatus::Skipped) => skipped += 1,
                Some(FileStatus::Failed) => failed += 1,
                None => break false,
            }
        }
    };
    if !interrupted {
        processor.check_parts();
    }
    reporter.emit(AppEvent::RoundDone {
        success,
        skipped,
        failed,
        interrupted,
    });
    let summary = if interrupted {
        "已中断"
    } else {
        "处理完成"
    };
    info!("{summary}: {success} 成功, {skipped} 跳过, {failed} 失败");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::actress_group_dir;

    #[test]
    fn test_actress_group_dir_single() {
        let actresses = ["深田えいみ".to_string()];
        assert_eq!(actress_group_dir(&actresses, "1-未知演员"), "深田えいみ");
    }

    #[test]
    fn test_actress_group_dir_multiple() {
        let actresses = ["actress_a".to_string(), "actress_b".to_string()];
        assert_eq!(
            actress_group_dir(&actresses, "1-未知演员"),
            "actress_a,actress_b"
        );
    }

    #[test]
    fn test_actress_group_dir_empty_falls_back_to_unknown() {
        assert_eq!(actress_group_dir(&[], "1-未知演员"), "1-未知演员");
    }
}

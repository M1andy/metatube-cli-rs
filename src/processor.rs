use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures::{stream, FutureExt, StreamExt};
use tracing::{debug, error, info, instrument, warn};

use crate::api::Client;
use crate::archive;
use crate::config::{Config, RunMode};
use crate::error::Error;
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

/// Standardized filename: `{number}-{UC|C}.{ext}`, extension falls back to mp4.
/// A trailing `-C`/`-UC` marker already present on the number is stripped
/// first so the suffix is never duplicated.
fn standard_filename(movie_number: &str, original_filename: &str) -> String {
    let base = number::strip_censor_marker(movie_number);
    let suffix = if number::is_uncensored(&base) {
        "UC"
    } else {
        "C"
    };
    let ext = Path::new(original_filename)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("mp4");
    format!("{}-{}.{}", base, suffix, ext)
}

/// 所有运行模式共用请求、进度上报和归档流程。
pub struct Processor<'a> {
    config: &'a Config,
    client: Client,
    reporter: Arc<dyn Reporter>,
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
        })
    }

    #[instrument(skip_all, fields(file = %video.path.display()))]
    pub async fn process(&self, video: VideoFile) -> FileStatus {
        let filename = video.filename.clone();
        self.reporter.emit(AppEvent::FileStart {
            filename: filename.clone(),
        });
        let result = std::panic::AssertUnwindSafe(self.organize(&video))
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
                warn!("目标已存在，保留原文件: {}", video.path.display());
                FileStatus::Skipped
            }
            Err(err) => {
                error!("✗ {filename} 处理失败: {err:#}");
                if !self.config.dry_run && self.config.mode != RunMode::Watch {
                    archive::record_failure(self.config.jav_failed.clone(), &video, err).await;
                }
                FileStatus::Failed
            }
        };
        self.reporter.emit(AppEvent::FileDone {
            filename,
            status,
            reason: result.as_ref().err().map(failure_reason),
        });
        status
    }

    async fn organize(&self, video: &VideoFile) -> anyhow::Result<PathBuf> {
        let client = &self.client;
        let reporter = &self.reporter;
        let config = self.config;
        let id = number::trim(&video.filename);
        if id.is_empty() {
            return Err(Error::IdExtraction(video.filename.clone()).into());
        }
        debug!("→ 识别番号 \"{}\" ← \"{}\"", id, video.filename);

        reporter.emit(AppEvent::FileStage {
            filename: video.filename.clone(),
            stage: Stage::Search,
        });
        let search_result = client.search_movie(&id).await?;
        debug!(
            "→ 找到: {} ({}) 来源: {}",
            search_result.number, search_result.title, search_result.provider
        );

        reporter.emit(AppEvent::FileStage {
            filename: video.filename.clone(),
            stage: Stage::Detail,
        });
        let movie_info = client
            .get_movie_info(&search_result.provider, &search_result.id)
            .await?;

        let movie_number = number::strip_censor_marker(&movie_info.number);

        reporter.emit(AppEvent::FileStage {
            filename: video.filename.clone(),
            stage: Stage::Normalize,
        });
        let actresses = normalize_actresses(client, movie_info.actors, config).await;

        if actresses.is_empty() {
            warn!("⚠ {} — 未找到演员，归入未知演员目录", movie_number);
        }

        let new_filename = standard_filename(&movie_number, &video.filename);
        let actress_dir = actress_group_dir(&actresses, &config.unknown_actress_dir);
        for part in [&movie_number, &actress_dir] {
            anyhow::ensure!(
                !part.trim().is_empty()
                    && !matches!(part.as_str(), "." | "..")
                    && !part.contains(['/', '\\', ':']),
                "归档目录名无效: {part}"
            );
        }
        let mut dest = config.jav_output.clone();
        dest.push(&actress_dir);
        dest.push(&movie_number);
        dest.push(&new_filename);

        if config.dry_run {
            return Ok(dest);
        }
        reporter.emit(AppEvent::FileStage {
            filename: video.filename.clone(),
            stage: Stage::Move,
        });
        archive::move_video(video.path.clone(), dest).await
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
    reporter.emit(AppEvent::RoundStart { total });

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
    use super::{actress_group_dir, standard_filename};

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

    #[test]
    fn test_standard_filename_censored() {
        assert_eq!(
            standard_filename("SSIS-123", "ssis00123.mp4"),
            "SSIS-123-C.mp4"
        );
    }

    #[test]
    fn test_standard_filename_uncensored() {
        assert_eq!(
            standard_filename("HEYZO-1789", "heyzo-1789.wmv"),
            "HEYZO-1789-UC.wmv"
        );
    }

    #[test]
    fn test_standard_filename_no_extension() {
        assert_eq!(standard_filename("ABP-030", "ABP-030"), "ABP-030-C.mp4");
    }

    #[test]
    fn test_standard_filename_strips_existing_c_marker() {
        assert_eq!(standard_filename("SSIS-123-C", "x.mp4"), "SSIS-123-C.mp4");
    }

    #[test]
    fn test_standard_filename_strips_existing_uc_marker() {
        assert_eq!(standard_filename("SSIS-123-UC", "x.mp4"), "SSIS-123-C.mp4");
    }

    #[test]
    fn test_standard_filename_uncensored_idempotent() {
        assert_eq!(
            standard_filename("HEYZO-1789-UC", "x.mp4"),
            "HEYZO-1789-UC.mp4"
        );
    }
}

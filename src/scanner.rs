use std::path::{Path, PathBuf};
use std::sync::Arc;

use tracing::{debug, warn};

use crate::tui::event::{AppEvent, Reporter};

pub(crate) const VIDEO_EXTENSIONS: &[&str] =
    &["mp4", "mkv", "avi", "wmv", "flv", "ts", "mov", "webm"];

pub fn is_video(path: &Path) -> bool {
    static FINISHED: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)(?:_restored(?:-extra)?| - restored(?:-u?c)?(?: copy [a-z])?(?: - part \d+)?)(?:_\d+)?$").unwrap()
    });
    if path
        .file_stem()
        .and_then(|s| s.to_str())
        .is_some_and(|s| FINISHED.is_match(s))
    {
        return false;
    }
    let video = path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        VIDEO_EXTENSIONS
            .iter()
            .any(|ext| e.eq_ignore_ascii_case(ext))
    });
    if video && crate::number::source_tags(path).is_none() {
        warn!("字幕或分段标记冲突，保留源文件 {}", path.display());
        return false;
    }
    video
}

#[derive(Debug, Clone)]
pub struct VideoFile {
    pub path: PathBuf,
    #[allow(dead_code)]
    pub size: u64,
    pub filename: String,
}

/// 迭代遍历，每次只持有一个目录的句柄。跳过输出目录和失败归档。
pub async fn scan(
    dir: &Path,
    excluded: &[&Path],
    min_size: u64,
    reporter: Arc<dyn Reporter>,
) -> anyhow::Result<Vec<VideoFile>> {
    let root = dir.to_path_buf();
    let excluded: Vec<_> = excluded.iter().map(|p| p.to_path_buf()).collect();
    tokio::task::spawn_blocking(move || {
        let canonical = root.canonicalize()?;
        let excluded: Vec<_> = excluded
            .into_iter()
            .filter_map(|path| path.canonicalize().ok())
            .filter_map(|path| {
                path.strip_prefix(&canonical)
                    .ok()
                    .map(|suffix| root.join(suffix))
            })
            .collect();
        let mut pending = vec![root];
        let mut files = Vec::new();
        let mut dirs = 0;
        while let Some(dir) = pending.pop() {
            let entries = match std::fs::read_dir(&dir) {
                Ok(entries) => entries,
                Err(e) if dirs == 0 => return Err(e.into()),
                Err(e) => {
                    warn!("无法读取目录 {}: {e}", dir.display());
                    continue;
                }
            };
            dirs += 1;
            reporter.emit(AppEvent::ScanProgress { dirs });
            for entry in entries.flatten() {
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                let path = entry.path();
                if kind.is_dir() {
                    if !excluded.contains(&path) {
                        pending.push(path);
                    }
                    continue;
                }
                if !kind.is_file() || !is_video(&path) {
                    continue;
                }
                let Ok(meta) = entry.metadata() else { continue };
                if meta.len() >= min_size {
                    files.push(VideoFile {
                        filename: entry.file_name().to_string_lossy().into_owned(),
                        path,
                        size: meta.len(),
                    });
                }
            }
        }
        debug!("→ 扫描完成，共 {} 个视频文件", files.len());
        Ok(files)
    })
    .await?
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Write;
    use std::sync::Arc;

    use super::{scan, VIDEO_EXTENSIONS};
    use crate::tui::event::{NoopReporter, Reporter};

    fn make_file(dir: &std::path::Path, name: &str, size: usize) {
        let path = dir.join(name);
        let mut f = fs::File::create(&path).unwrap();
        f.write_all(&vec![0u8; size]).unwrap();
    }

    fn noop_reporter() -> Arc<dyn Reporter> {
        Arc::new(NoopReporter)
    }

    #[tokio::test]
    async fn test_scan_ignores_finished_versions() {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "ABC-123 - Original-C.mp4",
            "ABC-123 - Restored-UC - Part 1.mp4",
            "ABC-123_restored_1.mp4",
            "ABC-123 - Restored Copy B.mp4",
            "ABC-123-C_restored-extra.mp4",
        ] {
            make_file(dir.path(), name, 8);
        }
        make_file(dir.path(), "ABC-123-C-UC.mp4", 8);
        let files = scan(dir.path(), &[], 0, noop_reporter()).await.unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].filename, "ABC-123 - Original-C.mp4");
    }

    #[test]
    fn test_video_extensions_count() {
        assert_eq!(VIDEO_EXTENSIONS.len(), 8);
        assert!(VIDEO_EXTENSIONS.contains(&"mp4"));
        assert!(VIDEO_EXTENSIONS.contains(&"mkv"));
    }

    #[tokio::test]
    async fn test_scan_empty_dir() {
        let dir = tempfile::tempdir().unwrap();
        let files = scan(dir.path(), &[], 0, noop_reporter()).await.unwrap();
        assert!(files.is_empty());
    }

    #[tokio::test]
    async fn test_scan_filters_by_extension() {
        let dir = tempfile::tempdir().unwrap();
        make_file(dir.path(), "video.mp4", 1024);
        make_file(dir.path(), "readme.txt", 1024);
        make_file(dir.path(), "movie.mkv", 2048);
        make_file(dir.path(), "image.jpg", 512);

        let files = scan(dir.path(), &[], 0, noop_reporter()).await.unwrap();
        assert_eq!(files.len(), 2);
        let names: Vec<&str> = files.iter().map(|f| f.filename.as_str()).collect();
        assert!(names.contains(&"video.mp4"));
        assert!(names.contains(&"movie.mkv"));
    }

    #[tokio::test]
    async fn test_scan_filters_by_min_size() {
        let dir = tempfile::tempdir().unwrap();
        make_file(dir.path(), "small.mp4", 100);
        make_file(dir.path(), "big.mp4", 5000);

        let files = scan(dir.path(), &[], 1024, noop_reporter()).await.unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].filename, "big.mp4");
    }

    #[tokio::test]
    async fn test_scan_recursive() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("subdir");
        fs::create_dir(&sub).unwrap();
        make_file(dir.path(), "root.mp4", 1024);
        make_file(&sub, "nested.avi", 1024);

        let files = scan(dir.path(), &[], 0, noop_reporter()).await.unwrap();
        assert_eq!(files.len(), 2);
    }

    #[tokio::test]
    async fn test_scan_case_insensitive_extension() {
        let dir = tempfile::tempdir().unwrap();
        make_file(dir.path(), "video.MP4", 1024);
        make_file(dir.path(), "movie.MKV", 1024);
        make_file(dir.path(), "clip.Mp4", 1024);

        let files = scan(dir.path(), &[], 0, noop_reporter()).await.unwrap();
        assert_eq!(files.len(), 3);
    }

    #[tokio::test]
    async fn test_video_file_fields() {
        let dir = tempfile::tempdir().unwrap();
        make_file(dir.path(), "test.mp4", 4321);

        let files = scan(dir.path(), &[], 0, noop_reporter()).await.unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].filename, "test.mp4");
        assert_eq!(files[0].size, 4321);
        assert_eq!(files[0].path, dir.path().join("test.mp4"));
    }

    /// 扫描期间应上报目录遍历进度。
    #[tokio::test]
    async fn test_scan_reports_progress() {
        use crate::tui::event::AppEvent;
        use std::sync::Mutex;

        #[derive(Default)]
        struct Collector {
            events: Mutex<Vec<AppEvent>>,
        }

        impl Reporter for Collector {
            fn emit(&self, event: AppEvent) {
                self.events.lock().unwrap().push(event);
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("a");
        fs::create_dir_all(&sub).unwrap();
        make_file(dir.path(), "root.mp4", 1024);
        make_file(&sub, "nested.avi", 1024);

        let reporter = Arc::new(Collector::default());
        let reporter_clone: Arc<dyn Reporter> = reporter.clone();
        let files = scan(dir.path(), &[], 0, reporter_clone).await.unwrap();
        assert_eq!(files.len(), 2);

        let events = reporter.events.lock().unwrap();
        let progress: Vec<&AppEvent> = events
            .iter()
            .filter(|e| matches!(e, AppEvent::ScanProgress { .. }))
            .collect();
        assert_eq!(progress.len(), 2, "根目录 + 1 个子目录");
        if let AppEvent::ScanProgress { dirs } = progress.last().unwrap() {
            assert_eq!(*dirs, 2);
        }
    }
}

//! 视频归档与失败重试。阻塞文件操作仅在阻塞线程池中执行。
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use tracing::{error, info, warn};

use crate::error::Error;
use crate::number;
use crate::scanner::{is_video, VideoFile};

pub async fn move_video(source: PathBuf, destination: PathBuf) -> anyhow::Result<PathBuf> {
    tokio::task::spawn_blocking(move || {
        move_file_fallback(&source, &destination)?;
        Ok(destination)
    })
    .await?
}

pub async fn record_failure(failed_dir: PathBuf, video: &VideoFile, cause: &anyhow::Error) {
    let id = number::trim(&video.filename);
    let number = (!id.is_empty()).then_some(id);
    let subdir = make_subdir_name(&video.filename, number.as_deref());
    let path = video.path.clone();
    let record = FailedRecord {
        error_type: cause
            .downcast_ref::<Error>()
            .map_or("Unknown", Error::error_type)
            .to_owned(),
        reason: format!("{cause:#}"),
        number,
        file_path: path.to_string_lossy().into_owned(),
        timestamp: Utc::now().to_rfc3339(),
    };
    if let Err(err) = tokio::task::spawn_blocking(move || {
        archive_failed(&failed_dir, &subdir, &path, &record);
    })
    .await
    {
        error!("归档任务异常: {err}");
    }
}

pub async fn recover(failed: PathBuf, download: PathBuf) -> anyhow::Result<Vec<VideoFile>> {
    Ok(tokio::task::spawn_blocking(move || scan_failed_for_retry(&failed, &download)).await?)
}

#[derive(Debug, Serialize, Deserialize)]
struct FailedRecord {
    error_type: String,
    reason: String,
    number: Option<String>,
    file_path: String,
    timestamp: String,
}

/// 创建目标时拒绝覆盖已有文件，包括多个任务同时写向同一路径的情况。
fn move_file_fallback(src: &Path, dst: &Path) -> Result<(), Error> {
    use std::fs::{self, File};
    use std::io::{self, ErrorKind};

    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    let failed = |err: io::Error| Error::MoveFailed {
        src: src.to_owned(),
        dst: dst.to_owned(),
        reason: err.to_string(),
    };
    // 同卷优先硬链接，跨卷或不支持链接时独占创建并复制。
    if let Err(err) = fs::hard_link(src, dst) {
        if err.kind() == ErrorKind::AlreadyExists {
            return Err(Error::Io(err));
        }
        if !matches!(
            err.kind(),
            ErrorKind::CrossesDevices | ErrorKind::Unsupported | ErrorKind::PermissionDenied
        ) {
            return Err(failed(err));
        }
        let mut source = File::open(src).map_err(failed)?;
        let mut target = File::create_new(dst)?;
        if let Err(err) = io::copy(&mut source, &mut target).and_then(|_| target.sync_all()) {
            drop(target);
            let _ = fs::remove_file(dst);
            return Err(failed(err));
        }
    }
    if let Err(err) = fs::remove_file(src) {
        let _ = fs::remove_file(dst);
        return Err(failed(err));
    }
    Ok(())
}

fn archive_failed(failed_dir: &Path, subdir_name: &str, file_path: &Path, record: &FailedRecord) {
    let dir = failed_dir.join(subdir_name);
    if let Err(e) = std::fs::create_dir_all(failed_dir).and_then(|_| std::fs::create_dir(&dir)) {
        error!("无法创建失败归档目录 {}: {}", dir.display(), e);
        return;
    }

    let dest = dir.join(
        file_path
            .file_name()
            .unwrap_or_else(|| std::ffi::OsStr::new("unknown")),
    );

    if let Err(e) = move_file_fallback(file_path, &dest) {
        let _ = std::fs::remove_dir(&dir);
        error!("归档失败文件失败: {}", e);
        return;
    }

    let reason_path = dir.join("failed_reason.txt");
    match toml::to_string_pretty(record) {
        Ok(content) => {
            if let Err(e) = std::fs::write(&reason_path, &content) {
                error!("写入 failed_reason.txt 失败: {}", e);
            } else {
                info!(
                    "已归档失败文件: {} -> {}",
                    file_path.display(),
                    dest.display()
                );
            }
        }
        Err(e) => {
            error!("序列化失败记录失败: {}", e);
        }
    }
}

fn scan_failed_for_retry(failed_dir: &Path, download_dir: &Path) -> Vec<VideoFile> {
    let mut retry_files = Vec::new();

    let entries = match std::fs::read_dir(failed_dir) {
        Ok(entries) => entries,
        Err(_) => return retry_files,
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }

        let reason_file = path.join("failed_reason.txt");
        if !reason_file.exists() {
            continue;
        }

        let content = match std::fs::read_to_string(&reason_file) {
            Ok(c) => c,
            Err(_) => continue,
        };

        let record: FailedRecord = match toml::from_str(&content) {
            Ok(r) => r,
            Err(e) => {
                warn!(
                    "解析 failed_reason.txt 失败 {}: {}",
                    reason_file.display(),
                    e
                );
                continue;
            }
        };

        if !should_retry_record(&record) {
            continue;
        }

        let Ok(children) = std::fs::read_dir(&path) else {
            continue;
        };
        let mut moved = false;
        let mut pending = false;
        for child in children {
            let Ok(child) = child else {
                pending = true;
                continue;
            };
            let child_path = child.path();
            if !is_video(&child_path) {
                continue;
            }
            let dest = download_dir.join(child.file_name());
            if !child.file_type().is_ok_and(|kind| kind.is_file())
                || dest.try_exists().unwrap_or(true)
            {
                warn!("跳过回迁，源文件异常或目标已存在: {}", dest.display());
                pending = true;
                continue;
            }
            if let Err(e) = move_file_fallback(&child_path, &dest) {
                warn!("回迁重试文件失败: {}", e);
                pending = true;
                continue;
            }
            moved = true;
            info!("回迁重试: {} (原因: {})", dest.display(), record.reason);
            retry_files.push(VideoFile {
                path: dest,
                filename: child.file_name().to_string_lossy().into_owned(),
                size: 0,
            });
        }
        // 只清理本工具的记录和空目录，保留其他文件以及未能回迁的任务。
        if moved && !pending {
            let _ = std::fs::remove_file(reason_file);
            let _ = std::fs::remove_dir(&path);
        }
    }

    retry_files
}

fn should_retry_record(record: &FailedRecord) -> bool {
    match record.error_type.as_str() {
        "Http" => true,
        "ClientInit" => true,
        "FileNotFound" => true,
        "Api" => {
            if let Ok(code) = record.reason.parse::<u16>() {
                code >= 500
            } else {
                record.reason.contains("500")
                    || record.reason.contains("502")
                    || record.reason.contains("503")
            }
        }
        "Io" => {
            let r = record.reason.to_lowercase();
            r.contains("permission denied")
                || r.contains("access is denied")
                || r.contains("no space")
        }
        "MoveFailed" => {
            let r = record.reason.to_lowercase();
            r.contains("permission denied")
                || r.contains("access is denied")
                || r.contains("cross-device")
                || r.contains("not same device")
        }
        _ => false,
    }
}

fn make_subdir_name(filename: &str, number: Option<&str>) -> String {
    if let Some(n) = number.filter(|n| !matches!(*n, "." | "..") && !n.contains(['/', '\\', ':'])) {
        return n.to_string();
    }
    let mut hasher = DefaultHasher::new();
    filename.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::{
        archive_failed, make_subdir_name, move_file_fallback, scan_failed_for_retry,
        should_retry_record, FailedRecord,
    };

    #[test]
    fn test_move_file_fallback_same_device() {
        let dir = tempdir().unwrap();
        let src = dir.path().join("test.mp4");
        let dst = dir.path().join("subdir").join("test.mp4");
        std::fs::write(&src, b"hello").unwrap();
        move_file_fallback(&src, &dst).unwrap();
        assert!(!src.exists());
        assert!(dst.exists());
        assert_eq!(std::fs::read_to_string(&dst).unwrap(), "hello");
    }

    #[test]
    fn test_move_file_fallback_dst_exists() {
        let dir = tempdir().unwrap();
        let src = dir.path().join("src.mp4");
        let dst = dir.path().join("dst.mp4");
        std::fs::write(&src, b"new content").unwrap();
        std::fs::write(&dst, b"old content").unwrap();
        assert!(move_file_fallback(&src, &dst).is_err());
        assert_eq!(std::fs::read_to_string(&src).unwrap(), "new content");
        assert_eq!(std::fs::read_to_string(&dst).unwrap(), "old content");
    }

    #[test]
    fn test_move_file_fallback_src_not_found() {
        let dir = tempdir().unwrap();
        let result = move_file_fallback(
            &dir.path().join("nonexistent.mp4"),
            &dir.path().join("dst.mp4"),
        );
        assert!(result.is_err());
    }

    #[test]
    fn test_should_retry_record_http() {
        let record = FailedRecord {
            error_type: "Http".into(),
            reason: "timeout".into(),
            number: None,
            file_path: "/tmp/test.mp4".into(),
            timestamp: "2024-01-01T00:00:00Z".into(),
        };
        assert!(should_retry_record(&record));
    }

    #[test]
    fn test_should_retry_record_client_init() {
        let record = FailedRecord {
            error_type: "ClientInit".into(),
            reason: "bad proxy".into(),
            number: None,
            file_path: "/tmp/test.mp4".into(),
            timestamp: "2024-01-01T00:00:00Z".into(),
        };
        assert!(should_retry_record(&record));
    }

    #[test]
    fn test_should_retry_record_file_not_found() {
        let record = FailedRecord {
            error_type: "FileNotFound".into(),
            reason: "missing file".into(),
            number: None,
            file_path: "/tmp/test.mp4".into(),
            timestamp: "2024-01-01T00:00:00Z".into(),
        };
        assert!(should_retry_record(&record));
    }

    #[test]
    fn test_should_retry_record_api_5xx() {
        let record = FailedRecord {
            error_type: "Api".into(),
            reason: "500".into(),
            number: None,
            file_path: "/tmp/test.mp4".into(),
            timestamp: "2024-01-01T00:00:00Z".into(),
        };
        assert!(should_retry_record(&record));
    }

    #[test]
    fn test_should_retry_record_api_4xx_not_retryable() {
        let record = FailedRecord {
            error_type: "Api".into(),
            reason: "404".into(),
            number: None,
            file_path: "/tmp/test.mp4".into(),
            timestamp: "2024-01-01T00:00:00Z".into(),
        };
        assert!(!should_retry_record(&record));
    }

    #[test]
    fn test_should_retry_record_io_permission() {
        let record = FailedRecord {
            error_type: "Io".into(),
            reason: "permission denied".into(),
            number: None,
            file_path: "/tmp/test.mp4".into(),
            timestamp: "2024-01-01T00:00:00Z".into(),
        };
        assert!(should_retry_record(&record));
    }

    #[test]
    fn test_should_retry_record_io_no_space() {
        let record = FailedRecord {
            error_type: "Io".into(),
            reason: "No space left on device".into(),
            number: None,
            file_path: "/tmp/test.mp4".into(),
            timestamp: "2024-01-01T00:00:00Z".into(),
        };
        assert!(should_retry_record(&record));
    }

    #[test]
    fn test_should_retry_record_move_failed_permission() {
        let record = FailedRecord {
            error_type: "MoveFailed".into(),
            reason: "Access is denied".into(),
            number: None,
            file_path: "/tmp/test.mp4".into(),
            timestamp: "2024-01-01T00:00:00Z".into(),
        };
        assert!(should_retry_record(&record));
    }

    #[test]
    fn test_should_retry_record_move_failed_cross_device() {
        let record = FailedRecord {
            error_type: "MoveFailed".into(),
            reason: "Invalid cross-device link".into(),
            number: None,
            file_path: "/tmp/test.mp4".into(),
            timestamp: "2024-01-01T00:00:00Z".into(),
        };
        assert!(should_retry_record(&record));
    }

    #[test]
    fn test_should_retry_record_non_retryable() {
        for (error_type, reason) in [
            ("IdExtraction", "bad filename"),
            ("NoResults", "ABC-123"),
            ("NoMovieInfo", "fanza/ssis00123"),
        ] {
            let record = FailedRecord {
                error_type: error_type.into(),
                reason: reason.into(),
                number: None,
                file_path: "/tmp/test.mp4".into(),
                timestamp: "2024-01-01T00:00:00Z".into(),
            };
            assert!(!should_retry_record(&record));
        }
    }

    #[test]
    fn test_should_retry_record_unknown_not_retryable() {
        let record = FailedRecord {
            error_type: "UnknownError".into(),
            reason: "something went wrong".into(),
            number: None,
            file_path: "/tmp/test.mp4".into(),
            timestamp: "2024-01-01T00:00:00Z".into(),
        };
        assert!(!should_retry_record(&record));
    }

    #[test]
    fn test_failed_record_serialization_roundtrip() {
        let record = FailedRecord {
            error_type: "Api".into(),
            reason: "500 Internal Server Error".into(),
            number: Some("SSIS-123".into()),
            file_path: "/tmp/test.mp4".into(),
            timestamp: "2024-01-01T00:00:00Z".into(),
        };
        let toml_str = toml::to_string_pretty(&record).unwrap();
        let parsed: FailedRecord = toml::from_str(&toml_str).unwrap();
        assert_eq!(parsed.error_type, "Api");
        assert_eq!(parsed.reason, "500 Internal Server Error");
        assert_eq!(parsed.number, Some("SSIS-123".into()));
        assert_eq!(parsed.file_path, "/tmp/test.mp4");
        assert_eq!(parsed.timestamp, "2024-01-01T00:00:00Z");
    }

    #[test]
    fn test_make_subdir_name_with_number() {
        assert_eq!(
            make_subdir_name("SSIS-123.mp4", Some("SSIS-123")),
            "SSIS-123"
        );
    }

    #[test]
    fn test_make_subdir_name_without_number() {
        let result = make_subdir_name("bad_file.mp4", None);
        assert!(!result.is_empty());
        assert!(result.len() == 16);
    }

    #[test]
    fn test_make_subdir_name_deterministic() {
        let a = make_subdir_name("same_file.mp4", None);
        let b = make_subdir_name("same_file.mp4", None);
        assert_eq!(a, b);
        let c = make_subdir_name("different.mp4", None);
        assert_ne!(a, c);
    }

    #[test]
    fn test_archive_failed_creates_directory_and_files() {
        let dir = tempdir().unwrap();
        let failed_dir = dir.path().join("JAV_failed");
        let src_file = dir.path().join("test_video.mp4");
        std::fs::write(&src_file, b"video content").unwrap();

        let record = FailedRecord {
            error_type: "Api".into(),
            reason: "500 Server Error".into(),
            number: Some("TEST-001".into()),
            file_path: src_file.to_string_lossy().to_string(),
            timestamp: "2024-01-01T00:00:00Z".into(),
        };

        archive_failed(&failed_dir, "TEST-001", &src_file, &record);

        let expected_dir = failed_dir.join("TEST-001");
        assert!(expected_dir.exists());
        let expected_file = expected_dir.join("test_video.mp4");
        assert!(expected_file.exists());
        let reason_file = expected_dir.join("failed_reason.txt");
        assert!(reason_file.exists());

        let parsed: FailedRecord =
            toml::from_str(&std::fs::read_to_string(&reason_file).unwrap()).unwrap();
        assert_eq!(parsed.error_type, "Api");
        assert_eq!(parsed.reason, "500 Server Error");
    }

    #[test]
    fn test_scan_failed_for_retry_retryable() {
        let dir = tempdir().unwrap();
        let failed_dir = dir.path().join("JAV_failed");
        let download_dir = dir.path().join("download");
        std::fs::create_dir_all(&download_dir).unwrap();

        let subdir = failed_dir.join("TEST-001");
        std::fs::create_dir_all(&subdir).unwrap();
        std::fs::write(subdir.join("test_video.mp4"), b"video").unwrap();

        let record = FailedRecord {
            error_type: "Http".into(),
            reason: "timeout".into(),
            number: Some("TEST-001".into()),
            file_path: "/original/test_video.mp4".into(),
            timestamp: "2024-01-01T00:00:00Z".into(),
        };
        std::fs::write(
            subdir.join("failed_reason.txt"),
            toml::to_string_pretty(&record).unwrap(),
        )
        .unwrap();

        let result = scan_failed_for_retry(&failed_dir, &download_dir);
        assert_eq!(result.len(), 1);
        assert!(download_dir.join("test_video.mp4").exists());
        assert!(!subdir.exists());
    }

    #[test]
    fn test_scan_failed_for_retry_non_retryable_skipped() {
        let dir = tempdir().unwrap();
        let failed_dir = dir.path().join("JAV_failed");
        let download_dir = dir.path().join("download");
        std::fs::create_dir_all(&download_dir).unwrap();

        let subdir = failed_dir.join("BADNAME");
        std::fs::create_dir_all(&subdir).unwrap();
        std::fs::write(subdir.join("bad.mp4"), b"video").unwrap();

        let record = FailedRecord {
            error_type: "IdExtraction".into(),
            reason: "bad file name".into(),
            number: None,
            file_path: "/original/bad.mp4".into(),
            timestamp: "2024-01-01T00:00:00Z".into(),
        };
        std::fs::write(
            subdir.join("failed_reason.txt"),
            toml::to_string_pretty(&record).unwrap(),
        )
        .unwrap();

        let result = scan_failed_for_retry(&failed_dir, &download_dir);
        assert!(result.is_empty());
        assert!(subdir.exists());
    }

    #[test]
    fn test_scan_failed_for_retry_empty_dir() {
        let dir = tempdir().unwrap();
        let failed_dir = dir.path().join("nonexistent");
        let download_dir = dir.path().join("download");
        let result = scan_failed_for_retry(&failed_dir, &download_dir);
        assert!(result.is_empty());
    }

    #[test]
    fn test_scan_failed_for_retry_ignores_extra_files() {
        let dir = tempdir().unwrap();
        let failed_dir = dir.path().join("JAV_failed");
        let download_dir = dir.path().join("download");
        std::fs::create_dir_all(&download_dir).unwrap();

        let subdir1 = failed_dir.join("NO_REASON");
        std::fs::create_dir_all(&subdir1).unwrap();
        std::fs::write(subdir1.join("orphan.mp4"), b"video").unwrap();

        let result = scan_failed_for_retry(&failed_dir, &download_dir);
        assert!(result.is_empty());
    }
}

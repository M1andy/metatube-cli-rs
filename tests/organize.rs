use std::fs;
use std::path::Path;
use std::process::Command;

fn cli(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_metatube-cli-rs"));
    command
        .current_dir(root)
        .env_remove("PROXY")
        .env("RUST_LOG", "info")
        .args([
            "--mode",
            "once",
            "--no-tui",
            "--config-path",
            "empty.toml",
            "--jav-download",
            "in",
            "--jav-output",
            "out",
            "--jav-failed",
            "failed",
            "--min-size-mb",
            "0",
            "--server-url",
            "http://127.0.0.1:1",
        ]);
    command
}

fn retry_fixture() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("in")).unwrap();
    let failed = root.path().join("failed/retry");
    fs::create_dir_all(&failed).unwrap();
    // A 后缀会被去掉，无法识别番号，不会发起网络请求。
    fs::write(failed.join("A.mp4"), b"original").unwrap();
    fs::write(
        failed.join("failed_reason.txt"),
        r#"
error_type = "Http"
reason = "timeout"
file_path = "in/A.mp4"
timestamp = "2026-01-01T00:00:00Z"
"#,
    )
    .unwrap();
    root
}

#[test]
fn test_preview_leaves_retries_untouched() {
    let root = retry_fixture();
    let output = cli(root.path()).arg("--dry-run").output().unwrap();
    assert!(output.status.success());
    assert!(root.path().join("failed/retry/A.mp4").is_file());
    assert!(root.path().join("failed/retry/failed_reason.txt").is_file());
    assert!(!root.path().join("in/A.mp4").exists());
}

#[test]
fn test_retry_enters_round_only_once() {
    let root = retry_fixture();
    let output = cli(root.path()).output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("找到 1 个视频文件"), "{stdout}");
}

#[test]
fn test_retry_collision_preserves_both_files_and_notes() {
    let root = retry_fixture();
    let retry = root.path().join("failed/retry");
    fs::write(retry.join("notes.txt"), b"keep").unwrap();
    fs::write(root.path().join("in/A.mp4"), b"new").unwrap();
    let output = cli(root.path()).output().unwrap();
    assert!(output.status.success());
    let archive = fs::read_dir(root.path().join("failed"))
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .find(|dir| *dir != retry)
        .unwrap();
    assert_eq!(fs::read(archive.join("A.mp4")).unwrap(), b"new");
    assert_eq!(fs::read(retry.join("A.mp4")).unwrap(), b"original");
    assert!(retry.join("notes.txt").is_file());
    assert!(retry.join("failed_reason.txt").is_file());
}

#[test]
fn test_scan_archives_nested_failure_from_its_actual_path() {
    let root = tempfile::tempdir().unwrap();
    let sub = root.path().join("in/nested");
    fs::create_dir_all(&sub).unwrap();
    fs::write(sub.join("A.mp4"), b"nested").unwrap();
    let output = cli(root.path()).output().unwrap();
    assert!(output.status.success());
    assert!(!sub.join("A.mp4").exists());
    let archive = fs::read_dir(root.path().join("failed"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert_eq!(fs::read(archive.join("A.mp4")).unwrap(), b"nested");
    assert!(fs::read_to_string(archive.join("failed_reason.txt"))
        .unwrap()
        .contains("nested"));
}

#[test]
fn test_archive_does_not_overwrite_previous_failure() {
    let root = tempfile::tempdir().unwrap();
    let input = root.path().join("in/A.mp4");
    fs::create_dir(root.path().join("in")).unwrap();
    for content in ["first", "second"] {
        fs::write(&input, content).unwrap();
        assert!(cli(root.path()).output().unwrap().status.success());
    }
    let archive = fs::read_dir(root.path().join("failed"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert_eq!(fs::read(archive.join("A.mp4")).unwrap(), b"first");
    assert_eq!(fs::read(input).unwrap(), b"second");
}

#[test]
fn test_scan_excludes_archives_inside_download() {
    let root = tempfile::tempdir().unwrap();
    for dir in ["media", "media/out", "media/JAV_failed/old"] {
        let path = root.path().join(dir);
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("A.mp4"), b"test").unwrap();
    }
    let output = Command::new(env!("CARGO_BIN_EXE_metatube-cli-rs"))
        .current_dir(root.path())
        .env_remove("PROXY")
        .env("RUST_LOG", "info")
        .args([
            "--mode",
            "once",
            "--config-path",
            "empty.toml",
            "--no-tui",
            "--dry-run",
            "--jav-download",
            "media",
            "--jav-output",
            "media/out",
            "--jav-failed",
            "media/JAV_failed",
            "--min-size-mb",
            "0",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("找到 1 个视频文件"), "{stdout}");
}

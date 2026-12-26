use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

fn cli(root: &Path) -> Command {
    let mut command = cli_with_server(root, "http://127.0.0.1:1");
    command.args(["--min-size-mb", "0"]);
    command
}

fn cli_with_server(root: &Path, server_url: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_metatube-cli-rs"));
    command
        .current_dir(root)
        .env_remove("PROXY")
        .env_remove("TOKEN")
        .env_remove("MIN_SIZE_MB")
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
            "--server-url",
            server_url,
        ]);
    command
}

// 只接受已剥离版本标记的番号。详情自带 -UC，用于确认服务端标记不会覆盖本地属性。
fn serve_movie(mut stream: TcpStream) {
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut lines = BufReader::new(&stream).lines();
    let request = lines.next().unwrap().unwrap();
    for line in lines {
        if line.unwrap().is_empty() {
            break;
        }
    }
    let movie = r#"{"id":"1","number":"ABC-123-UC","title":"Test","provider":"local","homepage":"","actors":["演员甲"]}"#;
    let body = match request.split_whitespace().nth(1) {
        Some("/v1/movies/search?q=ABC-123&fallback=true") => format!(r#"{{"data":[{movie}]}}"#),
        Some("/v1/movies/local/1?lazy=false") => format!(r#"{{"data":{movie}}}"#),
        _ => r#"{"error":{"code":400,"message":"unexpected request"}}"#.to_owned(),
    };
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    ).unwrap();
}

fn run_with_movie(root: &Path, dry_run: bool) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut command = cli_with_server(root, &format!("http://{}", listener.local_addr().unwrap()));
    command.arg("--no-actor-name-normalization");
    if dry_run {
        command.arg("--dry-run");
    }
    let log = root.join("cli.log");
    let mut child = command
        .stdout(fs::File::create(&log).unwrap())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            child.wait().unwrap();
            panic!("CLI 超时：{}", fs::read_to_string(&log).unwrap());
        }
        match listener.accept() {
            Ok((stream, _)) => serve_movie(stream),
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(5))
            }
            Err(e) => panic!("{e}"),
        }
    }
    let stdout = fs::read_to_string(log).unwrap();
    assert!(child.wait().unwrap().success(), "{stdout}");
    stdout
}

#[test]
fn test_organize_embedded_rules_preview_and_collision() {
    let root = tempfile::tempdir().unwrap();
    let input = root.path().join("in");
    fs::create_dir(&input).unwrap();
    let cases = [
        (
            "ABC-123-C-LTX.mp4",
            "已解码+有字幕",
            "ABC-123 - Restored-C.mp4",
        ),
        (
            "ABC-123-C_restored.mp4",
            "已解码+有字幕",
            "ABC-123 - Restored-C.mp4",
        ),
        ("ABC-123_restored.mp4", "已解码", "ABC-123 - Restored.mp4"),
    ];
    for (name, _, _) in cases {
        fs::write(input.join(name), name).unwrap();
    }
    let preview = run_with_movie(root.path(), true);
    for (name, label, target) in cases {
        assert!(
            preview.lines().any(|line| line.contains(name)
                && line.contains(label)
                && (label != "已解码" || !line.contains("有字幕"))),
            "{preview}"
        );
        assert!(
            preview
                .lines()
                .any(|line| line.contains(name) && line.contains(target)),
            "{preview}"
        );
        assert!(input.join(name).exists());
    }
    assert!(!root.path().join("out").exists());
    let stdout = run_with_movie(root.path(), false);
    let dir = root.path().join("out/演员甲/ABC-123");
    assert_eq!(
        fs::read_to_string(dir.join(cases[2].2)).unwrap(),
        cases[2].0
    );
    assert!(!input.join(cases[2].0).exists());
    // 并发归档时允许任一来源先到，但两个文件的内容都必须保留。
    let winner = fs::read_to_string(dir.join(cases[0].2)).unwrap();
    assert!(winner == cases[0].0 || winner == cases[1].0, "{stdout}");
    for (name, _, _) in &cases[..2] {
        if *name == winner {
            assert!(!input.join(name).exists());
        } else {
            assert_eq!(fs::read_to_string(input.join(name)).unwrap(), *name);
        }
    }
    assert!(!root.path().join("rules").exists());
}

#[test]
fn test_organize_fc2_offline_across_directories_and_duplicate_parts() {
    let root = tempfile::tempdir().unwrap();
    let input = root.path().join("in");
    fs::create_dir_all(input.join("nested")).unwrap();
    let files = [
        ("FC2-0012345-1.mp4", "Original - Part 1.mp4"),
        ("nested/FC2_PPV_0012345_02.mp4", "Original - Part 2.mp4"),
        ("FC-2-0012345-C-LTX-1.mp4", "Restored-C - Part 1.mp4"),
        ("FC2PPV-0012345-2-C_restored.mp4", "Restored-C - Part 2.mp4"),
        ("FC2-0012345-C Copy B.mp4", "Original-C Copy B.mp4"),
    ];
    for (name, _) in files {
        fs::write(input.join(name), name).unwrap();
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let server = format!("http://{}", listener.local_addr().unwrap());
    let preview = cli_with_server(root.path(), &server)
        .args(["--dry-run", "--concurrency", "1"])
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&preview.stdout);
    assert!(preview.status.success() && log.contains("5 成功"), "{log}");
    assert!(log.contains("FC2 Part 2 · 已解码+有字幕"), "{log}");
    assert!(
        !log.contains("缺少 Part") && !log.contains("未标分段"),
        "{log}"
    );
    assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
    assert!(!root.path().join("out").exists());
    let output = cli(root.path()).output().unwrap();
    let log = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success() && log.contains("5 成功"), "{log}");
    let dir = root.path().join("out/FC2/FC2-0012345");
    for (name, suffix) in files {
        assert!(!input.join(name).exists());
        assert_eq!(
            fs::read_to_string(dir.join(format!("FC2-0012345 - {suffix}"))).unwrap(),
            name
        );
    }
    assert_eq!(fs::read_dir(root.path().join("out")).unwrap().count(), 1);
    let duplicate = input.join("FC2PPV-0012345-CD01.mkv");
    fs::write(&duplicate, "duplicate").unwrap();
    let output = cli(root.path()).output().unwrap();
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 跳过"));
    assert_eq!(fs::read_to_string(&duplicate).unwrap(), "duplicate");
    assert_eq!(
        fs::read_to_string(dir.join("FC2-0012345 - Original - Part 1.mp4")).unwrap(),
        files[0].0
    );
    assert!(!root.path().join("failed").exists());
}

#[test]
fn test_organize_fc2_missing_parts_and_existing_versions() {
    let root = tempfile::tempdir().unwrap();
    let input = root.path().join("in");
    fs::create_dir(&input).unwrap();
    let run = || {
        let output = cli(root.path()).output().unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap()
    };
    fs::write(input.join("FC2-12345-2.mp4"), "two").unwrap();
    fs::write(input.join("FC2-12345-C-1.mp4"), "other").unwrap();
    let log = run();
    assert!(log.contains("缺少 Part 1"), "{log}");
    let dir = root.path().join("out/FC2/FC2-12345");
    assert!(dir.join("FC2-12345 - Original - Part 2.mp4").is_file());
    fs::write(input.join("FC2PPV-12345-01.mp4"), "one").unwrap();
    fs::write(input.join("FC2-12345-3.mp4"), "three").unwrap();
    let log = run();
    assert!(!log.contains("缺少 Part"), "{log}");
    fs::write(input.join("FC2-12345.mp4"), "unknown").unwrap();
    let log = run();
    assert!(log.contains("未标分段"), "{log}");
    assert_eq!(
        fs::read_to_string(dir.join("FC2-12345 - Original.mp4")).unwrap(),
        "unknown"
    );
}

#[test]
fn test_organize_conflicting_parts_leave_source_in_place() {
    let root = tempfile::tempdir().unwrap();
    let input = root.path().join("in");
    fs::create_dir(&input).unwrap();
    let video = input.join("ABC-123-CD1-Part2.mp4");
    fs::write(&video, b"original").unwrap();
    let stdout = run_with_movie(root.path(), false);
    assert!(stdout.contains("找到 1 个视频文件"), "{stdout}");
    assert!(stdout.contains("1 跳过"), "{stdout}");
    assert_eq!(fs::read(video).unwrap(), b"original");
    assert!(!root.path().join("out").exists());
    assert!(!root.path().join("failed").exists());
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

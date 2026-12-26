//! 路径只作为命令参数或标准输入传递，不拼入脚本。
use std::io::{self, Write};
use std::path::Path;
use std::process::{Command, Stdio};

pub fn copy(path: &Path) -> io::Result<String> {
    #[cfg(windows)]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        let mut cmd = Command::new("powershell.exe");
        cmd.creation_flags(0x08000000).args(["-NoProfile", "-NonInteractive", "-Command",
            "$ErrorActionPreference='Stop'; [Console]::InputEncoding=[Text.Encoding]::UTF8; Set-Clipboard -Value ([Console]::In.ReadToEnd())"]);
        cmd
    };
    #[cfg(target_os = "macos")]
    let mut cmd = Command::new("pbcopy");
    #[cfg(not(any(windows, target_os = "macos")))]
    let mut cmd = if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        Command::new("wl-copy")
    } else {
        let mut cmd = Command::new("xclip");
        cmd.args(["-selection", "clipboard"]);
        cmd
    };
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let written = child
        .stdin
        .take()
        .unwrap()
        .write_all(path.to_string_lossy().as_bytes());
    let status = child.wait()?;
    written?;
    if !status.success() {
        return Err(io::Error::other("剪贴板不可用"));
    }
    Ok("已复制路径".into())
}

pub fn locate(path: &Path) -> io::Result<String> {
    let path = std::path::absolute(path)?;
    let dir = path
        .parent()
        .filter(|p| p.is_dir())
        .ok_or_else(|| io::Error::other("目录不可用"))?;
    #[cfg(windows)]
    let mut cmd = Command::new("explorer.exe");
    #[cfg(target_os = "macos")]
    let mut cmd = Command::new("open");
    #[cfg(not(any(windows, target_os = "macos")))]
    let mut cmd = Command::new("xdg-open");
    let select = cfg!(any(windows, target_os = "macos")) && path.is_file();
    if select {
        cmd.arg(if cfg!(windows) { "/select," } else { "-R" })
            .arg(&path);
    } else {
        cmd.arg(dir);
    }
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(if select {
        "已请求定位文件"
    } else {
        "已请求打开目录"
    }
    .into())
}

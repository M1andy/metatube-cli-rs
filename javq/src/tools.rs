use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{ensure, Context, Result};
use regex::Regex;
use tempfile::NamedTempFile;
use zip::{write::SimpleFileOptions, ZipWriter};

use crate::config::Config;
use crate::platform::Group;
use crate::progress::clean;
use crate::scan::Rules;

pub fn pack(out: Option<PathBuf>, force: bool) -> Result<()> {
    let folder = format!("javq-{}", env!("CARGO_PKG_VERSION"));
    let path = out.unwrap_or_else(|| PathBuf::from(format!("{folder}.zip")));
    ensure!(
        !path.exists() || force,
        "已存在 {}，覆盖请加 --force",
        path.display()
    );
    ensure!(
        !path.exists()
            || path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("zip")),
        "仅允许覆盖 zip 文件"
    );
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut tmp = NamedTempFile::new_in(dir)?;
    {
        let mut zip = ZipWriter::new(&mut tmp);
        let options = SimpleFileOptions::default();
        zip.start_file(format!("{folder}/javq.exe"), options)?;
        io::copy(&mut File::open(std::env::current_exe()?)?, &mut zip)?;
        zip.start_file(format!("{folder}/README.md"), options)?;
        zip.write_all(include_bytes!("../README.md"))?;
        zip.start_file(format!("{folder}/LICENSE"), options)?;
        zip.write_all(include_bytes!("../../LICENSE"))?;
        zip.finish()?;
    }
    if force {
        tmp.persist(&path)?;
    } else {
        tmp.persist_noclobber(&path)?;
    }
    println!("已导出 {}，不包含配置、队列和日志", path.display());
    Ok(())
}

fn capture(command: &mut Command, timeout: u64) -> Result<String> {
    let mut output = tempfile::tempfile()?;
    command
        .stdin(Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(Stdio::null());
    let mut group = Group::spawn(command)?;
    let start = Instant::now();
    loop {
        if let Some(status) = group.child.try_wait()? {
            ensure!(status.success(), "退出码 {status}");
            output.rewind()?;
            let mut text = Vec::new();
            output.read_to_end(&mut text)?;
            return Ok(String::from_utf8_lossy(&text).into_owned());
        }
        ensure!(start.elapsed().as_secs() < timeout, "检查超时");
        thread::sleep(Duration::from_millis(100));
    }
}

fn gpu(cfg: &Config, text: &str) -> Result<()> {
    static UNSUPPORTED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(?:GTX\s*(?:[1-9]|10)\d{2}|GT\s*\d{3}|T4|V100|P100|A100|H100|H200|B100|B200|GB200)\b").unwrap()
    });
    static SUPPORTED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)\b(?:GTX\s*16\d{2}|RTX\s*(?:20|30|40|50)\d{2}|RTX\s+PRO|RTX\s+A\d+|Blackwell)\b",
        )
        .unwrap()
    });
    static FAST: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\b(?:RTX\s*50\d{2}|Blackwell)\b").unwrap());
    let device = cfg.jasna.device.trim().to_lowercase();
    let index = if device == "cuda" {
        0
    } else {
        device
            .strip_prefix("cuda:")
            .context("请配置 cuda:N")?
            .parse::<u32>()?
    };
    let mut selected = None;
    let mut seen = std::collections::HashSet::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let cols: Vec<_> = line.split(',').map(str::trim).collect();
        let [id, name, memory, driver] = cols.as_slice() else {
            anyhow::bail!("显卡信息列数异常")
        };
        let id = id.parse::<u32>()?;
        ensure!(seen.insert(id), "显卡编号重复");
        ensure!(!matches!(*name, "" | "N/A" | "[N/A]"), "显卡名称无效");
        let driver = driver
            .split('.')
            .next()
            .unwrap_or_default()
            .parse::<u32>()?;
        let memory = memory.to_ascii_lowercase();
        let (number, unit) = memory.split_at(
            memory
                .find(|c: char| !c.is_ascii_digit() && c != '.')
                .unwrap_or(memory.len()),
        );
        let mib = number.parse::<f64>()?
            * match unit.trim() {
                "gb" | "gib" => 1024.,
                "mb" | "mib" | "" => 1.,
                "kb" | "kib" => 1. / 1024.,
                "b" => 1. / 1048576.,
                _ => anyhow::bail!("显存单位无效"),
            };
        if index == id {
            selected = Some((*name, driver, mib));
        }
    }
    let (name, driver, mib) = selected.context("找不到指定的 GPU，请核对 jasna.device")?;
    ensure!(driver >= 610, "驱动 {driver} 低于原配置要求的 610");
    ensure!(mib >= 8192., "显存不足 8192 MiB");
    ensure!(!UNSUPPORTED.is_match(name), "显卡型号不支持 {name}");
    if !SUPPORTED.is_match(name) {
        println!("[WARN] 请核对显卡型号 {name}");
    }
    if cfg.restore.ltx_fast && !FAST.is_match(name) {
        println!("[WARN] 当前显卡可能忽略 ltx_fast");
    }
    if cfg.restore.ltx_large_canvas && mib < 12288. {
        println!("[WARN] 显存不足 12 GiB，可能忽略 ltx_large_canvas");
    }
    println!("[PASS] {device}  {name}  {mib} MiB  驱动 {driver}");
    Ok(())
}

pub fn doctor(cfg: &Config) -> Result<()> {
    let mut failed = 0;
    let mut check = |label: &str, result: Result<()>| {
        if let Err(e) = result {
            println!("[FAIL] {label}  {e:#}");
            failed += 1;
        }
    };
    let j = &cfg.jasna;
    let exe = (|| -> Result<()> {
        ensure!(j.exe.is_file(), "请检查 config.json 中的 jasna.exe");
        ensure!(j.working_dir.is_dir(), "请检查 jasna.working_dir");
        if !j.exe.as_os_str().is_ascii() {
            println!("[WARN] jasna 安装路径含非英文字符");
        }
        let text = capture(
            Command::new(&j.exe)
                .current_dir(&j.working_dir)
                .arg("--version"),
            180,
        )?;
        println!(
            "[PASS] jasna 可启动  {}",
            clean(text.lines().last().unwrap_or_default())
        );
        Ok(())
    })();
    check("jasna.exe", exe);
    check("扫描目录", Rules::new(cfg).scan(cfg, None));
    let device = j.device.trim().to_lowercase();
    if device != "cuda"
        && device
            .strip_prefix("cuda:")
            .is_none_or(|v| v.parse::<u32>().is_err())
    {
        check("GPU 设备", Err(anyhow::anyhow!("请配置 cuda:N")));
    } else {
        match capture(
            Command::new("nvidia-smi").args([
                "--query-gpu=index,name,memory.total,driver_version",
                "--format=csv,noheader",
            ]),
            15,
        ) {
            Ok(text) => check("GPU 设备", gpu(cfg, &text)),
            Err(e) => println!("[WARN] 无法检查 NVIDIA 显卡 {e}"),
        }
    }
    ensure!(
        failed == 0,
        "自检有 {failed} 项失败，请修复后再运行 javq doctor"
    );
    Ok(())
}

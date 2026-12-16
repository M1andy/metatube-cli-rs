use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{ensure, Context, Result};
use regex::Regex;
use rusqlite::{params, Connection};

use crate::config::Config;
use crate::db::now;

const SUFFIXES: [&str; 3] = ["_restored", " - restored", "_restored-extra"];
const RESUME: &str = ".jasna-resume";
const VIDEO: &[&str] = &[
    "mp4", "mkv", "avi", "mov", "wmv", "m4v", "ts", "iso", "strm", "m2ts", "flv", "mpg", "mpeg",
    "webm", "vob",
];

pub struct Rules {
    pattern: Regex,
    extensions: HashSet<String>,
    container: String,
    suffix: String,
}

fn stem(p: &Path) -> String {
    p.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}
fn extension(p: &Path) -> String {
    p.extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase()
}
pub fn resume(p: &Path) -> PathBuf {
    p.with_file_name(format!(".{}{RESUME}", stem(p)))
}

impl Rules {
    pub fn new(cfg: &Config) -> Self {
        let suffix = cfg.output.suffix.clone();
        let alternatives = if suffix == SUFFIXES[0] {
            SUFFIXES.join("|")
        } else {
            regex::escape(&suffix.to_lowercase())
        };
        Self {
            pattern: Regex::new(&format!(r"(?:{alternatives})(?:_\d+)?$")).unwrap(),
            extensions: cfg
                .scan
                .extensions
                .iter()
                .map(|s| s[1..].to_lowercase())
                .collect(),
            container: cfg.output.container.clone(),
            suffix,
        }
    }

    /// 启动前再次检查目录，防止扫描后出现的成品被覆盖。
    pub fn output(&self, src: &Path, saved: Option<&Path>) -> Result<(PathBuf, Option<PathBuf>)> {
        if let Some(path) = saved.filter(|p| p.is_file()) {
            return Ok((path.into(), Some(path.into())));
        }
        let dir = src.parent().context("源文件没有父目录")?;
        let folder = dir
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase();
        let compatible = [
            folder.clone(),
            format!("{folder}-c"),
            format!("{folder}-uc"),
        ];
        let name = stem(src);
        let lower = name.to_lowercase();
        let mut mixed = folder.chars().count() <= 1 || !compatible.contains(&lower);
        let mut existing = Vec::new();
        let container = self.container[1..].to_lowercase();
        if dir.try_exists()? {
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                if !entry.metadata()?.is_file() {
                    continue;
                }
                let path = entry.path();
                let base = stem(&path).to_lowercase();
                let ext = extension(&path);
                if let Some(m) = self.pattern.find(&base) {
                    if ext == container && base[..m.start()] == lower {
                        existing.push(path);
                    }
                } else if !compatible.contains(&base)
                    && (self.extensions.contains(&ext) || VIDEO.contains(&ext.as_str()))
                {
                    mixed = true;
                }
            }
        }
        let make = |suffix: &str| src.with_file_name(format!("{name}{suffix}{}", self.container));
        let output = if let Some(p) = saved {
            p.to_owned()
        } else if self.suffix != SUFFIXES[0] {
            make(&self.suffix)
        } else {
            SUFFIXES
                .iter()
                .map(|s| make(s))
                .find(|p| resume(p).is_dir())
                .unwrap_or_else(|| {
                    make(if mixed {
                        SUFFIXES[2]
                    } else if lower == folder {
                        SUFFIXES[1]
                    } else {
                        SUFFIXES[0]
                    })
                })
        };
        Ok((
            output,
            existing
                .into_iter()
                .min_by_key(|p| p.to_string_lossy().to_lowercase()),
        ))
    }

    pub fn scan(&self, cfg: &Config, db: Option<&mut Connection>) -> Result<()> {
        let root = &cfg.scan.input_root;
        ensure!(
            root.is_dir(),
            "请检查 scan.input_root，目录不存在 {}",
            root.display()
        );
        ensure!(
            !root.to_string_lossy().to_lowercase().ends_with(RESUME),
            "scan.input_root 不能指向断点目录"
        );
        let mut stack = vec![root.clone()];
        let mut files = Vec::new();
        let mut skipped = 0;
        let mut ignored = 0;
        let mut warnings = 0;
        let mut warn = |path: &Path, err: std::io::Error| {
            warnings += 1;
            if warnings <= 3 {
                eprintln!("[警告] 无法读取 {} {err}", path.display());
            }
        };
        let container = self.container[1..].to_lowercase();
        while let Some(dir) = stack.pop() {
            let mut dirs = Vec::new();
            let mut sources = Vec::new();
            let mut outputs: HashMap<String, Vec<String>> = HashMap::new();
            let mut resumes = HashSet::new();
            let entries = match fs::read_dir(&dir) {
                Ok(e) => e,
                Err(e) => {
                    warn(&dir, e);
                    continue;
                }
            };
            for item in entries {
                let entry = match item {
                    Ok(v) => v,
                    Err(e) => {
                        warn(&dir, e);
                        continue;
                    }
                };
                let p = entry.path();
                let meta = match entry.metadata() {
                    Ok(m) => m,
                    Err(e) => {
                        warn(&p, e);
                        continue;
                    }
                };
                if meta.is_dir() {
                    let name = entry.file_name().to_string_lossy().to_lowercase();
                    if name.ends_with(RESUME) {
                        ignored += 1;
                        resumes.insert(name);
                    } else if meta.file_attributes() & 0x400 == 0 {
                        // 忽略重解析点（含目录联接），避免遇到循环路径。
                        dirs.push(p);
                    }
                } else if meta.is_file() {
                    let ext = extension(&p);
                    if ext != container && !self.extensions.contains(&ext) {
                        continue;
                    }
                    let base = stem(&p).to_lowercase();
                    if let Some(m) = self.pattern.find(&base) {
                        if ext == container {
                            outputs
                                .entry(base[..m.start()].into())
                                .or_default()
                                .push(base);
                        }
                    } else if self.extensions.contains(&ext) {
                        sources.push((p, base, meta));
                    }
                }
            }
            dirs.sort_unstable();
            stack.extend(dirs.into_iter().rev());
            sources.sort_unstable_by(|a, b| a.0.cmp(&b.0));
            for (p, base, meta) in sources {
                if let Some(found) = outputs.get(&base) {
                    skipped += 1;
                    if found
                        .iter()
                        .any(|s| resumes.contains(&format!(".{s}{RESUME}")))
                    {
                        eprintln!(
                            "[警告] 已有输出旁仍有断点目录，请核查完整性 {}",
                            p.display()
                        );
                    }
                    continue;
                }
                if (meta.len() as f64) < cfg.scan.min_size_mb * 1e6 {
                    continue;
                }
                let modified = match meta.modified() {
                    Ok(t) => t,
                    Err(e) => {
                        warn(&p, e);
                        continue;
                    }
                };
                let mtime = modified
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs_f64())
                    .unwrap_or_else(|e| -e.duration().as_secs_f64());
                let path = p.to_str().context("源文件名无法用 UTF-8 表示")?.to_owned();
                let key = path.replace('/', "\\").to_lowercase();
                files.push((key, path, meta.len(), mtime));
            }
        }
        if warnings > 0 {
            eprintln!("[警告] 共 {warnings} 项无法读取");
        }
        let summary = format!(
            "发现 {} 个待处理视频，跳过已有输出 {skipped} 个，忽略断点目录 {ignored} 个",
            files.len()
        );
        let Some(db) = db else {
            println!("[PASS] 扫描目录 {summary}");
            return Ok(());
        };
        let tx = db.transaction()?;
        let mut added = 0;
        let mut updated = 0;
        let timestamp = now();
        {
            let mut update = tx.prepare(
                "UPDATE jobs SET src_size=?1, src_mtime=?2
                 WHERE src_key=?3 AND status='pending'
                 AND (src_size IS NOT ?1 OR src_mtime IS NOT ?2)",
            )?;
            let mut insert = tx.prepare(
                "INSERT INTO jobs(src_key,src_path,src_size,src_mtime,added_at)
                 SELECT ?1,?2,?3,?4,?5 WHERE NOT EXISTS (SELECT 1 FROM jobs WHERE src_key=?1)",
            )?;
            for (key, path, size, mtime) in files {
                updated += update.execute(params![size, mtime, key])?;
                added += insert.execute(params![key, path, size, mtime, timestamp])?;
            }
        }
        tx.commit()?;
        println!("扫描完成，{summary}，新入队 {added} 个，更新 {updated} 个");
        Ok(())
    }
}

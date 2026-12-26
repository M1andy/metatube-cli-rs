//! 只检查本轮涉及的本地版本。预览时合并预期文件和已有归档。
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use tracing::warn;

use super::schema::Value;
use super::{parse, Source};
use crate::scanner::is_video;

#[derive(Default)]
pub struct Parts {
    directories: Mutex<BTreeMap<PathBuf, BTreeMap<String, Version>>>,
}

#[derive(Default)]
struct Version {
    touched: bool,
    unnumbered: bool,
    numbers: BTreeSet<u64>,
    pending: BTreeSet<u64>,
}

fn version_key(source: &Source) -> String {
    let mut key = format!("{} [{}]", source.search_number, source.label());
    if let Some(Value::Text(copy)) = source.attributes.get("copy") {
        key.push_str(" Copy ");
        key.push_str(copy);
    }
    key
}

impl Version {
    fn add(&mut self, source: &Source) {
        if let Some(n) = source.part() {
            self.numbers.insert(n);
        } else {
            self.unnumbered = true;
        }
    }

    fn check(&self, key: &str) {
        if self.unnumbered && !self.numbers.is_empty() {
            warn!("{key} 同时存在未标分段的文件和分段文件，请核对，未自动推断分段");
        }
        let mut expected = 1;
        for &n in &self.numbers {
            if n.saturating_sub(expected) > 1 {
                warn!("{key} 缺少 Part {expected} 至 Part {}", n - 1);
            } else if n > expected {
                warn!("{key} 缺少 Part {expected}");
            }
            expected = n.saturating_add(1);
        }
    }
}

fn archived_versions(dir: &Path) -> BTreeMap<String, Version> {
    let mut versions = BTreeMap::<String, Version>::new();
    match fs::read_dir(dir) {
        Ok(entries) => {
            for entry in entries.flatten() {
                let path = entry.path();
                if !is_video(&path) || !entry.file_type().is_ok_and(|ty| ty.is_file()) {
                    continue;
                }
                if let Ok(source) = parse(&path) {
                    versions
                        .entry(version_key(&source))
                        .or_default()
                        .add(&source);
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => warn!("无法核对分段 {}: {e}", dir.display()),
    }
    versions
}

impl Parts {
    /// 同版本同分段只允许归档一次，即使文件扩展名不同。读取目录期间不持锁。
    pub async fn reserve(&self, source: &Source, dir: &Path) -> anyhow::Result<bool> {
        if !self.directories.lock().unwrap().contains_key(dir) {
            let path = dir.to_owned();
            let archived = tokio::task::spawn_blocking(move || archived_versions(&path)).await?;
            self.directories
                .lock()
                .unwrap()
                .entry(dir.to_owned())
                .or_insert(archived);
        }
        let mut directories = self.directories.lock().unwrap();
        let version = directories
            .get_mut(dir)
            .unwrap()
            .entry(version_key(source))
            .or_default();
        version.touched = true;
        Ok(source
            .part()
            .is_none_or(|n| !version.numbers.contains(&n) && version.pending.insert(n)))
    }

    pub fn finish(&self, source: &Source, dir: &Path, success: bool) {
        let mut directories = self.directories.lock().unwrap();
        let version = directories
            .get_mut(dir)
            .unwrap()
            .get_mut(&version_key(source))
            .unwrap();
        if let Some(n) = source.part() {
            version.pending.remove(&n);
        }
        if success {
            version.add(source);
        }
    }

    pub fn check(&self) {
        let directories = std::mem::take(&mut *self.directories.lock().unwrap());
        for versions in directories.into_values() {
            for (key, version) in versions {
                if version.touched {
                    version.check(&key);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{parse, Parts};

    #[tokio::test]
    async fn test_parts_reservation_release_and_version_isolation() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let parts = Parts::default();
        let one = parse(Path::new("FC2-123-1.mp4")).unwrap();
        let duplicate = parse(Path::new("FC2PPV-123_01.mkv")).unwrap();
        assert!(parts.reserve(&one, dir).await.unwrap());
        assert!(!parts.reserve(&duplicate, dir).await.unwrap());
        parts.finish(&one, dir, false);
        assert!(parts.reserve(&duplicate, dir).await.unwrap());
        parts.finish(&duplicate, dir, true);
        assert!(!parts.reserve(&one, dir).await.unwrap());
        for name in [
            "FC2-123-1-C.mp4",
            "FC2-123-1 Copy B.mp4",
            "FC2-123-1-LTX.mp4",
        ] {
            let other = parse(Path::new(name)).unwrap();
            assert!(parts.reserve(&other, dir).await.unwrap());
            parts.finish(&other, dir, true);
        }
        parts.check();
        assert!(parts.reserve(&one, dir).await.unwrap());
    }
}

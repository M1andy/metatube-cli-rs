use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{ensure, Context, Result};

use super::schema::{Capture, Series, Value};
use super::ENGINE;
use crate::number;

#[derive(Default)]
pub struct Source {
    pub search_number: String,
    pub(super) series: Option<&'static Series>,
    pub(super) attributes: BTreeMap<String, Value>,
    pub matched_rules: Vec<&'static str>,
}

impl Source {
    pub fn local(&self) -> bool {
        self.series.is_some()
    }

    pub fn part(&self) -> Option<u64> {
        match self.attributes.get("part") {
            Some(Value::Number(n)) => Some(*n),
            _ => None,
        }
    }

    pub fn display_label(&self) -> String {
        let Some(series) = self.series else {
            return self.label().to_owned();
        };
        let part = self
            .part()
            .map(|n| format!(" Part {n}"))
            .unwrap_or_default();
        format!("{}{part} · {}", series.name, self.label())
    }

    pub fn label(&self) -> &'static str {
        let enabled = |key: &str| self.attributes.get(key) == Some(&Value::Flag(true));
        match (enabled("decoded"), enabled("subtitled")) {
            (true, true) => "已解码+有字幕",
            (true, false) => "已解码",
            (false, true) => "有字幕",
            (false, false) => "无标记",
        }
    }

    fn merge(&mut self, key: &str, value: Value) -> Result<()> {
        if let Some(current) = self.attributes.get_mut(key) {
            if let (Value::Flag(a), Value::Flag(b)) = (&mut *current, &value) {
                *a |= b;
            } else {
                ensure!(*current == value, "文件属性 {key} 冲突");
            }
        } else {
            self.attributes.insert(key.to_owned(), value);
        }
        Ok(())
    }
}

/// 每次只消费一个末尾标记，重新从最高优先级开始匹配。
pub fn parse(path: &Path) -> Result<Source> {
    let mut stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .context("文件名无效")?;
    let mut source = Source::default();
    // 先锁定系列编号，只在后面的文本上循环解析，避免短番号被当成分段。
    let mut extra = &[][..];
    for series in &ENGINE.series {
        if let Some(caps) = series.matcher.captures(stem) {
            let id = caps.name("series_id").context("缺少系列编号")?;
            ensure!(!id.is_empty(), "系列编号为空");
            source.series = Some(&series.config);
            source.search_number = series.config.number.replace("{series_id}", id.as_str());
            source.merge("series_id", Value::Text(id.as_str().to_owned()))?;
            source.merge("series", Value::Text(series.config.name.clone()))?;
            stem = &stem[id.end()..];
            extra = &series.input;
            break;
        }
    }
    while let Some((caps, rule)) = extra
        .iter()
        .chain(&ENGINE.input)
        .find_map(|(re, rule)| re.captures(stem).map(|caps| (caps, rule)))
    {
        for (key, value) in &rule.set {
            source.merge(key, value.clone())?;
        }
        for (name, kind) in &rule.capture {
            let Some(m) = caps.name(name) else { continue };
            let value = match kind {
                Capture::Integer => Value::Number(m.as_str().parse().context("无效数字标记")?),
                Capture::Uppercase => Value::Text(m.as_str().to_ascii_uppercase()),
                Capture::Text => Value::Text(m.as_str().to_owned()),
            };
            source.merge(name, value)?;
        }
        source.matched_rules.push(&rule.name);
        if !rule.consume {
            break;
        }
        let end = caps
            .name("keep")
            .map_or_else(|| caps.get(0).unwrap().start(), |m| m.end());
        ensure!(end < stem.len(), "规则 {} 未消费后缀", rule.name);
        stem = &stem[..end];
    }
    if !source.local() {
        source.search_number = number::trim(stem);
    }
    Ok(source)
}

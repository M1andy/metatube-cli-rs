use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use anyhow::{ensure, Result};
use regex::{Captures, Regex};

use super::schema::{Component, Value};
use super::{Source, ENGINE};

fn component(spec: &Component, source: &Source) -> String {
    match spec {
        Component::Switch {
            field,
            true_value,
            false_value,
        } => {
            if source.attributes.get(field) == Some(&Value::Flag(true)) {
                true_value.clone()
            } else {
                false_value.clone()
            }
        }
        Component::Format {
            field,
            format,
            empty,
        } => match source.attributes.get(field) {
            Some(Value::Number(n)) => format.replace("{value}", &n.to_string()),
            Some(Value::Text(text)) => format.replace("{value}", text),
            _ => empty.clone(),
        },
    }
}

/// 逐段渲染并校验，避免元数据或捕获值引入额外路径层级。
pub fn destination(
    root: &Path,
    actors: &str,
    number: &str,
    file: &Path,
    source: &Source,
) -> Result<PathBuf> {
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{(\w+)\}").unwrap());
    let profile = &ENGINE.profile;
    let (directory, number) = match source.series {
        Some(series) => (&series.directory, source.search_number.as_str()),
        None => (&profile.output.directory, number),
    };
    let ext = file.extension().and_then(|s| s.to_str()).unwrap_or("mp4");
    let mut values = BTreeMap::from([
        ("actors", actors.to_owned()),
        ("number", number.to_owned()),
        ("ext", ext.to_owned()),
    ]);
    for (name, spec) in &profile.components {
        values.insert(name, component(spec, source));
    }
    let mut dest = root.to_owned();
    for template in directory
        .split('/')
        .chain([profile.output.filename.as_str()])
    {
        let part = TOKEN.replace_all(template, |caps: &Captures<'_>| values[&caps[1]].as_str());
        ensure!(
            !part.trim().is_empty()
                && !matches!(part.trim(), "." | "..")
                && !part.contains(['/', '\\', ':']),
            "归档路径无效: {part}"
        );
        dest.push(part.as_ref());
    }
    Ok(dest)
}

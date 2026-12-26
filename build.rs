use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};
use regex::Regex;
use serde::Deserialize;

#[path = "src/naming/schema.rs"]
mod schema;

use schema::{Capture, Component, Profile, Rule, Rules, Series, Value};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SeriesFile {
    name: String,
    enabled: Option<bool>,
    pattern: String,
    number: String,
    directory: String,
    #[serde(default)]
    rules: Vec<Input>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InputFile {
    rules: Vec<Input>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    name: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    values: Vec<String>,
    pattern: Option<String>,
    priority: Option<i32>,
    enabled: Option<bool>,
    consume: Option<bool>,
    #[serde(default)]
    set: BTreeMap<String, Value>,
    #[serde(default)]
    capture: BTreeMap<String, Capture>,
}

fn files(dir: &str) -> Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "toml") {
            paths.push(path);
        }
    }
    paths.sort();
    Ok(paths)
}

fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    toml::from_str(&fs::read_to_string(path)?).with_context(|| path.display().to_string())
}

fn compile(input: Input) -> Result<Rule> {
    let body = match input.kind.as_str() {
        "suffix" | "suffix_literal" => {
            ensure!(
                input.pattern.is_none() && !input.values.is_empty(),
                "后缀规则需要 values"
            );
            ensure!(input.values.iter().all(|v| !v.is_empty()), "后缀不能为空");
            let prefix = if input.kind == "suffix" { "[-_.]" } else { "" };
            let values = input
                .values
                .iter()
                .map(|s| regex::escape(s))
                .collect::<Vec<_>>();
            format!("{prefix}(?:{})", values.join("|"))
        }
        "regex" => {
            ensure!(input.values.is_empty(), "正则规则不接受 values");
            input.pattern.context("缺少 pattern")?
        }
        other => bail!("未知规则类型 {other}"),
    };
    let pattern = format!(r"(?i)(?:{body})\z");
    let re = Regex::new(&pattern)?;
    ensure!(!re.is_match(""), "禁止匹配空后缀");
    for key in input.capture.keys() {
        ensure!(
            key != "keep" && re.capture_names().flatten().any(|n| n == key),
            "找不到可提取的命名组 {key}"
        );
        ensure!(!input.set.contains_key(key), "重复设置属性 {key}");
    }
    Ok(Rule {
        name: input.name,
        pattern,
        consume: input.consume.unwrap_or(true),
        set: input.set,
        capture: input.capture,
    })
}

fn check_template(template: &str, fields: &BTreeSet<&str>) -> Result<()> {
    let token = Regex::new(r"\{([a-zA-Z_][a-zA-Z_0-9]*)\}")?;
    for caps in token.captures_iter(template) {
        ensure!(fields.contains(&caps[1]), "未知占位符 {}", &caps[0]);
    }
    ensure!(
        !token.replace_all(template, "").contains(['{', '}']),
        "模板括号错误 {template}"
    );
    Ok(())
}

fn validate_output(profile: &Profile, fields: &BTreeMap<String, bool>) -> Result<()> {
    let mut names = BTreeSet::from(["actors", "number", "ext"]);
    for (name, component) in &profile.components {
        ensure!(names.insert(name), "组件名称 {name} 已保留");
        let (field, flag) = match component {
            Component::Switch { field, .. } => (field, true),
            Component::Format { field, format, .. } => {
                check_template(format, &BTreeSet::from(["value"]))?;
                ensure!(format.contains("{value}"), "组件 {name} 缺少 {{value}}");
                (field, false)
            }
        };
        ensure!(
            fields.get(field) == Some(&flag),
            "组件 {name} 的属性 {field} 未定义或类型错误"
        );
    }
    let output = &profile.output;
    check_template(&output.filename, &names)?;
    check_template(&output.directory, &names)?;
    ensure!(
        !output.filename.contains(['/', '\\']) && output.filename.ends_with(".{ext}"),
        "文件名必须以 .{{ext}} 结尾且不能包含路径分隔符"
    );
    validate_directory(&output.directory)
}

fn validate_directory(directory: &str) -> Result<()> {
    ensure!(
        directory
            .split('/')
            .all(|p| !matches!(p, "" | "." | "..") && !p.contains(['\\', ':'])),
        "目录模板必须使用相对路径"
    );
    Ok(())
}

fn compile_inputs(
    files: Vec<(PathBuf, Vec<Input>)>,
    fields: &mut BTreeMap<String, bool>,
) -> Result<Vec<Rule>> {
    let mut names = BTreeSet::new();
    let mut patterns = BTreeSet::new();
    let mut inputs = Vec::new();
    for (path, definitions) in files {
        for input in definitions {
            if input.enabled == Some(false) {
                continue;
            }
            let location = format!("{} 规则 {}", path.display(), input.name);
            ensure!(
                !input.name.is_empty() && names.insert(input.name.clone()),
                "{location} 名称为空或重复"
            );
            let priority = input.priority.unwrap_or_default();
            let rule = compile(input).with_context(|| location.clone())?;
            ensure!(
                patterns.insert(rule.pattern.clone()),
                "{location} 匹配式重复"
            );
            for (key, flag) in rule
                .set
                .iter()
                .map(|(k, v)| (k, matches!(v, Value::Flag(_))))
                .chain(rule.capture.keys().map(|k| (k, false)))
            {
                ensure!(
                    fields
                        .insert(key.clone(), flag)
                        .is_none_or(|old| old == flag),
                    "{location} 属性 {key} 类型冲突"
                );
            }
            inputs.push((priority, rule));
        }
    }
    inputs.sort_by_key(|(priority, _)| std::cmp::Reverse(*priority));
    Ok(inputs.into_iter().map(|(_, rule)| rule).collect())
}

fn compile_series(
    path: PathBuf,
    file: SeriesFile,
    fields: &mut BTreeMap<String, bool>,
) -> Result<Series> {
    let pattern = format!("(?i){}", file.pattern);
    let re = Regex::new(&pattern)?;
    ensure!(
        !file.name.trim().is_empty() && re.capture_names().flatten().any(|n| n == "series_id"),
        "系列必须有名称和 series_id 捕获组"
    );
    check_template(&file.number, &BTreeSet::from(["series_id"]))?;
    ensure!(
        file.number.contains("{series_id}") && !file.number.contains(['/', '\\', ':']),
        "系列番号必须包含 {{series_id}} 且不含路径分隔符"
    );
    check_template(&file.directory, &BTreeSet::from(["number"]))?;
    validate_directory(&file.directory)?;
    Ok(Series {
        name: file.name,
        pattern,
        number: file.number,
        directory: file.directory,
        rules: compile_inputs(vec![(path, file.rules)], fields)?,
    })
}

fn main() -> Result<()> {
    println!("cargo:rerun-if-changed=rules");
    let mut fields = BTreeMap::from([
        ("decoded".to_owned(), true),
        ("subtitled".to_owned(), true),
        ("part".to_owned(), false),
        ("copy".to_owned(), false),
        ("series".to_owned(), false),
        ("series_id".to_owned(), false),
    ]);
    let mut definitions = Vec::new();
    for path in files("rules/input")? {
        let file = read::<InputFile>(&path)?;
        definitions.push((path, file.rules));
    }
    let input = compile_inputs(definitions, &mut fields)?;
    let mut series = Vec::new();
    let mut names = BTreeSet::new();
    let series_files = if Path::new("rules/series").try_exists()? {
        files("rules/series")?
    } else {
        Vec::new()
    };
    for path in series_files {
        let file = read::<SeriesFile>(&path)?;
        if file.enabled != Some(false) {
            ensure!(
                names.insert(file.name.to_lowercase()),
                "重复系列 {}",
                file.name
            );
            series.push(
                compile_series(path.clone(), file, &mut fields)
                    .with_context(|| path.display().to_string())?,
            );
        }
    }
    let outputs = files("rules/output")?;
    ensure!(outputs.len() == 1, "rules/output 需要一个命名模板文件");
    let profile = read(&outputs[0])?;
    validate_output(&profile, &fields).with_context(|| outputs[0].display().to_string())?;
    let rules = Rules {
        input,
        series,
        profile,
    };
    let out = PathBuf::from(env::var_os("OUT_DIR").context("缺少 OUT_DIR")?);
    fs::write(out.join("rules.json"), serde_json::to_vec(&rules)?)?;
    Ok(())
}

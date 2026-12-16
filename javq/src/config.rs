use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use anyhow::{ensure, Context, Result};
use regex::{Captures, Regex};
use serde::Deserialize;
use serde_json::Value;

const DEFAULTS: &str = include_str!("../defaults.json");

#[derive(Deserialize)]
pub struct Config {
    pub jasna: Jasna,
    pub scan: Scan,
    pub output: Output,
    pub restore: Restore,
    detection: Detection,
    secondary: Secondary,
    encode: Encode,
    pub queue: Queue,
}

#[derive(Deserialize)]
pub struct Jasna {
    pub exe: PathBuf,
    pub working_dir: PathBuf,
    pub device: String,
    batch_size: u32,
    extra_args: Vec<Value>,
}

#[derive(Deserialize)]
pub struct Scan {
    pub input_root: PathBuf,
    pub extensions: Vec<String>,
    pub min_size_mb: f64,
}

#[derive(Deserialize)]
pub struct Output {
    pub suffix: String,
    pub container: String,
}

#[derive(Deserialize)]
pub struct Queue {
    pub max_attempts: u32,
    pub progress_write_sec: f64,
    pub grace_period_sec: f64,
    pub heartbeat_stale_sec: f64,
    pub poll_stop_sec: f64,
}

#[derive(Deserialize)]
pub struct Restore {
    model: String,
    pub ltx_fast: bool,
    ltx_seed: i64,
    pub ltx_large_canvas: bool,
    ltx_auto_split_percent: Option<f64>,
    fp16: bool,
    compile_basicvsrpp: bool,
}

#[derive(Deserialize)]
struct Detection {
    model: String,
    score_threshold: f64,
    max_gap: u32,
    min_duration: f64,
    scene_detection: bool,
}

#[derive(Deserialize)]
struct Secondary {
    method: String,
    rtx_quality: String,
}

#[derive(Deserialize)]
struct Encode {
    codec: String,
    cq: u32,
    sharpen: f64,
}

fn expand(path: &str) -> Result<PathBuf> {
    static VAR: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"%([^%]+)%|\$\{([^}]+)\}|\$(\w+)").unwrap());
    if path.is_empty() {
        return Ok(PathBuf::new());
    }
    let expanded = VAR.replace_all(path, |c: &Captures| {
        let key = c.iter().skip(1).flatten().next().unwrap();
        env::var(key.as_str()).unwrap_or_else(|_| c[0].to_string())
    });
    let mut path = PathBuf::from(expanded.as_ref());
    if let (Ok(rest), Some(home)) = (path.strip_prefix("~"), env::var_os("USERPROFILE")) {
        path = PathBuf::from(home).join(rest);
    }
    Ok(std::path::absolute(path)?)
}

pub fn load() -> Result<(Config, Value)> {
    let path = Path::new("config.json");
    if !path.try_exists()? {
        fs::write(path, DEFAULTS)?;
        eprintln!("已生成 config.json，请填写 jasna.exe 和 scan.input_root 后运行 javq doctor");
    }
    let text = fs::read_to_string(path)?;
    parse(text.trim_start_matches('\u{feff}')).context("请检查 config.json")
}

fn parse(text: &str) -> Result<(Config, Value)> {
    let mut cfg: Value = serde_json::from_str(DEFAULTS)?;
    let user: Value = serde_json::from_str(text)?;
    for (section, fields) in user.as_object().context("顶层须为 JSON 对象")? {
        if let Some(defaults) = cfg[section].as_object_mut() {
            let values = fields
                .as_object()
                .with_context(|| format!("{section} 须为 JSON 对象"))?;
            defaults.extend(values.clone());
        } else {
            cfg[section] = fields.clone();
        }
    }
    for (section, key) in [
        ("jasna", "exe"),
        ("jasna", "working_dir"),
        ("scan", "input_root"),
    ] {
        let field = &mut cfg[section][key];
        let path = field
            .as_str()
            .with_context(|| format!("{section}.{key} 须为字符串"))?;
        *field = serde_json::to_value(expand(path)?)?;
    }
    if cfg["jasna"]["working_dir"] == "" {
        let exe = Path::new(cfg["jasna"]["exe"].as_str().unwrap());
        if let Some(parent) = exe.parent() {
            cfg["jasna"]["working_dir"] = serde_json::to_value(parent)?;
        }
    }
    let config: Config = serde_json::from_value(cfg.clone())?;
    config.validate()?;
    Ok((config, cfg))
}

impl Config {
    fn validate(&self) -> Result<()> {
        let j = &self.jasna;
        let q = &self.queue;
        let r = &self.restore;
        let d = &self.detection;
        for (key, val) in [
            ("jasna.device", &j.device),
            ("restore.model", &r.model),
            ("detection.model", &d.model),
            ("secondary.method", &self.secondary.method),
            ("secondary.rtx_quality", &self.secondary.rtx_quality),
            ("encode.codec", &self.encode.codec),
        ] {
            ensure!(!val.trim().is_empty(), "{key} 不能为空");
        }
        let valid = |s: &str| {
            !s.trim().is_empty()
                && !s.contains(['<', '>', ':', '"', '/', '\\', '|', '?', '*', '\0'])
        };
        let ext = |s: &str| valid(s) && s.starts_with('.') && s.len() > 1;
        ensure!(valid(&self.output.suffix), "output.suffix 无效");
        ensure!(ext(&self.output.container), "output.container 无效");
        ensure!(
            self.scan.extensions.iter().all(|s| ext(s)),
            "scan.extensions 无效"
        );
        ensure!(self.scan.min_size_mb >= 0., "scan.min_size_mb 不能为负");
        ensure!(j.batch_size > 0, "jasna.batch_size 至少为 1");
        ensure!(
            j.extra_args.iter().all(|v| v.is_string() || v.is_number()),
            "jasna.extra_args 仅允许字符串和数字"
        );
        ensure!(
            (0.0..=100.).contains(&r.ltx_auto_split_percent.unwrap_or_default()),
            "restore.ltx_auto_split_percent 超出范围"
        );
        ensure!(
            (0.0..=1.).contains(&d.score_threshold),
            "detection.score_threshold 超出范围"
        );
        ensure!(
            d.min_duration >= 0. && self.encode.sharpen >= 0.,
            "detection.min_duration 和 encode.sharpen 不能为负"
        );
        ensure!(
            q.max_attempts > 0 && q.grace_period_sec >= 0.,
            "queue.max_attempts 或 queue.grace_period_sec 无效"
        );
        ensure!(
            q.progress_write_sec >= 0.01 && q.poll_stop_sec >= 0.01,
            "queue.progress_write_sec 和 queue.poll_stop_sec 不能小于 0.01"
        );
        ensure!(
            q.heartbeat_stale_sec > q.progress_write_sec,
            "queue.heartbeat_stale_sec 必须大于 queue.progress_write_sec"
        );
        Ok(())
    }

    /// 保持旧版参数顺序与数字格式，断点依赖于实际启动命令。
    pub fn command(&self, src: &Path, out: &Path) -> Vec<String> {
        let j = &self.jasna;
        let r = &self.restore;
        let d = &self.detection;
        let flag = |v: bool, name: &str| {
            if v {
                format!("--{name}")
            } else {
                format!("--no-{name}")
            }
        };
        let mut cmd = vec![
            j.exe.display().to_string(),
            "--input".into(),
            src.display().to_string(),
            "--output".into(),
            out.display().to_string(),
            "--device".into(),
            j.device.clone(),
            "--batch-size".into(),
            j.batch_size.to_string(),
            "--restoration-model-name".into(),
            r.model.clone(),
            "--ltx-seed".into(),
            r.ltx_seed.to_string(),
            flag(r.ltx_fast, "ltx-fast"),
            flag(r.ltx_large_canvas, "ltx-large-canvas"),
            flag(r.fp16, "fp16"),
            flag(r.compile_basicvsrpp, "compile-basicvsrpp"),
            "--detection-model".into(),
            d.model.clone(),
            "--detection-score-threshold".into(),
            d.score_threshold.to_string(),
            "--max-detection-gap".into(),
            d.max_gap.to_string(),
            "--min-detection-duration".into(),
            d.min_duration.to_string(),
            flag(d.scene_detection, "scene-detection"),
            "--secondary-restoration".into(),
            self.secondary.method.clone(),
            "--rtx-quality".into(),
            self.secondary.rtx_quality.clone(),
            "--codec".into(),
            self.encode.codec.clone(),
            "--cq".into(),
            self.encode.cq.to_string(),
            "--sharpen".into(),
            self.encode.sharpen.to_string(),
        ];
        if let Some(split) = r.ltx_auto_split_percent.filter(|v| *v > 0.) {
            cmd.extend(["--ltx-auto-split".into(), split.to_string()]);
        }
        cmd.extend(j.extra_args.iter().map(|v| match v {
            Value::String(s) => s.clone(),
            _ => v.to_string(),
        }));
        cmd
    }
}

pub fn command_line(args: &[String]) -> String {
    args.iter()
        .map(|s| {
            let quoted = s.is_empty() || s.contains([' ', '\t']);
            let mut output = String::new();
            if quoted {
                output.push('"');
            }
            let mut slashes = 0;
            for c in s.chars() {
                if c == '\\' {
                    slashes += 1;
                    continue;
                }
                if c == '"' {
                    slashes = slashes * 2 + 1;
                }
                output.extend(std::iter::repeat_n('\\', slashes));
                slashes = 0;
                output.push(c);
            }
            output.extend(std::iter::repeat_n(
                '\\',
                if quoted { slashes * 2 } else { slashes },
            ));
            if quoted {
                output.push('"');
            }
            output
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::{command_line, parse};
    #[test]
    fn test_config_validation() {
        for bad in [
            r#"{"output":{"suffix":""}}"#,
            r#"{"jasna":{"extra_args":[true]}}"#,
            r#"{"queue":{"heartbeat_stale_sec":2}}"#,
        ] {
            assert!(parse(bad).is_err());
        }
        let (cfg,_)=parse(r#"{"jasna":{"exe":"bin/j.exe","extra_args":["--foo",2]},"restore":{"ltx_auto_split_percent":null}}"#).unwrap();
        assert_eq!(cfg.jasna.exe.parent().unwrap(), cfg.jasna.working_dir);
        let line = command_line(&cfg.command("a b".as_ref(), "c".as_ref()));
        assert!(line.contains("--input \"a b\""));
        assert!(line.ends_with("--sharpen 0 --foo 2"));
    }
}

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

use regex::Regex;
use rusqlite::Connection;

static ANSI: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b\[[0-?]*[ -/]*[@-~]|\x1b[ -/]*[^\[\]]|[\x00-\x1f\x7f-\x9f]").unwrap()
});
static SKIP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:install(?:ation|ing)?|verif(?:y|ying|ied|ication)|check(?:ing|ed)?|download(?:ing)?|extract(?:ing)?|unpack(?:ing)?|speed\s+test|error|exception|traceback|failed|failure|fatal|invalid|missing|warning|warn|denied)\b").unwrap()
});
static TQDM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"([a-zA-Z][^:|]{0,99}?):\s*(\d{1,3}(?:\.\d+)?)\s*%\|").unwrap());
static COUNT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\|\s*([\d,]+)\s*/\s*([\d,]+)(?:\s|\[|$)").unwrap());
static PERCENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[^\d.])(\d{1,3}(?:\.\d+)?)\s*%").unwrap());
static HINT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:progress|processing|restoring|restoration|denois\w*|encod\w*|compos\w*|scan(?:ning)?|frames?|steps?)\b").unwrap()
});

const STAGES: [&str; 6] = [
    "Mosaic scan",
    "Processing video",
    "LTX 1/4 scan",
    "LTX 2/4 encode",
    "LTX 3/4 denoise",
    "LTX 4/4 compose",
];
const WEIGHTS: [f64; 6] = [0.01, 0.02, 0.0485, 0.1067, 0.6499, 0.1649];

pub fn clean(s: &str) -> String {
    ANSI.replace_all(s, "").into_owned()
}

fn parse(s: &str) -> Option<(String, f64)> {
    if !s.contains('%') || SKIP.is_match(s) {
        return None;
    }
    let (label, pct) = if let Some(m) = TQDM.captures(s) {
        let mut p = m[2].parse::<f64>().ok()?;
        if p > 100. {
            return None;
        }
        if let Some(c) = COUNT.captures(&s[m.get(0)?.end()..]) {
            let total = c[2].replace(',', "").parse::<f64>().ok()?;
            if total > 0. {
                p = (c[1].replace(',', "").parse::<f64>().ok()? * 100. / total).min(100.);
            }
        }
        (m.get(1)?.as_str(), p)
    } else {
        if !HINT.is_match(s) {
            return None;
        }
        let m = PERCENT.captures(s)?;
        (&s[..m.get(1)?.start()], m[1].parse().ok()?)
    };
    if !(0.0..=100.).contains(&pct) {
        return None;
    }
    let name = label
        .trim_matches([' ', ':', '-', '|', '[', ']', '(', ')'])
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let name = STAGES
        .iter()
        .find(|n| n.eq_ignore_ascii_case(&name))
        .copied()
        .unwrap_or(if name.is_empty() { "处理中" } else { &name });
    Some((name.chars().take(80).collect(), pct))
}

#[derive(Default, Clone)]
pub struct Progress {
    pub pct: f64,
    pub stage: Option<String>,
    pub stage_pct: f64,
    pub last: String,
}

#[derive(Default)]
pub struct Tracker {
    learned: [f64; 6],
    profile: Vec<(String, f64)>,
    pub state: Progress,
    started: Option<Instant>,
    timings: BTreeMap<String, f64>,
}

impl Tracker {
    pub fn new(db: &Connection) -> rusqlite::Result<Self> {
        let mut tracker = Self::default();
        let mut stmt = db.prepare(
            "SELECT stage_timings FROM jobs WHERE status='done' AND stage_timings!=''
             ORDER BY COALESCE(finished_at,started_at,0) DESC,id DESC LIMIT 20",
        )?;
        for row in stmt.query_map([], |r| r.get::<_, String>(0))? {
            let Ok(data) = serde_json::from_str::<serde_json::Value>(&row?) else {
                continue;
            };
            let values = STAGES.map(|s| data[s].as_f64().filter(|v| *v > 0.).unwrap_or_default());
            if values.iter().filter(|v| **v > 0.).count() >= 2 {
                for (sum, v) in tracker.learned.iter_mut().zip(values) {
                    *sum += v;
                }
            }
        }
        Ok(tracker)
    }

    fn choose(&mut self, stage: &str) {
        let Some(index) = STAGES.iter().position(|s| *s == stage) else {
            self.profile.push((stage.into(), 1.));
            return;
        };
        let start = if index < 2 { 0 } else { 2 };
        let observed: f64 = (start..6)
            .filter(|&i| self.learned[i] > 0.)
            .map(|i| WEIGHTS[i])
            .sum();
        let scale = if observed > 0. {
            self.learned[start..].iter().sum::<f64>() / observed
        } else {
            1.
        };
        let weights: [f64; 6] = std::array::from_fn(|i| {
            if self.learned[i] > 0. {
                self.learned[i]
            } else {
                WEIGHTS[i] * scale
            }
        });
        let total = weights[start..].iter().sum::<f64>();
        self.profile = (start..6)
            .map(|i| (STAGES[i].into(), weights[i] / total))
            .collect();
    }

    pub fn finish(&mut self) {
        if let (Some(name), Some(t)) = (&self.state.stage, self.started.take()) {
            *self.timings.entry(name.clone()).or_default() += t.elapsed().as_secs_f64();
        }
    }

    pub fn timings(&self) -> Option<String> {
        (!self.timings.is_empty()).then(|| serde_json::json!(self.timings).to_string())
    }

    fn observe(&mut self, line: &str) {
        if line.is_empty() {
            return;
        }
        let start = line.char_indices().rev().nth(199).map_or(0, |p| p.0);
        self.state.last = line[start..].into();
        let Some((stage, pct)) = parse(line) else {
            return;
        };
        if self.profile.is_empty() {
            self.choose(&stage)
        }
        let idx = self
            .profile
            .iter()
            .position(|(s, _)| s == &stage)
            .unwrap_or_else(|| {
                for (_, w) in &mut self.profile {
                    *w *= 0.95;
                }
                self.profile.push((stage.clone(), 0.05));
                self.profile.len() - 1
            });
        if self.state.stage.as_ref() != Some(&stage) {
            self.finish();
            self.started = Some(Instant::now());
            self.state.stage = Some(stage);
            self.state.stage_pct = pct;
        } else {
            self.state.stage_pct = self.state.stage_pct.max(pct);
        }
        let before: f64 = self.profile[..idx].iter().map(|p| p.1).sum();
        self.state.pct = self
            .state
            .pct
            .max((100. * before + self.state.stage_pct * self.profile[idx].1).min(100.));
    }
}

/// 原始字节直接写日志。只缓存一行，兼容 tqdm 的裸 CR 和跨块 UTF-8。
pub fn pump(mut pipe: impl Read, mut log: impl Write, tracker: &Mutex<Tracker>) -> io::Result<()> {
    let mut chunk = [0; 16384];
    let mut line = Vec::new();
    let feed = |bytes: &[u8]| {
        if !bytes.is_empty() {
            let text = clean(&String::from_utf8_lossy(bytes));
            tracker.lock().unwrap().observe(text.trim());
        }
    };
    loop {
        let n = pipe.read(&mut chunk)?;
        if n == 0 {
            feed(&line);
            return log.flush();
        }
        log.write_all(&chunk[..n])?;
        for &b in &chunk[..n] {
            if b == b'\r' || b == b'\n' || line.len() >= 65536 {
                feed(&line);
                line.clear();
            }
            if b != b'\r' && b != b'\n' {
                line.push(b);
            }
        }
    }
}

pub fn tail(id: i64, count: usize) -> io::Result<String> {
    let mut file = File::open(format!("logs/{id}.log"))?;
    let mut pos = file.seek(SeekFrom::End(0))?;
    let mut chunks = Vec::new();
    let mut breaks = 0;
    let mut next_lf = false;
    while count > 0 && pos > 0 && breaks <= count {
        let n = pos.min(32768);
        pos -= n;
        file.seek(SeekFrom::Start(pos))?;
        let mut buf = vec![0; n as usize];
        file.read_exact(&mut buf)?;
        for &b in buf.iter().rev() {
            if b == b'\n' || (b == b'\r' && !next_lf) {
                breaks += 1;
            }
            next_lf = b == b'\n';
        }
        chunks.push(buf);
    }
    chunks.reverse();
    let content = String::from_utf8_lossy(&chunks.concat())
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let mut lines = content
        .lines()
        .rev()
        .take(count)
        .map(|l| clean(l).trim_end().to_owned())
        .collect::<Vec<_>>();
    lines.reverse();
    Ok(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use rusqlite::Connection;

    use super::{parse, pump, Tracker};

    #[test]
    fn test_progress_learn_from_history() -> rusqlite::Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("schema.sql"))?;
        for (id, history) in [
            "invalid",
            r#"{"LTX 1/4 scan":2000}"#,
            r#"{"LTX 1/4 scan":1,"LTX 2/4 encode":1,"LTX 3/4 denoise":7,"LTX 4/4 compose":1}"#,
        ]
        .iter()
        .enumerate()
        {
            db.execute(
                "INSERT INTO jobs(src_path,src_key,status,stage_timings) VALUES(?1,?1,'done',?2)",
                rusqlite::params![id, history],
            )?;
        }
        let mut t = Tracker::new(&db)?;
        t.observe("LTX 3/4 denoise: 50%|");
        assert!((t.state.pct - 55.).abs() < 0.001);
        Ok(())
    }

    #[test]
    fn test_progress_frames() {
        let mut tracker = Tracker::default();
        for s in [
            "speed test: 100%|",
            "checked 100%",
            "fatal: restoring failed 100%",
            "unrelated 30%",
        ] {
            assert!(parse(s).is_none());
        }
        assert_eq!(parse("Restoring video 37%").unwrap().1, 37.);
        for (line, expected) in [
            ("LTX 1/4 scan: 50%|", 2.5),
            ("LTX 2/4 encode: 100%|", 16.),
            ("LTX 3/4 denoise: 0%|#| 50/100", 49.5),
            ("LTX 3/4 denoise: 40%|", 49.5),
        ] {
            tracker.observe(line);
            assert!((tracker.state.pct - expected).abs() < 1e-6);
        }
        let raw =
            b"Mosaic scan: 100%|\rProcessing video: 100%|\n\x1b[ALTX 3/4 denoise: 0%| | 1/100";
        let state = Mutex::new(Tracker::default());
        let mut log = vec![];
        pump(&raw[..], &mut log, &state).unwrap();
        assert_eq!(log, raw);
        assert!((state.lock().unwrap().state.pct - 19.1699).abs() < 1e-6);
    }
}

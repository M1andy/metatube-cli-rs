use std::io::{self, IsTerminal};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use anyhow::Result;
use chrono::{DateTime, Local};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::style::{Color, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::{DefaultTerminal, Frame};
use rusqlite::{params, Connection};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::db::{self, Job, Summary};
use crate::platform::INTERRUPTS;
use crate::progress::{clean, Progress};

const SEP: &str = " │ ";

fn divider(width: usize) -> Line<'static> {
    Line::raw("─".repeat(width)).dark_gray()
}

fn size(bytes: u64) -> String {
    let mut v = bytes as f64;
    for unit in ["B", "KB", "MB", "GB", "TB"] {
        if v < 1000. || unit == "TB" {
            return format!("{v:.1} {unit}");
        }
        v /= 1000.;
    }
    unreachable!()
}

fn duration(seconds: f64) -> String {
    let s = seconds as u64;
    if s >= 86400 {
        format!("{} 天 {} 小时", s / 86400, s % 86400 / 3600)
    } else {
        format!("{:02}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60)
    }
}

fn clip(s: &str, w: usize) -> String {
    if s.width() <= w {
        return s.to_owned();
    }
    if w == 0 {
        return String::new();
    }
    let mut left = (w - 1) / 3;
    let mut right = w - 1 - left;
    let head = s
        .chars()
        .take_while(|c| {
            let n = c.width().unwrap_or(0);
            if n > left {
                return false;
            }
            left -= n;
            true
        })
        .collect::<String>();
    let tail = s
        .chars()
        .rev()
        .take_while(|c| {
            let n = c.width().unwrap_or(0);
            if n > right {
                return false;
            }
            right -= n;
            true
        })
        .collect::<Vec<_>>();
    format!("{head}…{}", tail.into_iter().rev().collect::<String>())
}

pub fn list(db: &Connection, status: Option<String>, limit: i64) -> Result<()> {
    let width = if io::stdout().is_terminal() {
        crossterm::terminal::size()?.0.min(140) as usize
    } else {
        106
    };
    let mut stmt = db.prepare(
        "SELECT id,status,progress,attempts,COALESCE(src_size,0),src_path FROM jobs
         WHERE (?1 IS NULL OR status=?1) ORDER BY id LIMIT ?2",
    )?;
    let mut rows = stmt.query(params![status, limit])?;
    let mut count = 0;
    while let Some(r) = rows.next()? {
        let state: String = r.get(1)?;
        let pct = match state.as_str() {
            "done" => "100%".to_string(),
            "pending" | "running" => format!("{:.0}%", r.get::<_, f64>(2)?),
            _ => "-".into(),
        };
        let mut prefix = format!("{:<5}{SEP}{:7}{SEP}", r.get::<_, i64>(0)?, state);
        if width >= 36 {
            prefix += &format!("{pct:>5}{SEP}");
        }
        if width >= 56 {
            prefix += &format!("{:4}{SEP}{:>10}{SEP}", r.get::<_, u32>(3)?, size(r.get(4)?));
        }
        if count == 0 {
            let (header, rule) = list_heading(width);
            println!("{header}\n{rule}");
        }
        println!(
            "{}{}",
            prefix,
            clip(
                &clean(&r.get::<_, String>(5)?),
                width.saturating_sub(prefix.width())
            )
        );
        count += 1;
    }
    println!("共 {count} 条");
    Ok(())
}

fn list_heading(width: usize) -> (String, String) {
    let mut header = format!("ID   {SEP}状态   {SEP}");
    if width >= 36 {
        header += &format!(" 进度{SEP}");
    }
    if width >= 56 {
        header += &format!("次数{SEP}      大小{SEP}");
    }
    let mut rule = header
        .split('│')
        .map(|column| "─".repeat(column.width()))
        .collect::<Vec<_>>()
        .join("┼");
    rule.push_str(&"─".repeat(width.saturating_sub(rule.width())));
    header.push_str("路径");
    (header, rule)
}

pub struct Current<'a> {
    pub job: &'a Job,
    pub output: &'a str,
    pub command: &'a str,
    pub start: f64,
    pub progress: &'a Progress,
    pub stopping: &'a str,
}

#[derive(Default)]
struct View {
    details: bool,
    scroll: u16,
    max_scroll: u16,
    page: u16,
    mono: bool,
}

impl View {
    fn bar(&self, title: &str, pct: f64, color: Color, w: usize) -> Line<'static> {
        let width = w.saturating_sub(15);
        let used = (pct.clamp(0., 100.) * width as f64 / 100.).round() as usize;
        Line::from(vec![
            Span::raw(format!("{title}  ")).bold(),
            Span::styled("━".repeat(used), color),
            Span::styled("─".repeat(width - used), Color::DarkGray),
            Span::raw(format!(" {pct:5.1}%")).bold(),
        ])
    }

    fn field(&self, lines: &mut Vec<Line<'static>>, name: &str, value: &str, width: usize) {
        let value = clean(value);
        let mut line = format!("{name}{SEP}");
        if !self.details {
            line += &clip(&value, width.saturating_sub(line.width()));
        } else {
            let mut used = line.width();
            for c in value.chars() {
                let n = c.width().unwrap_or(0);
                if used + n > width {
                    lines.push(Line::raw(line));
                    line = String::new();
                    used = 0;
                }
                line.push(c);
                used += n;
            }
        }
        lines.push(Line::raw(line));
    }

    fn draw(&mut self, frame: &mut Frame, s: &Summary, cur: &Current) {
        let area = frame.area();
        let w = area.width.saturating_sub(1) as usize;
        if w < 22 || area.height < 4 {
            frame.render_widget(
                Paragraph::new(format!(
                    "#{} {:.1}%\nCtrl+C 停止",
                    cur.job.id, cur.progress.pct
                )),
                area,
            );
            return;
        }
        let p = cur.progress;
        let elapsed = (db::now() - cur.start).max(0.);
        let left = if p.pct > 1. {
            Some(elapsed * (100. - p.pct) / p.pct)
        } else {
            s.seconds_per_byte
                .map(|v| v * cur.job.size as f64 * (1. - p.pct / 100.))
        };
        let eta = s
            .seconds_per_byte
            .zip(left)
            .map(|(rate, l)| l + s.bytes * rate);
        let complete = s.done + s.failed + s.skipped;
        let total = complete + s.pending + s.running;
        let mut lines = vec![];
        if !self.details {
            lines.push(
                Line::raw(format!(" JAVQ   •   还原队列     {complete} / {total}"))
                    .green()
                    .bold(),
            );
            lines.push(self.bar(
                "整队",
                100. * complete as f64 / total.max(1) as f64,
                Color::Green,
                w,
            ));
            let counts = [
                format!("待处理 {}", s.pending).white(),
                format!("运行 {}", s.running).cyan(),
                format!("完成 {}", s.done).green(),
                format!("失败 {}", s.failed).red(),
                format!("跳过 {}", s.skipped).dark_gray(),
            ];
            let mut row = Line::default();
            for item in counts {
                if row.width() > 0 && row.width() + SEP.width() + item.width() > w {
                    lines.push(std::mem::take(&mut row));
                }
                if row.width() > 0 {
                    row.push_span(SEP.dark_gray());
                }
                row.push_span(item);
            }
            lines.push(row);
            let estimate = eta.and_then(|v| {
                Local::now()
                    .checked_add_signed(chrono::Duration::try_seconds(v as i64)?)
                    .map(|end| {
                        format!(
                            "剩余 {}{SEP}预计完成 {}",
                            duration(v),
                            end.format("%m-%d %H:%M")
                        )
                    })
            });
            lines.push(
                Line::raw(estimate.unwrap_or_else(|| "整队剩余时间待估算".into())).dark_gray(),
            );
            lines.push(divider(w));
        }
        let time = DateTime::from_timestamp(cur.start as i64, 0)
            .map(|t| t.with_timezone(&Local).format("%m-%d %H:%M:%S").to_string())
            .unwrap_or_default();
        lines.push(
            Line::raw(format!(
                " 当前文件 #{}{SEP}{}{SEP}第 {} 次{SEP}开始 {}",
                cur.job.id,
                size(cur.job.size),
                cur.job.attempts + 1,
                time
            ))
            .cyan()
            .bold(),
        );
        lines.push(self.bar("文件", p.pct, Color::Cyan, w));
        let eta = left.map(duration).unwrap_or_else(|| "估算中".into());
        if w < 34 {
            lines.push(Line::raw(format!("剩余 {eta}")));
            lines.push(Line::raw(format!("已用 {}", duration(elapsed))));
        } else {
            lines.push(Line::raw(format!(
                "已用 {}{SEP}剩余 {eta}",
                duration(elapsed)
            )));
        }
        lines.push(
            Line::raw(
                p.stage
                    .as_ref()
                    .map(|name| {
                        format!(
                            "阶段{SEP}{}{SEP}{:.1}%",
                            clip(&clean(name), w - 16),
                            p.stage_pct
                        )
                    })
                    .unwrap_or_else(|| "等待阶段进度".into()),
            )
            .cyan(),
        );
        self.field(&mut lines, "输入", &cur.job.src.display().to_string(), w);
        self.field(&mut lines, "输出", cur.output, w);
        self.field(&mut lines, "最新", &p.last, w);
        self.field(&mut lines, "命令", cur.command, w);
        if !self.details {
            lines.push(divider(w));
            lines.push(Line::raw(" 接下来").bold());
            for (id, path) in &s.upcoming {
                self.field(&mut lines, &format!(" #{id}"), path, w);
            }
            if s.upcoming.is_empty() {
                lines.push(Line::raw("  无待处理任务").dark_gray());
            }
            if let Some((id, path)) = &s.failure {
                lines.push(divider(w));
                let label = format!(" 失败  javq log --id {id}{SEP}");
                let file = clip(&clean(path), w.saturating_sub(label.width()));
                lines.push(Line::raw(label + &file).red());
            }
        }
        let footer_rule = area.height >= 12;
        self.page = area.height - 1 - u16::from(footer_rule);
        self.max_scroll = (lines.len().min(u16::MAX as usize) as u16).saturating_sub(self.page);
        self.scroll = self.scroll.min(self.max_scroll);
        let mut body = area;
        body.height = self.page;
        frame.render_widget(Paragraph::new(lines).scroll((self.scroll, 0)), body);
        let mut footer = area;
        footer.y += self.page;
        footer.height = 1;
        if footer_rule {
            frame.render_widget(divider(w), footer);
            footer.y += 1;
        }
        let hint = match cur.stopping {
            "now" => " 正在停止，等待断点保存   Ctrl+C 强制退出",
            "graceful" => " 当前任务完成后退出   Ctrl+C 立即停止",
            _ if w < 47 => " D 详情  Q 停  Ctrl+C 中断",
            _ if self.details => " D 返回 │ ↑↓ 滚动 │ Home/End │ Q 做完后停 │ Ctrl+C 中断",
            _ => " D 详情 │ Q 做完后停 │ Ctrl+C 中断 │ ↑↓ 滚动 │ R 刷新",
        };
        frame.render_widget(Line::raw(hint).yellow().bold(), footer);
        if self.mono {
            for cell in &mut frame.buffer_mut().content {
                cell.set_fg(Color::Reset);
            }
        }
    }
}

#[derive(Default)]
pub struct Dashboard {
    terminal: Option<DefaultTerminal>,
    view: View,
    last: Option<Instant>,
    snapshot: Option<Summary>,
    version: i64,
}

impl Dashboard {
    pub fn start() -> Self {
        let mut app = Self::default();
        if io::stdin().is_terminal() && io::stdout().is_terminal() {
            match ratatui::try_init() {
                Ok(t) => app.terminal = Some(t),
                Err(_) => {
                    let _ = ratatui::try_restore();
                }
            }
        }
        app.view.mono = std::env::var_os("NO_COLOR").is_some();
        app
    }

    pub fn reset(&mut self) {
        self.view.details = false;
        self.view.scroll = 0;
        self.last = None;
        self.snapshot = None;
    }

    pub fn notice(&self, message: &str) {
        if self.terminal.is_none() {
            println!("{}", clean(message));
        }
    }

    pub fn tick(&mut self, db: &Connection, cur: &Current) -> Result<bool> {
        let Some(t) = &mut self.terminal else {
            if self.last.is_none_or(|time| time.elapsed().as_secs() >= 5) {
                println!(
                    "#{} {:.1}%  {}  {}",
                    cur.job.id,
                    cur.progress.pct,
                    cur.progress.stage.as_deref().unwrap_or("启动中"),
                    clean(&cur.progress.last)
                );
                self.last = Some(Instant::now());
            }
            return Ok(false);
        };
        let mut stop = false;
        while event::poll(Duration::ZERO)? {
            self.last = None;
            let Event::Key(key) = event::read()? else {
                continue;
            };
            if key.kind != KeyEventKind::Press {
                continue;
            }
            let v = &mut self.view;
            match key.code {
                KeyCode::Char('c' | 'C') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    INTERRUPTS.fetch_add(1, Ordering::SeqCst);
                }
                KeyCode::Char('q' | 'Q') => stop = true,
                KeyCode::Char('r' | 'R') => self.snapshot = None,
                KeyCode::Char('d' | 'D') => {
                    v.details = !v.details;
                    v.scroll = 0;
                }
                KeyCode::Up => v.scroll = v.scroll.saturating_sub(1),
                KeyCode::Down => v.scroll = v.scroll.saturating_add(1),
                KeyCode::PageUp => v.scroll = v.scroll.saturating_sub(v.page),
                KeyCode::PageDown => v.scroll = v.scroll.saturating_add(v.page),
                KeyCode::Home => v.scroll = 0,
                KeyCode::End => v.scroll = v.max_scroll,
                _ => {}
            }
        }
        if self
            .last
            .is_none_or(|time| time.elapsed() >= Duration::from_millis(250))
        {
            let version = db.query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0))?;
            if version != self.version || self.snapshot.is_none() {
                self.snapshot = Some(db::summary(db)?);
                self.version = version;
            }
            t.draw(|f| self.view.draw(f, self.snapshot.as_ref().unwrap(), cur))?;
            self.last = Some(Instant::now());
        }
        Ok(stop)
    }
}

impl Drop for Dashboard {
    fn drop(&mut self) {
        if self.terminal.is_some() {
            let _ = ratatui::try_restore();
        }
    }
}

#[cfg(test)]
mod tests {
    use ratatui::{backend::TestBackend, Terminal};
    use unicode_width::UnicodeWidthStr;

    use super::{clip, list_heading, Current, View};
    use crate::db::{self, Job, Summary};
    use crate::progress::Progress;

    #[test]
    fn test_ui_list_column_separators() {
        for (width, expected) in [(26, 2), (36, 3), (56, 5), (106, 5)] {
            let (heading, rule) = list_heading(width);
            assert_eq!(rule.width(), width);
            assert_eq!(heading.matches('│').count(), expected);
            for (i, _) in heading.match_indices('│') {
                assert_eq!(rule.chars().nth(heading[..i].width()), Some('┼'));
            }
        }
    }

    #[test]
    fn test_ui_width_detail_and_scroll() {
        let path = "目录".repeat(40) + "/片名.mp4";
        let short = clip(&path, 18);
        assert!(short.width() <= 18 && short.ends_with(".mp4"));
        let job = Job {
            id: 42,
            src: path.into(),
            size: 2000,
            out: None,
            attempts: 1,
        };
        let progress = Progress {
            pct: 49.5,
            stage: Some("LTX 3/4 denoise".into()),
            stage_pct: 50.,
            last: "\x1b[A最新输出".into(),
        };
        let summary = Summary {
            running: 1,
            done: 3,
            failed: 1,
            failure: Some((12, "失败文件.mp4".into())),
            ..Summary::default()
        };
        let command = "--input 测试 ".repeat(80) + "--end";
        let current = Current {
            job: &job,
            output: "文件.mp4",
            command: &command,
            start: db::now(),
            progress: &progress,
            stopping: "",
        };
        for (width, height) in [(1, 1), (26, 8), (80, 24)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            let mut view = View::default();
            let mut draw = |v: &mut View| {
                let frame = terminal.draw(|f| v.draw(f, &summary, &current)).unwrap();
                // 宽字符的第二个单元格以及自动换行的右侧留白都会以空格填充。
                frame
                    .buffer
                    .content
                    .iter()
                    .map(|c| c.symbol())
                    .filter(|s| *s != " ")
                    .collect::<String>()
            };
            let overview = draw(&mut view);
            if width == 80 {
                assert!(overview.contains("49.5%") && overview.contains("50.0%"));
                assert!(overview.contains("待处理0│运行1│完成3│失败1│跳过0"));
                assert!(overview.contains("输入│") && overview.contains("输出│"));
                assert!(overview.contains("javqlog--id12│失败文件.mp4"));
                assert_eq!(overview.matches(&"─".repeat(79)).count(), 4);
                assert!(overview.contains("最新输出") && !overview.contains('\x1b'));
            }
            view.details = true;
            view.scroll = u16::MAX;
            let detail = draw(&mut view);
            if width >= 26 {
                assert!(detail.contains("--end"));
                assert_eq!(view.scroll, view.max_scroll);
            }
        }
    }
}

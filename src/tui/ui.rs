//! 与 javq 一致的终端配色、焦点和页面布局。
use ratatui::layout::{Margin, Rect};
use ratatui::style::{Color, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph};
use ratatui::Frame;
use tracing::Level;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::app::{App, LogLine, Status, TaskState};
use super::event::Stage;
use super::input::{Panel, Screen, PANELS};

mod records;

const BG: Color = Color::Rgb(0x28, 0x28, 0x28);
const RAIL: Color = Color::Rgb(0x3c, 0x38, 0x36);
const EDGE: Color = Color::Rgb(0x50, 0x49, 0x45);
const LABEL: Color = Color::Rgb(0xbd, 0xae, 0x93);
const FG: Color = Color::Rgb(0xeb, 0xdb, 0xb2);
const GREEN: Color = Color::Rgb(0xb8, 0xbb, 0x26);
const CYAN: Color = Color::Rgb(0x8e, 0xc0, 0x7c);
const YELLOW: Color = Color::Rgb(0xfa, 0xbd, 0x2f);
const ORANGE: Color = Color::Rgb(0xfe, 0x80, 0x19);
const RED: Color = Color::Rgb(0xfb, 0x49, 0x34);

fn color(status: Status) -> Color {
    match status {
        Status::Pending => FG,
        Status::Running => CYAN,
        Status::Done => GREEN,
        Status::Failed => RED,
        Status::Skipped => ORANGE,
    }
}

fn split(area: Rect, height: u16) -> (Rect, Rect) {
    let height = area.height.min(height);
    (
        Rect { height, ..area },
        Rect {
            y: area.y + height,
            height: area.height - height,
            ..area
        },
    )
}

fn border(focus: bool) -> Block<'static> {
    Block::bordered()
        .border_style(if focus { YELLOW } else { EDGE })
        .border_type(if focus {
            BorderType::Thick
        } else {
            BorderType::Plain
        })
}

fn panel(f: &mut Frame, area: Rect, title: &str, focus: bool, tint: Color) -> Rect {
    let mut line = Line::from(" ");
    if focus {
        line.push_span("▶ ".fg(YELLOW));
    }
    let tint = if focus && tint == LABEL { YELLOW } else { tint };
    line.push_span(format!("{title} ").fg(tint));
    let block = border(focus).title(line.bold());
    let inner = block.inner(area).inner(Margin::new(1, 0));
    f.render_widget(block, area);
    inner
}

pub fn render(app: &mut App, f: &mut Frame) {
    let area = f.area();
    if area.is_empty() {
        return;
    }
    f.buffer_mut()
        .set_style(area, Style::default().fg(FG).bg(BG));
    let (head, rest) = split(area, 1);
    let (body, foot) = split(rest, rest.height.saturating_sub(1));
    header(f, head, app);
    if body.height < 3 || body.width < 12 {
        f.render_widget("终端尺寸过小".fg(YELLOW), body);
    } else if app.show_help {
        help(f, body, app);
    } else {
        match app.nav.screen {
            Screen::Overview => overview(f, body, app),
            Screen::Logs => logs(f, body, app, true),
            Screen::List | Screen::Item | Screen::Summary => records::draw(f, body, app),
        }
    }
    footer(f, foot, app);
    if app.mono {
        for cell in &mut f.buffer_mut().content {
            cell.set_fg(Color::Reset).set_bg(Color::Reset);
        }
    }
}

fn phase(app: &App) -> (String, Color) {
    if app.fatal.is_some() {
        ("发生错误".into(), RED)
    } else if app.scanning {
        (
            format!(
                "{} 正在扫描目录 · 已遍历 {} 个目录",
                app.spinner_frame(),
                app.scan_dirs
            ),
            CYAN,
        )
    } else if let Some(r) = &app.last_round {
        if r.interrupted {
            (
                format!(
                    "已中断 · 未完成 {}/{}",
                    app.total.saturating_sub(app.done),
                    app.total
                ),
                ORANGE,
            )
        } else if app.total == 0 {
            ("处理完成 · 没有符合条件的视频".into(), GREEN)
        } else {
            ("处理完成".into(), if r.failed > 0 { ORANGE } else { GREEN })
        }
    } else if app.round_active || app.watch_processing() {
        (
            format!(
                "{} 正在处理 {} 个文件",
                app.spinner_frame(),
                app.running().len()
            ),
            CYAN,
        )
    } else if app.watch_dir.is_some() {
        ("等待新视频文件".into(), CYAN)
    } else {
        ("准备中".into(), LABEL)
    }
}

fn header(f: &mut Frame, area: Rect, app: &App) {
    let w = area.width as usize;
    let mut line = Line::default();
    if w >= 38 {
        line.push_span(" metatube  ".fg(GREEN).bold());
    }
    if app.dry_run {
        line.push_span("预览模式  ".fg(ORANGE).bold());
    }
    let (text, tint) = phase(app);
    line.push_span(
        truncate(&text, w.saturating_sub(line.width()))
            .fg(tint)
            .bold(),
    );
    for label in [
        format!("  {}", app.mode.label()),
        format!("  并发: {}", app.concurrency),
    ] {
        if line.width() + label.width() <= w {
            line.push_span(label.fg(FG));
        }
    }
    let end = format!("{}  v{}  ", app.server_url, env!("CARGO_PKG_VERSION"));
    if w >= 70 && w > line.width() + end.width() {
        line.push_span(" ".repeat(w - line.width() - end.width()));
        line.push_span(end.fg(LABEL));
    }
    f.render_widget(line, area);
}

fn queue(f: &mut Frame, area: Rect, app: &App) {
    let title = if app.total == 0 {
        format!("整理进度 · 累计 {} 个文件", app.done)
    } else {
        format!("已完成队列 · 本轮 {} / {}", app.done, app.total)
    };
    let inner = panel(f, area, &title, app.nav.focus == Panel::Queue, LABEL);
    let width = inner.width as usize;
    if let Some(message) = &app.fatal {
        f.render_widget(truncate(message, width).fg(RED), inner);
    } else if let Some(path) = &app.watch_dir {
        f.render_widget(
            truncate(&format!("监视目录  {}", path.display()), width).fg(CYAN),
            inner,
        );
    } else if app.total > 0 {
        let value = (app.done as f64 / app.total as f64).min(1.);
        let w = width.saturating_sub(8);
        let used = (value * w as f64).round() as usize;
        f.render_widget(
            Line::from(vec![
                "█".repeat(used).fg(GREEN),
                "░".repeat(w - used).fg(RAIL),
                format!("  {:5.1}%", value * 100.).fg(GREEN).bold(),
            ]),
            inner,
        );
    } else {
        f.render_widget("░".repeat(width).fg(RAIL), inner);
    }
}

fn states(f: &mut Frame, area: Rect, app: &App) {
    let counts = [
        app.list(Status::Pending).len(),
        app.running().len(),
        app.stats.success as usize,
        app.stats.failed as usize,
        app.stats.skipped as usize,
    ];
    let labels = Status::ALL.map(|s| format!("{} {}", s.label(), counts[s as usize]));
    let wide = labels
        .iter()
        .all(|s| s.width() + 3 <= area.width as usize / 5);
    for (i, s) in Status::ALL.into_iter().enumerate() {
        if !wide && i != app.nav.col {
            continue;
        }
        let mut rect = area;
        if wide {
            let x = i * area.width as usize / 5;
            rect.x += x as u16;
            rect.width = ((i + 1) * area.width as usize / 5 - x) as u16;
        }
        let focus = app.nav.focus == Panel::States && i == app.nav.col;
        let block = border(focus);
        let inner = block.inner(rect);
        f.render_widget(block, rect);
        let mut label = Line::default();
        if focus {
            label.push_span("▶".fg(YELLOW));
        }
        if !wide {
            label.push_span(format!("[{}] ", i + 1).fg(LABEL));
        }
        label.push_span(labels[i].as_str().fg(color(s)).bold());
        f.render_widget(label.centered(), inner);
    }
}

// 保留焦点所在面板。高度不足时，纵向导航会滚入其余栏目。
fn overview(f: &mut Frame, mut body: Rect, app: &mut App) {
    let focus = app.nav.focus;
    if body.height >= 10 || focus == Panel::Queue {
        let (area, rest) = split(body, 3);
        queue(f, area, app);
        body = rest;
    }
    if body.height >= 7 || focus == Panel::States {
        let (area, rest) = split(body, 3);
        states(f, area, app);
        body = rest;
    }
    if body.height < 3 {
        return;
    }
    let panels = &PANELS[2..];
    let stride = if body.width < 64 { 2 } else { 1 };
    let slots = app.running().len().clamp(1, 8) as u16;
    // 为实时日志保留至少一行，优先展示实际运行的并发任务。
    let running_height = if app.finished() && focus != Panel::Running {
        0
    } else {
        (3 + stride * slots).min(body.height.saturating_sub(3).max(3 + stride))
    };
    let mut heights = [running_height, 3, 3, 3, 3, 3];
    let active = panels.iter().position(|p| *p == focus).unwrap_or(0);
    let mut start = active;
    let mut end = active;
    let mut left = body.height.saturating_sub(heights[active]);
    while start > 0 && left >= heights[start - 1] {
        start -= 1;
        left -= heights[start];
    }
    while end + 1 < panels.len() && left >= heights[end + 1] {
        end += 1;
        left -= heights[end];
    }
    for i in start..=end {
        if let Panel::Recent(s) = panels[i] {
            let extra = left.min(app.list(s).len().saturating_sub(1).min(3) as u16);
            heights[i] += extra;
            left -= extra;
        }
    }
    heights[1usize.clamp(start, end)] += left;
    for i in start..=end {
        if heights[i] == 0 {
            continue;
        }
        let (area, rest) = split(body, heights[i]);
        body = rest;
        match panels[i] {
            Panel::Running => running(f, area, app),
            Panel::Logs => logs(f, area, app, false),
            Panel::Recent(status) => {
                let title = if status == Status::Failed {
                    "最近失败"
                } else {
                    status.label()
                };
                let inner = panel(f, area, title, focus == panels[i], color(status));
                records::preview(f, inner, app, status);
            }
            _ => unreachable!(),
        }
    }
}

fn running(f: &mut Frame, area: Rect, app: &App) {
    let rect = panel(f, area, "当前任务", app.nav.focus == Panel::Running, LABEL);
    let width = rect.width as usize;
    let mut lines = vec![];
    if app.running().is_empty() {
        let hint = if app.scanning {
            "正在查找视频文件"
        } else if app.last_round.is_some() {
            "本轮任务已结束"
        } else {
            "暂无活动任务"
        };
        lines.push(Line::from(hint).fg(LABEL));
    }
    let compact = width < 60;
    let stride = if compact && rect.height >= 2 { 2 } else { 1 };
    let visible = (rect.height as usize).saturating_sub(1).max(stride) / stride;
    for task in app.running().iter().take(visible) {
        let stage = task.stage.map(Stage::label).unwrap_or("识别番号");
        let attrs = task.attributes.as_deref().unwrap_or_default();
        let mut line = Line::from(vec![format!("{} ", app.spinner_frame()).fg(CYAN)]);
        let reserve = if stride == 2 {
            0
        } else {
            stage.width() + attrs.width() + 2
        };
        line.push_span(truncate(&task.filename(), width.saturating_sub(2 + reserve)).fg(FG));
        if stride == 2 {
            lines.push(line);
            line = Line::from("  ");
        }
        line.push_span(
            " ".repeat(width.saturating_sub(line.width() + attrs.width() + stage.width() + 1)),
        );
        line.push_span(attrs.fg(LABEL));
        line.push_span(format!(" {stage}").fg(CYAN));
        lines.push(line);
    }
    let mut time = Line::default();
    if app.running().len() > visible {
        time.push_span(format!("还有 {} 个任务  ", app.running().len() - visible).fg(ORANGE));
    }
    if let Some(at) = app.next_schedule {
        let seconds = (at - chrono::Local::now()).num_seconds().max(0) as u64;
        time.push_span(format!("下次调度 {}  ", format_duration(seconds)).fg(YELLOW));
    }
    time.push_span("已用耗时  ".fg(LABEL));
    time.push_span(format_duration(app.elapsed_secs()).fg(FG).bold());
    if let Some(eta) = app.eta_secs() {
        time.push_span("    预计剩余时间  ".fg(LABEL));
        time.push_span(format_duration(eta).fg(FG).bold());
    }
    lines.push(time);
    f.render_widget(Paragraph::new(lines), rect);
}

fn logs(f: &mut Frame, area: Rect, app: &mut App, full: bool) {
    let title = if app.log_scroll_offset > 0 {
        format!("日志 · 已上滚 {} 行", app.log_scroll_offset)
    } else {
        "实时日志".into()
    };
    let rect = panel(f, area, &title, full || app.nav.focus == Panel::Logs, LABEL);
    let width = rect.width as usize;
    let vis = rect.height as usize;
    let mut window = Vec::with_capacity(vis);
    if full {
        app.nav.page = vis;
        app.nav.stride = width.saturating_sub(4).max(1);
        app.log_scroll_offset = app
            .log_scroll_offset
            .min(app.logs.len().saturating_sub(vis));
    }
    let end = app.logs.len().saturating_sub(app.log_scroll_offset);
    if full {
        let start = end.saturating_sub(vis);
        let longest = app
            .logs
            .range(start..end)
            .map(|l| 16 + l.message.width())
            .max()
            .unwrap_or(0);
        app.nav.max_horizontal = longest.saturating_sub(width);
        app.nav.horizontal = app.nav.horizontal.min(app.nav.max_horizontal);
        for log in app.logs.range(start..end) {
            let (tint, level) = level_style(log.level);
            let line = Line::from(vec![
                format!("{} ", log.time).fg(LABEL),
                format!("[{level}] ").fg(tint),
                log.message.as_str().fg(FG),
            ]);
            if app.nav.horizontal == 0 {
                window.push(line);
            } else {
                let text = line.to_string();
                let (_, tail) = split_at_width(&text, app.nav.horizontal);
                window.push(Line::from(tail.to_string()));
            }
        }
    } else {
        for log in app.logs.range(..end).rev() {
            window.extend(
                build_log_lines(log, width)
                    .into_iter()
                    .rev()
                    .take(vis - window.len()),
            );
            if window.len() == vis {
                break;
            }
        }
        window.reverse();
    }
    if window.is_empty() {
        window.push(Line::from("等待日志").fg(LABEL));
    }
    f.render_widget(Paragraph::new(window), rect);
}

fn footer(f: &mut Frame, area: Rect, app: &App) {
    f.render_widget(Block::default().bg(RAIL), area);
    let w = area.width as usize;
    let nav = &app.nav;
    if nav.editing {
        let prefix = if nav.backwards { "\\" } else { "/" };
        let mut s = nav.search.as_str();
        while s.width() + 2 > w && !s.is_empty() {
            s = &s[s.chars().next().unwrap().len_utf8()..];
        }
        let mut line = Line::from(vec![prefix.fg(YELLOW), s.fg(FG), "▏".fg(YELLOW)]);
        if line.width() + 34 <= w {
            line.push_span("   Enter 确定  Esc 取消  Ctrl+U 清空".fg(LABEL));
        }
        f.render_widget(line, area);
        return;
    }
    let mut left = Vec::new();
    let mut right = Vec::new();
    if app.show_help {
        left.extend([("Esc", "返回"), ("j/k", "滚动")]);
    } else {
        right.push(("?", "帮助"));
        if app.finished() {
            right.push(("q", "退出"));
        } else if nav.screen == Screen::Overview {
            right.push(("Ctrl+C", "中断"));
        }
        match nav.screen {
            Screen::Overview => {
                let label = match nav.focus {
                    Panel::Queue => "队列详情",
                    Panel::Logs => "查看日志",
                    _ => "查看列表",
                };
                left.push(("Enter", label));
                if nav.focus == Panel::Queue {
                    left.push(("r", "刷新"));
                }
            }
            Screen::List | Screen::Item => {
                left.push(("Esc", "返回"));
                if nav.screen == Screen::List {
                    left.extend([("Enter", "详情"), ("/\\", "正反搜索")]);
                    if !nav.search.is_empty() {
                        left.push(("n/N", "重复搜索"));
                    }
                }
                if app.selected_path().is_some() {
                    left.extend([("y", "复制路径"), ("o", "定位文件")]);
                    if app.selected().is_some_and(|t| t.output.is_some()) {
                        left.push(("Tab", "切换路径"));
                    }
                }
            }
            Screen::Logs => left.extend([("Esc", "返回"), ("G", "跟随最新"), ("h/l", "横向滚动")]),
            Screen::Summary => left.push(("Esc", "返回")),
        }
    }
    let cap = |(key, label): (&'static str, &'static str)| {
        let k = if app.mono {
            format!("[{key}]")
        } else {
            format!(" {key} ")
        };
        [
            k.fg(YELLOW).bg(EDGE).bold(),
            format!(" {label} ").fg(if key == "Ctrl+C" { RED } else { FG }),
        ]
    };
    let mut rhs = Line::default();
    for pair in right.into_iter().rev() {
        let spans = cap(pair);
        if rhs.width() + spans.iter().map(Span::width).sum::<usize>() <= w {
            rhs.spans.splice(0..0, spans);
        }
    }
    let mut line = Line::default();
    let avail = w.saturating_sub(rhs.width());
    if let Some(msg) = &nav.feedback {
        line.push_span(truncate(msg, avail).fg(YELLOW));
    } else {
        for pair in left {
            let spans = cap(pair);
            if line.width() + spans.iter().map(Span::width).sum::<usize>() <= avail {
                line.spans.extend(spans);
            }
        }
    }
    line.push_span(" ".repeat(avail.saturating_sub(line.width())));
    line.spans.extend(rhs.spans);
    f.render_widget(line, area);
}

fn help(f: &mut Frame, area: Rect, app: &mut App) {
    let rect = panel(f, area, "快捷键帮助", true, LABEL);
    let entries = [
        ("总览", ""),
        ("j/k  ↓/↑", "上下切换栏目，首尾循环"),
        ("h/l  ←/→", "在状态栏切换状态"),
        ("Tab / Shift+Tab", "逐个遍历栏目和状态"),
        ("1 2 3 4 5", "待处理、运行、完成、失败、跳过"),
        ("Enter / z", "展开栏目，z 返回总览"),
        ("d / L", "运行任务详情 / 总览打开日志"),
        ("列表与详情", ""),
        ("j/k  方向键", "选择任务，Enter 或 i 查看详情"),
        ("PgUp / PgDn", "翻页滚动日志、列表或详情"),
        ("Ctrl+U/P  Ctrl+D", "列表上翻页 / 下翻页"),
        ("gg / G", "首尾跳转，也可用 Home / End"),
        ("/ 或 \\", "正向或反向搜索，Enter 查找"),
        ("n / N", "同向或反向重复搜索"),
        ("Tab  y  o", "切换路径、复制路径、定位文件"),
        ("日志与运行", ""),
        ("h/l  G", "横向查看长日志，G 恢复跟随"),
        ("? / F1", "切换帮助"),
        ("Esc  r", "返回上页 / 刷新界面"),
        ("Ctrl+C", "仅在总览中断运行"),
        ("q / Q", "单次结束后退出程序"),
    ];
    let mut lines = Vec::new();
    for (key, text) in entries {
        if text.is_empty() {
            lines.push(Line::from(key).fg(CYAN).bold());
            continue;
        }
        let mut line = Line::from(vec![format!("{key:<19}").fg(YELLOW).bold()]);
        if line.width() + text.width() > rect.width as usize {
            lines.push(line);
            line = Line::default();
        }
        line.push_span(text.fg(FG));
        lines.push(line);
    }
    app.nav.page = rect.height as usize;
    app.nav.max_scroll = lines.len().saturating_sub(app.nav.page);
    app.nav.help_scroll = app.nav.help_scroll.min(app.nav.max_scroll);
    f.render_widget(
        Paragraph::new(lines).scroll((app.nav.help_scroll as u16, 0)),
        rect,
    );
}
/// 单条日志 → 若干渲染行：首行带 时间戳/级别着色 前缀，
/// 超宽消息按显示宽度（中文占 2 列）续行，不用 ratatui 的 word wrap——
/// 中文消息无空格，word wrap 会整段下移且行数不可精确预估。
fn build_log_lines(log: &LogLine, width: usize) -> Vec<Line<'_>> {
    let (color, abbr) = level_style(log.level);
    let time = format!("{} ", log.time);
    let level = format!("[{:4}] ", abbr);
    let prefix_w = time.width() + level.width();

    let mut lines = Vec::new();
    let mut rest = log.message.as_str();
    let indent = if width >= 60 { prefix_w } else { 0 };
    let mut first = true;
    loop {
        let avail = if first {
            width.saturating_sub(prefix_w).max(1)
        } else {
            width.saturating_sub(indent).max(1)
        };
        let (chunk, remaining) = split_at_width(rest, avail);
        if first {
            lines.push(Line::from(vec![
                Span::styled(time.clone(), Style::default().fg(LABEL)),
                Span::styled(level.clone(), Style::default().fg(color)),
                Span::styled(chunk, Style::default().fg(FG)),
            ]));
            first = false;
        } else {
            lines.push(Line::from(vec![" ".repeat(indent).into(), chunk.fg(FG)]));
        }
        if remaining.is_empty() {
            break;
        }
        rest = remaining;
    }
    lines
}

/// 按累计显示宽度切分字符串，返回 (头部, 余部)。
/// 首字符总是被取走（即使超宽），保证切分前进、不会死循环。
fn split_at_width(s: &str, max_w: usize) -> (&str, &str) {
    let mut w = 0;
    for (idx, ch) in s.char_indices() {
        let cw = ch.width().unwrap_or(0);
        if w + cw > max_w && idx > 0 {
            return s.split_at(idx);
        }
        w += cw;
    }
    (s, "")
}

fn level_style(level: Level) -> (Color, &'static str) {
    match level {
        Level::ERROR => (RED, "ERRO"),
        Level::WARN => (ORANGE, "WARN"),
        Level::INFO => (GREEN, "INFO"),
        Level::DEBUG => (CYAN, "DEBG"),
        Level::TRACE => (LABEL, "TRCE"),
    }
}

/// 按终端列宽截断，给省略号预留一列。
fn truncate(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if text.width() <= width {
        return text.to_owned();
    }
    let (head, _) = split_at_width(text, width - 1);
    if head.width() >= width {
        return "…".into();
    }
    format!("{head}…")
}

/// 秒数 → "MM:SS" / "HH:MM:SS"。
pub fn format_duration(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{:02}:{:02}:{:02}", h, m, s)
    } else {
        format!("{:02}:{:02}", m, s)
    }
}

#[cfg(test)]
mod tests {
    use ratatui::backend::TestBackend;
    use ratatui::Terminal as TestTerminal;
    use tracing::Level;

    use super::super::app::App;
    use super::{build_log_lines, format_duration, render, split_at_width, truncate, LogLine};
    use crate::config::RunMode;
    use crate::tui::event::{AppEvent, FileStatus, Stage};

    fn render_to_string(app: &mut App, width: u16, height: u16) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = TestTerminal::new(backend).unwrap();
        terminal.draw(|f| render(app, f)).unwrap();
        let mut out = String::new();
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .for_each(|c| out.push_str(c.symbol()));
        out
    }

    /// 宽字符（中文）在缓冲区中占 1 个 cell + 1 个填充 cell，
    /// 拼接后汉字之间会插入填充符号；此函数去掉空白便于断言。
    fn visible_text(app: &mut App) -> String {
        let rendered = render_to_string(app, 100, 30);
        rendered.split_whitespace().collect::<String>()
    }

    /// 指定尺寸渲染并去空白，用于中文断言。
    fn squeezed_text(app: &mut App, width: u16, height: u16) -> String {
        render_to_string(app, width, height)
            .split_whitespace()
            .collect::<String>()
    }

    #[test]
    fn test_render_active_round_shows_gauge_and_stats() {
        let mut app = App::new(RunMode::Once, "http://localhost:8080".into());
        app.handle_event(AppEvent::round(4));
        app.handle_event(AppEvent::FileStart {
            path: "SSIS-001.mp4".into(),
            size: 0,
        });
        app.handle_event(AppEvent::FileStage {
            path: "SSIS-001.mp4".into(),

            stage: Stage::Search,
        });
        app.handle_event(AppEvent::FileDone {
            path: "SSIS-001.mp4".into(),
            output: None,
            status: FileStatus::Skipped,
            reason: None,
        });
        app.handle_event(AppEvent::FileStart {
            path: "SSIS-002.mp4".into(),
            size: 0,
        });
        app.handle_event(AppEvent::FileStage {
            path: "SSIS-002.mp4".into(),

            stage: Stage::Detail,
        });

        let out = visible_text(&mut app);
        assert!(out.contains("1/4"), "进度数字应渲染");
        assert!(out.contains("单次扫描"));
        assert!(out.contains("localhost:8080"));
        assert!(out.contains("SSIS-002.mp4"), "活动任务应渲染");
        assert!(out.contains("获取详情"), "任务阶段应渲染");
    }

    #[test]
    fn test_render_unicode_gauge_blocks() {
        let mut app = App::new(RunMode::Once, "srv".into());
        app.handle_event(AppEvent::round(2));
        app.handle_event(AppEvent::FileDone {
            path: "a.mp4".into(),
            output: None,
            status: FileStatus::Skipped,
            reason: None,
        });
        app.handle_event(AppEvent::FileDone {
            path: "b.mp4".into(),
            output: None,
            status: FileStatus::Skipped,
            reason: None,
        });

        let out = render_to_string(&mut app, 100, 30);
        // Gauge Unicode 模式应渲染八分块字符而非 ASCII
        assert!(out.contains('█'), "应包含 Unicode 全块字符: {}", out);
        assert!(out.contains("100.0%"));
    }

    #[test]
    fn test_render_scanning_spinner() {
        let mut app = App::new(RunMode::Once, "srv".into());
        app.handle_event(AppEvent::ScanStart);
        app.handle_event(AppEvent::ScanProgress { dirs: 7 });

        let out = visible_text(&mut app);
        assert!(out.contains("正在扫描目录"));
        assert!(out.contains('7'));
        let spinner_chars: Vec<char> = super::super::app::SPINNER_FRAMES
            .iter()
            .flat_map(|s| s.chars())
            .collect();
        assert!(out.chars().any(|c| spinner_chars.contains(&c)));
    }

    #[test]
    fn test_render_round_done_summary() {
        let mut app = App::new(RunMode::Once, "srv".into());
        app.handle_event(AppEvent::round(3));
        app.handle_event(AppEvent::RoundDone {
            success: 2,
            skipped: 1,
            failed: 0,
            interrupted: false,
        });

        let out = visible_text(&mut app);
        assert!(out.contains("处理完成"));
        assert!(out.contains("完成2"));
        assert!(out.contains("跳过1"));
        // 完成后等待用户手动退出，应有按键提示
        assert!(out.contains("q退出") || out.contains("[q]退出"));
    }

    #[test]
    fn test_render_interrupted_summary() {
        let mut app = App::new(RunMode::Once, "srv".into());
        app.handle_event(AppEvent::round(10));
        app.handle_event(AppEvent::FileDone {
            path: "a.mp4".into(),
            output: None,
            status: FileStatus::Success,
            reason: None,
        });
        app.handle_event(AppEvent::RoundDone {
            success: 1,
            skipped: 0,
            failed: 0,
            interrupted: true,
        });

        let out = visible_text(&mut app);
        assert!(out.contains("已中断"), "中断汇总应有明确标识");
        assert!(out.contains("未完成9/10"), "应显示未完成数量");
    }

    #[test]
    fn test_render_fatal_state() {
        let mut app = App::new(RunMode::Once, "srv".into());
        app.handle_event(AppEvent::Fatal {
            message: "无法连接服务器".into(),
        });

        let out = visible_text(&mut app);
        assert!(out.contains("发生错误"));
        assert!(out.contains("无法连接服务器"));
        assert!(out.contains("q退出") || out.contains("[q]退出"));
    }

    #[test]
    fn test_render_watch_processing_progress() {
        let mut app = App::new(RunMode::Watch, "srv".into());
        app.handle_event(AppEvent::WatchReady {
            path: std::path::PathBuf::from("D:/videos"),
        });
        app.handle_event(AppEvent::FileStart {
            path: "SSIS-100.mp4".into(),
            size: 0,
        });
        app.handle_event(AppEvent::FileDone {
            path: "SSIS-099.mp4".into(),
            output: None,
            status: FileStatus::Success,
            reason: None,
        });

        let out = visible_text(&mut app);
        assert!(
            out.contains("正在处理1个文件"),
            "watch 处理中应显示活动任务数: {}",
            out
        );
        assert!(out.contains("完成1"), "应显示累计成功数");
    }

    #[test]
    fn test_render_stats_cumulative_when_no_total() {
        let mut app = App::new(RunMode::Watch, "srv".into());
        app.handle_event(AppEvent::FileDone {
            path: "a.mp4".into(),
            output: None,
            status: FileStatus::Success,
            reason: None,
        });
        app.handle_event(AppEvent::FileDone {
            path: "b.mp4".into(),
            output: None,
            status: FileStatus::Success,
            reason: None,
        });

        let out = visible_text(&mut app);
        assert!(out.contains("累计2"), "无总量时应显示累计数: {}", out);
        assert!(!out.contains("2/0"), "不应出现除零式进度");
    }

    #[test]
    fn test_render_recent_failures() {
        let mut app = App::new(RunMode::Once, "srv".into());
        app.handle_event(AppEvent::round(2));
        app.handle_event(AppEvent::FileDone {
            path: "ABC-123.mp4".into(),
            output: None,
            status: FileStatus::Failed,
            reason: Some("网络超时".into()),
        });

        let out = visible_text(&mut app);
        assert!(out.contains("最近失败"));
        assert!(out.contains("ABC-123.mp4"));
        assert!(out.contains("网络超时"));
    }

    #[test]
    fn test_render_dry_run_badge_and_concurrency() {
        let mut app = App::new(RunMode::Once, "srv".into()).with_meta(true, 6);
        let out = visible_text(&mut app);
        assert!(out.contains("预览模式"), "dry-run 应有醒目徽章");
        assert!(out.contains("并发:6"));
    }

    #[test]
    fn test_render_empty_tasks_placeholder() {
        let mut app = App::new(RunMode::Once, "srv".into());
        let out = visible_text(&mut app);
        assert!(out.contains("暂无活动任务"));
    }

    #[test]
    fn test_render_logs_with_level_colors() {
        let mut app = App::new(RunMode::Watch, "srv".into());
        app.handle_event(AppEvent::Log {
            level: Level::INFO,
            message: "hello tui".into(),
        });
        let out = render_to_string(&mut app, 100, 30);
        assert!(out.contains("hello tui"));
        assert!(out.contains("[INFO]"));
    }

    #[test]
    fn test_render_logs_wrap_long_line() {
        let mut app = App::new(RunMode::Once, "srv".into());
        // 超过日志面板宽度的长路径，按显示宽度续行后尾部内容仍应可见
        let long_msg = format!("{}-尾部标记", "很长的文件路径".repeat(30));
        app.handle_event(AppEvent::Log {
            level: Level::INFO,
            message: long_msg,
        });

        let out = squeezed_text(&mut app, 80, 30);
        assert!(out.contains("尾部标记"), "长日志续行后尾部应可见: {}", out);
    }

    #[test]
    fn test_render_watch_status_bar() {
        let mut app = App::new(RunMode::Watch, "srv".into());
        app.handle_event(AppEvent::WatchReady {
            path: std::path::PathBuf::from("D:/videos"),
        });
        let out = visible_text(&mut app);
        assert!(out.contains("D:/videos"));
        assert!(out.contains("等待新视频文件"));
    }

    #[test]
    fn test_render_too_small_terminal() {
        let mut app = App::new(RunMode::Once, "srv".into());
        app.handle_event(AppEvent::Log {
            level: Level::INFO,
            message: "不应出现".into(),
        });

        let out = squeezed_text(&mut app, 10, 4);
        assert!(!out.contains("不应出现"));
        let narrow = squeezed_text(&mut app, 40, 20);
        assert!(narrow.contains("实时日志"));
    }

    #[test]
    fn test_render_help_overlay() {
        let mut app = App::new(RunMode::Once, "srv".into());
        app.show_help = true;
        let out = visible_text(&mut app);
        assert!(out.contains("帮助"));
        assert!(out.contains("退出程序"));
        assert!(out.contains("翻页滚动日志"));
    }

    #[test]
    fn test_render_header_compact_hides_server() {
        let mut app = App::new(RunMode::Once, "http://localhost:8080".into());
        // 宽度低于阈值：服务器省略，模式保留
        let out = squeezed_text(&mut app, 60, 30);
        assert!(out.contains("单次扫描"));
        assert!(!out.contains("localhost:8080"), "窄终端应省略服务器地址");
    }

    #[test]
    fn test_format_duration() {
        assert_eq!(format_duration(0), "00:00");
        assert_eq!(format_duration(65), "01:05");
        assert_eq!(format_duration(3600), "01:00:00");
        assert_eq!(format_duration(3661), "01:01:01");
    }

    #[test]
    fn test_truncate_counts_chars() {
        assert_eq!(truncate("abc", 5), "abc");
        assert_eq!(truncate("abcdef", 5), "abcd…");
        let cjk = "演员标准化目录名称很长很长很长";
        let cut = truncate(cjk, 6);
        assert!(cut.chars().count() <= 6);
        assert!(cut.ends_with('…'));
    }

    #[test]
    fn test_split_at_width_by_display_columns() {
        assert_eq!(split_at_width("abc", 10), ("abc", ""));
        // 中文每字占 2 列：4 列容量只装下 2 个字
        assert_eq!(split_at_width("演员名", 4), ("演员", "名"));
        assert_eq!(split_at_width("演员名", 5), ("演员", "名"));
        // 容量为 0 时首字符仍被取走，保证前进
        assert_eq!(split_at_width("abc", 0), ("a", "bc"));
        assert_eq!(split_at_width("演员", 1), ("演", "员"));
    }

    #[test]
    fn test_build_log_lines_wraps_by_prefix_width() {
        let log = LogLine {
            time: "12:00:00".into(),
            level: Level::INFO,
            message: "演员标准化: 长名字".into(),
        };
        // 消息总宽 18 列；前缀占 16 列，宽 18 的面板首行只放得下 1 个字，其余续行
        let lines = build_log_lines(&log, 18);
        assert_eq!(lines.len(), 2);
        // 宽面板下单行放下
        let single = build_log_lines(&log, 40);
        assert_eq!(single.len(), 1);
    }
    #[test]
    fn test_render_file_attributes() {
        let mut app = App::new(RunMode::Once, "localhost".into());
        let cases = [
            ("ABC-123-C-LTX.mp4", "已解码+有字幕"),
            ("ABC-123-C_restored.mp4", "已解码+有字幕"),
            ("ABC-123_restored.mp4", "已解码"),
            ("ABC-123-C.mp4", "有字幕"),
            ("ABC-123.mp4", "无标记"),
        ];
        app.handle_event(AppEvent::round(cases.len()));
        for (filename, label) in cases {
            app.handle_event(AppEvent::FileStart {
                path: filename.into(),
                size: 0,
            });
            app.handle_event(AppEvent::FileAttributes {
                path: filename.into(),
                number: String::new(),
                label: label.into(),
            });
        }
        let out = visible_text(&mut app);
        for (filename, label) in cases {
            assert!(out.contains(&format!("{filename}{label}识别番号")), "{out}");
        }
        let compact = squeezed_text(&mut app, 50, 16);
        for text in [
            "ABC-123-C-LTX.mp4",
            "已解码+有字幕",
            "识别番号",
            "还有4个任务",
        ] {
            assert!(compact.contains(text), "{compact}");
        }
    }

    #[test]
    fn test_render_compact_fc2_part_and_version() {
        let mut app = App::new(RunMode::Once, "localhost".into());
        let filename = "FC2-0012345-02-C-LTX.mp4".to_string();
        app.handle_event(AppEvent::FileStart {
            path: filename.clone().into(),
            size: 0,
        });
        app.handle_event(AppEvent::FileAttributes {
            label: crate::naming::parse(std::path::Path::new(&filename))
                .unwrap()
                .display_label(),
            path: filename.clone().into(),
            number: String::new(),
        });
        app.handle_event(AppEvent::FileStage {
            path: filename.into(),

            stage: Stage::Move,
        });
        let compact = squeezed_text(&mut app, 50, 16);
        for text in ["FC2Part2", "已解码+有字幕", "移动文件"] {
            assert!(compact.contains(text), "{compact}");
        }
    }

    #[test]
    fn test_render_compact_long_filename() {
        let mut app = App::new(RunMode::Once, "localhost".into()).with_meta(true, 4);
        app.handle_event(AppEvent::round(4));
        let filename = format!("ABC-001-{}.mp4", "很长的文件名".repeat(12));
        app.handle_event(AppEvent::FileStart {
            path: filename.clone().into(),
            size: 0,
        });
        app.handle_event(AppEvent::FileAttributes {
            path: filename.clone().into(),
            number: String::new(),
            label: "已解码+有字幕".into(),
        });
        app.handle_event(AppEvent::FileStage {
            path: filename.into(),

            stage: Stage::Normalize,
        });
        for (w, h) in [(50, 16), (80, 24), (120, 36)] {
            let text = squeezed_text(&mut app, w, h);
            for label in [
                "预览模式",
                "ABC-001",
                "…",
                "已解码+有字幕",
                "标准化演员",
                "0/4",
                "日志",
                "中断",
            ] {
                assert!(text.contains(label), "{w}x{h} 缺少 {label}: {text}");
            }
        }
    }
    #[test]
    fn test_render_log_scroll_keeps_position() {
        let mut app = App::new(RunMode::Watch, "localhost".into());
        for message in ["start", "before", "middle", "end"] {
            app.handle_event(AppEvent::Log {
                level: Level::INFO,
                message: message.into(),
            });
        }
        app.scroll_logs(1);
        app.handle_event(AppEvent::Log {
            level: Level::INFO,
            message: "latest".into(),
        });
        let out = visible_text(&mut app);
        assert!(out.contains("middle"));
        assert!(!out.contains("[INFO]end"));
        app.scroll_logs(isize::MIN);
        assert!(visible_text(&mut app).contains("latest"));
    }

    #[test]
    fn test_ui_javq_colors_and_mono_focus() {
        use ratatui::style::Color;

        let mut app = App::new(RunMode::Once, "srv".into());
        for mono in [false, true] {
            app.mono = mono;
            let mut terminal = TestTerminal::new(TestBackend::new(80, 24)).unwrap();
            terminal.draw(|f| render(&mut app, f)).unwrap();
            let cells = &terminal.backend().buffer().content;
            assert_eq!(cells[80].symbol(), "┏");
            assert_eq!(cells[80 * 4].symbol(), "┌");
            if mono {
                assert!(cells
                    .iter()
                    .all(|c| c.fg == Color::Reset && c.bg == Color::Reset));
            } else {
                assert_eq!(cells[80].fg, super::YELLOW);
                assert_eq!(cells[0].bg, super::BG);
                assert_eq!(cells[80 * 4].fg, super::EDGE);
                assert_eq!(cells[80 * 23].bg, super::EDGE);
            }
        }
    }

    #[test]
    fn test_ui_resizing_list_detail_and_log() {
        use crate::tui::input::Screen;

        let mut app = App::new(RunMode::Once, "srv".into());
        app.handle_event(AppEvent::RoundStart {
            files: vec![("input/测试.mp4".into(), 1234567)],
        });
        app.handle_event(AppEvent::FileStart {
            path: "input/测试.mp4".into(),
            size: 1234567,
        });
        app.handle_event(AppEvent::FileDone {
            path: "input/测试.mp4".into(),
            status: FileStatus::Failed,
            output: None,
            reason: Some("网络超时".into()),
        });
        app.nav.screen = Screen::List;
        app.nav.col = 3;
        let wide = visible_text(&mut app);
        for field in [
            "排序",
            "序号",
            "文件路径",
            "文件大小",
            "#1",
            "测试.mp4",
            "失败原因",
            "网络超时",
        ] {
            assert!(wide.contains(field), "{wide}");
        }
        assert!(squeezed_text(&mut app, 40, 16).contains("1.2MB"));
        assert!(!squeezed_text(&mut app, 80, 8).contains("失败原因"));
        for screen in [
            Screen::Overview,
            Screen::List,
            Screen::Summary,
            Screen::Item,
            Screen::Logs,
        ] {
            app.nav.screen = screen;
            for (w, h) in [
                (1, 1),
                (12, 5),
                (20, 7),
                (45, 12),
                (50, 16),
                (80, 24),
                (120, 40),
            ] {
                render_to_string(&mut app, w, h);
            }
        }
    }
}

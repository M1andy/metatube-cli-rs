//! 响应式终端布局。宽度按终端列数计算，为进度和任务阶段预留位置。
use ratatui::layout::{Constraint, Layout, Margin, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Gauge, Padding, Paragraph, Wrap};
use ratatui::Frame;
use tracing::Level;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::app::{App, LogLine, TASKS_VISIBLE_MAX};
use super::event::Stage;

const BASE: Color = Color::Rgb(15, 21, 33);
const PANEL: Color = Color::Rgb(22, 31, 46);
const BORDER: Color = Color::Rgb(65, 84, 110);
const TEXT: Color = Color::Rgb(226, 234, 248);
const MUTED: Color = Color::Rgb(154, 172, 198);
const ACCENT: Color = Color::Rgb(102, 213, 240);
const GREEN: Color = Color::Rgb(96, 224, 178);
const GOLD: Color = Color::Rgb(251, 199, 107);
const RED: Color = Color::Rgb(255, 135, 147);
const VIOLET: Color = Color::Rgb(187, 168, 255);

pub const MIN_WIDTH: u16 = 50;
pub const MIN_HEIGHT: u16 = 16;

fn panel(title: impl Into<String>, color: Color) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(BORDER))
        .style(Style::default().bg(PANEL).fg(TEXT))
        .padding(Padding::horizontal(1))
        .title(Span::styled(
            format!(" {} ", title.into()),
            Style::default().fg(color).bold(),
        ))
}

pub fn render(app: &App, frame: &mut Frame) {
    let area = frame.area();
    frame.render_widget(Block::default().bg(BASE).fg(TEXT), area);
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        render_too_small(frame, area);
        return;
    }

    let area = area.inner(Margin::new(u16::from(area.width >= 64), 0));
    let logs = (area.height / 3).max(4);
    let [header, progress, body, logs, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(4),
        Constraint::Min(5),
        Constraint::Length(logs),
        Constraint::Length(1),
    ])
    .areas(area);
    let [tasks, stats] = Layout::horizontal([
        Constraint::Min(1),
        Constraint::Length((body.width / 3).clamp(18, 30)),
    ])
    .areas(body);
    render_header(frame, header, app);
    render_progress(frame, progress, app);
    render_tasks(frame, tasks, app);
    render_stats(frame, stats, app);
    render_logs(frame, logs, app);
    render_status(frame, footer, app);
    if app.show_help {
        render_help(frame, area);
    }
}

fn render_too_small(frame: &mut Frame, area: Rect) {
    let lines = vec![
        Line::from("终端尺寸过小").fg(GOLD).bold(),
        Line::from(format!(
            "当前 {}×{}，建议至少 {}×{}",
            area.width, area.height, MIN_WIDTH, MIN_HEIGHT
        ))
        .fg(MUTED),
        Line::from("请调整窗口大小后继续").fg(MUTED),
    ];
    let center = center_rect(area, area.width, area.height.min(4));
    frame.render_widget(
        Paragraph::new(lines).centered().wrap(Wrap { trim: true }),
        center,
    );
}

fn render_header(frame: &mut Frame, area: Rect, app: &App) {
    let mut spans = vec![
        " METATUBE ".fg(BASE).bg(ACCENT).bold(),
        format!("  {}  ", app.mode_label).fg(TEXT).bold(),
        format!("并发: {}  ", app.concurrency).fg(MUTED),
    ];
    if app.dry_run {
        spans.push(" 预览模式 ".fg(BASE).bg(GOLD).bold());
    }
    let title = Line::from(spans);
    let spare = (area.width as usize).saturating_sub(title.width() + 2);
    frame.render_widget(title, area);
    if area.width >= 70 && spare > 8 {
        let version = concat!("  v", env!("CARGO_PKG_VERSION"));
        frame.render_widget(
            Line::from(vec![
                truncate(&app.server_url, spare.saturating_sub(version.len())).fg(MUTED),
                version.fg(ACCENT),
            ])
            .right_aligned(),
            area,
        );
    }
}

fn render_progress(frame: &mut Frame, area: Rect, app: &App) {
    let (label, color) = if app.fatal.is_some() {
        ("发生错误", RED)
    } else if app.scanning {
        ("正在扫描目录", ACCENT)
    } else if let Some(r) = &app.last_round {
        if r.interrupted {
            ("已中断", GOLD)
        } else if r.failed > 0 {
            ("处理完成", GOLD)
        } else {
            ("处理完成", GREEN)
        }
    } else if app.round_active {
        ("整理进度", ACCENT)
    } else if app.watch_processing() {
        ("文件监视", GREEN)
    } else if app.watch_dir.is_some() {
        ("等待新视频文件", GREEN)
    } else {
        ("准备中", ACCENT)
    };

    let block = panel(label, color);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let [top, bar] = Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(inner);
    if let Some(message) = &app.fatal {
        frame.render_widget(
            Line::from(truncate(message, inner.width as usize)).fg(RED),
            top,
        );
        frame.render_widget("按 q 或 Esc 退出".fg(MUTED), bar);
        return;
    }
    if app.scanning {
        frame.render_widget(
            Line::from(format!(
                "{}  已遍历 {} 个目录",
                app.spinner_frame(),
                app.scan_dirs
            ))
            .fg(ACCENT),
            top,
        );
        return;
    }
    if let Some(round) = &app.last_round {
        let mut spans = vec![
            format!("{} 成功  ", round.success).fg(GREEN),
            format!("{} 跳过  ", round.skipped).fg(GOLD),
            format!("{} 失败", round.failed).fg(RED),
        ];
        if round.interrupted {
            spans.push(
                format!(
                    "  未完成 {}/{}",
                    app.total.saturating_sub(app.done),
                    app.total
                )
                .fg(GOLD),
            );
        }
        frame.render_widget(Line::from(spans), top);
        if app.total == 0 {
            frame.render_widget("没有符合条件的视频".fg(MUTED), bar);
            return;
        }
    } else if app.round_active && app.total > 0 {
        let eta = app
            .eta_secs()
            .map(|s| format!("  ·  剩余 {}", format_duration(s)))
            .unwrap_or_default();
        frame.render_widget(
            Line::from(vec![
                format!("{} / {}  ", app.done, app.total).fg(TEXT).bold(),
                format!("{:.0}%", app.done as f64 * 100.0 / app.total as f64).fg(ACCENT),
                eta.fg(MUTED),
            ]),
            top,
        );
    } else {
        let text = if app.watch_processing() {
            format!(
                "{}  正在处理 {} 个文件   ✓ {}   ✗ {}",
                app.spinner_frame(),
                app.tasks.len(),
                app.stats.success,
                app.stats.failed
            )
        } else {
            format!("累计 {} 个文件", app.done)
        };
        frame.render_widget(Line::from(text).fg(color), top);
        if let Some(path) = &app.watch_dir {
            frame.render_widget(
                Line::from(truncate(&path.display().to_string(), bar.width as usize)).fg(MUTED),
                bar,
            );
        }
        return;
    }
    let ratio = (app.done as f64 / app.total.max(1) as f64).clamp(0.0, 1.0);
    frame.render_widget(
        Gauge::default()
            .ratio(ratio)
            .use_unicode(true)
            .label("")
            .gauge_style(Style::default().fg(color).bg(BORDER)),
        bar,
    );
}

fn render_tasks(frame: &mut Frame, area: Rect, app: &App) {
    let block = panel(format!("当前任务  {}", app.tasks.len()), ACCENT);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let width = inner.width as usize;
    let visible = inner.height as usize;
    // 窄窗口给文件名保留至少 8 列，属性和阶段移到下一行。
    let stacked = app.tasks.iter().take(TASKS_VISIBLE_MAX).any(|task| {
        let label = task.attributes.as_deref().unwrap_or_default();
        width < 8 + 4 + label.width() + Stage::Normalize.label().width()
    });
    let rows = if stacked { 2 } else { 1 };
    let overflow = app.tasks.len() > visible / rows;
    let shown = app
        .tasks
        .len()
        .min(TASKS_VISIBLE_MAX)
        .min(visible.saturating_sub(usize::from(overflow)) / rows);
    let mut lines = Vec::with_capacity(visible);
    for task in app.tasks.iter().take(shown) {
        let stage = task.stage.map(Stage::label).unwrap_or("识别番号");
        let color = match task.stage {
            Some(Stage::Detail) => VIOLET,
            Some(Stage::Normalize) => GOLD,
            Some(Stage::Move) => GREEN,
            _ => ACCENT,
        };
        let label = task.attributes.as_deref().unwrap_or_default();
        let split_stage = stacked && label.width() + stage.width() + 3 > width;
        let name_width = if split_stage {
            width.saturating_sub(stage.width() + 3)
        } else if stacked {
            width.saturating_sub(2)
        } else {
            width.saturating_sub(stage.width() + label.width() + 4)
        };
        let name = truncate(&task.filename, name_width);
        let mut line = Line::from(vec![
            format!("{} ", app.spinner_frame()).fg(color),
            name.fg(TEXT),
        ]);
        if split_stage {
            line.push_span(" ".repeat(width.saturating_sub(line.width() + stage.width())));
            line.push_span(stage.fg(color));
            lines.push(line);
            lines.push(Line::from(truncate(label, width)).fg(MUTED));
            continue;
        }
        if stacked {
            lines.push(line);
            line = Line::from("  ");
        }
        let gap = width.saturating_sub(line.width() + label.width() + stage.width() + 1);
        line.push_span(" ".repeat(gap));
        line.push_span(label.fg(MUTED));
        line.push_span(" ");
        line.push_span(stage.fg(color));
        lines.push(line);
    }
    if app.tasks.len() > shown {
        lines.push(Line::from(format!("… 还有 {} 个任务", app.tasks.len() - shown)).fg(MUTED));
    } else if app.tasks.is_empty() && app.recent_failures.is_empty() {
        let hint = if app.scanning {
            "正在查找视频文件"
        } else if app.last_round.is_some() {
            "本轮任务已结束"
        } else {
            "暂无活动任务"
        };
        lines.resize(visible.saturating_sub(1) / 2, Line::default());
        lines.push(Line::from(hint).centered().fg(MUTED));
    }
    if !app.recent_failures.is_empty() && lines.len() + 2 <= visible {
        if !lines.is_empty() && lines.len() + 3 <= visible {
            lines.push(Line::default());
        }
        lines.push(Line::from("最近失败").fg(RED).bold());
        for (file, reason) in app.recent_failures.iter().rev().take(visible - lines.len()) {
            let name = truncate(file, width / 2);
            let remaining = width.saturating_sub(name.width() + 3);
            lines.push(Line::from(vec![
                name.fg(TEXT),
                " · ".fg(MUTED),
                truncate(reason, remaining).fg(RED),
            ]));
        }
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

fn render_stats(frame: &mut Frame, area: Rect, app: &App) {
    let block = panel("统计", VIOLET);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let row = |label: &'static str, value: String, color: Color| {
        let gap = (inner.width as usize).saturating_sub(label.width() + value.width());
        Line::from(vec![
            label.fg(color),
            " ".repeat(gap).into(),
            value.fg(color).bold(),
        ])
    };
    let mut lines = vec![
        row("成功", app.stats.success.to_string(), GREEN),
        row("跳过", app.stats.skipped.to_string(), GOLD),
        row("失败", app.stats.failed.to_string(), RED),
    ];
    if inner.height >= 6 {
        lines.push(Line::default());
    }
    if app.total == 0 {
        lines.push(row("累计", app.done.to_string(), TEXT));
    } else {
        lines.push(row("进度", format!("{}/{}", app.done, app.total), TEXT));
    }
    lines.push(row("运行", format_duration(app.elapsed_secs()), MUTED));
    frame.render_widget(Paragraph::new(lines), inner);
}

fn render_logs(frame: &mut Frame, area: Rect, app: &App) {
    let title = if app.log_scroll_offset > 0 {
        format!(" 日志（已上滚 {} 行） ", app.log_scroll_offset)
    } else {
        " 日志 ".to_string()
    };
    let block = panel(
        title.trim(),
        if app.log_scroll_offset > 0 {
            GOLD
        } else {
            MUTED
        },
    );

    let inner = block.inner(area);
    frame.render_widget(block, area);

    let vis = inner.height as usize;
    let width = inner.width as usize;
    if vis == 0 || width == 0 || app.logs.is_empty() {
        return;
    }

    // 尾部窗口跟随 + 手动滚动偏移（按逻辑行）：
    // 每条日志先按显示宽度切分成行（首行带 时间戳/级别 前缀），
    // 从窗口末尾向前收集逻辑行直到填满视口显示行数；
    // 只保留视口能够容纳的尾部显示行。
    let end = app.logs.len() - app.log_scroll_offset.min(app.logs.len());
    let mut window: Vec<Line<'_>> = Vec::with_capacity(vis);
    let mut idx = end;
    while idx > 0 && window.len() < vis {
        idx -= 1;
        let lines = build_log_lines(&app.logs[idx], width);
        // 倒序收集时也倒序加入续行，整体翻转后保留每条消息的阅读顺序。
        window.extend(lines.into_iter().rev().take(vis - window.len()));
    }
    window.reverse();

    frame.render_widget(Paragraph::new(window), inner);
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
                Span::styled(time.clone(), Style::default().fg(MUTED)),
                Span::styled(level.clone(), Style::default().fg(color)),
                Span::styled(chunk, Style::default().fg(TEXT)),
            ]));
            first = false;
        } else {
            lines.push(Line::from(vec![" ".repeat(indent).into(), chunk.fg(TEXT)]));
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

fn render_status(frame: &mut Frame, area: Rect, app: &App) {
    let mut spans = vec![
        " q ".fg(BASE).bg(ACCENT).bold(),
        " 退出   ".fg(TEXT),
        "↑↓".fg(ACCENT),
        " 滚动   ".fg(TEXT),
        "?".fg(ACCENT),
        " 帮助".fg(TEXT),
    ];
    if area.width >= 70 {
        spans.push("   PgUp/PgDn".fg(ACCENT));
        spans.push(" 翻页".fg(TEXT));
    }
    let hint = if let Some(at) = app.next_schedule {
        let seconds = (at - chrono::Local::now()).num_seconds().max(0) as u64;
        format!("下次调度 {}", format_duration(seconds))
    } else if app.fatal.is_some() || app.last_round.is_some() {
        "按 q 或 Esc 退出".to_owned()
    } else if app.log_scroll_offset > 0 {
        "End 跟随最新".to_owned()
    } else {
        "实时日志".to_owned()
    };
    frame.render_widget(Line::from(spans), area);
    frame.render_widget(Line::from(hint).fg(MUTED).right_aligned(), area);
}

/// 帮助浮层：全屏居中的快捷键一览，`?` 切换。
fn render_help(frame: &mut Frame, area: Rect) {
    let w = (area.width * 3 / 5)
        .max(40)
        .min(area.width.saturating_sub(4));
    let h = 10u16.min(area.height.saturating_sub(4));
    let popup = center_rect(area, w, h);

    let key = Style::default().fg(ACCENT).add_modifier(Modifier::BOLD);
    let entries = [
        ("q / Esc", "退出程序"),
        ("Ctrl+C", "退出程序"),
        ("↑ / ↓", "逐行滚动日志"),
        ("PgUp / PgDn", "翻页滚动日志"),
        ("Home / End", "跳到最旧 / 最新日志"),
        ("?", "切换本帮助"),
    ];
    let lines: Vec<Line<'_>> = entries
        .iter()
        .map(|(k, desc)| {
            Line::from(vec![
                Span::styled(format!("{:<12}", k), key),
                Span::styled(*desc, Style::default().fg(TEXT)),
            ])
        })
        .collect();

    frame.render_widget(Clear, popup);
    frame.render_widget(
        Paragraph::new(lines).block(panel("帮助", ACCENT).padding(Padding::new(2, 1, 1, 1))),
        popup,
    );
}

/// 在 `area` 内取居中的 w×h 矩形。
fn center_rect(area: Rect, w: u16, h: u16) -> Rect {
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect {
        x,
        y,
        width: w,
        height: h,
    }
}

fn level_style(level: Level) -> (Color, &'static str) {
    match level {
        Level::ERROR => (RED, "ERRO"),
        Level::WARN => (GOLD, "WARN"),
        Level::INFO => (GREEN, "INFO"),
        Level::DEBUG => (ACCENT, "DEBG"),
        Level::TRACE => (VIOLET, "TRCE"),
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
        let mut app = App::new("单次扫描", "http://localhost:8080".into());
        app.handle_event(AppEvent::RoundStart { total: 4 });
        app.handle_event(AppEvent::FileStart {
            filename: "SSIS-001.mp4".into(),
        });
        app.handle_event(AppEvent::FileStage {
            filename: "SSIS-001.mp4".into(),
            stage: Stage::Search,
        });
        app.handle_event(AppEvent::FileDone {
            filename: "SSIS-001.mp4".into(),
            status: FileStatus::Skipped,
            reason: None,
        });
        app.handle_event(AppEvent::FileStart {
            filename: "SSIS-002.mp4".into(),
        });
        app.handle_event(AppEvent::FileStage {
            filename: "SSIS-002.mp4".into(),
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
        let mut app = App::new("单次扫描", "srv".into());
        app.handle_event(AppEvent::RoundStart { total: 2 });
        app.handle_event(AppEvent::FileDone {
            filename: "a.mp4".into(),
            status: FileStatus::Skipped,
            reason: None,
        });
        app.handle_event(AppEvent::FileDone {
            filename: "b.mp4".into(),
            status: FileStatus::Skipped,
            reason: None,
        });

        let out = render_to_string(&mut app, 100, 30);
        // Gauge Unicode 模式应渲染八分块字符而非 ASCII
        assert!(out.contains('█'), "应包含 Unicode 全块字符: {}", out);
        assert!(!out.contains('#'), "不应包含 ASCII 进度字符");
    }

    #[test]
    fn test_render_scanning_spinner() {
        let mut app = App::new("单次扫描", "srv".into());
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
        let mut app = App::new("单次扫描", "srv".into());
        app.handle_event(AppEvent::RoundStart { total: 3 });
        app.handle_event(AppEvent::RoundDone {
            success: 2,
            skipped: 1,
            failed: 0,
            interrupted: false,
        });

        let out = visible_text(&mut app);
        assert!(out.contains("处理完成"));
        assert!(out.contains("2成功"));
        assert!(out.contains("1跳过"));
        // 完成后等待用户手动退出，应有按键提示
        assert!(out.contains("按q或Esc退出"));
    }

    #[test]
    fn test_render_interrupted_summary() {
        let mut app = App::new("单次扫描", "srv".into());
        app.handle_event(AppEvent::RoundStart { total: 10 });
        app.handle_event(AppEvent::FileDone {
            filename: "a.mp4".into(),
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
        let mut app = App::new("单次扫描", "srv".into());
        app.handle_event(AppEvent::Fatal {
            message: "无法连接服务器".into(),
        });

        let out = visible_text(&mut app);
        assert!(out.contains("发生错误"));
        assert!(out.contains("无法连接服务器"));
        assert!(out.contains("按q或Esc退出"));
    }

    #[test]
    fn test_render_watch_processing_progress() {
        let mut app = App::new("文件监视", "srv".into());
        app.handle_event(AppEvent::WatchReady {
            path: std::path::PathBuf::from("D:/videos"),
        });
        app.handle_event(AppEvent::FileStart {
            filename: "SSIS-100.mp4".into(),
        });
        app.handle_event(AppEvent::FileDone {
            filename: "SSIS-099.mp4".into(),
            status: FileStatus::Success,
            reason: None,
        });

        let out = visible_text(&mut app);
        assert!(
            out.contains("正在处理1个文件"),
            "watch 处理中应显示活动任务数: {}",
            out
        );
        assert!(out.contains("✓1"), "应显示累计成功数");
    }

    #[test]
    fn test_render_stats_cumulative_when_no_total() {
        let mut app = App::new("文件监视", "srv".into());
        app.handle_event(AppEvent::FileDone {
            filename: "a.mp4".into(),
            status: FileStatus::Success,
            reason: None,
        });
        app.handle_event(AppEvent::FileDone {
            filename: "b.mp4".into(),
            status: FileStatus::Success,
            reason: None,
        });

        let out = visible_text(&mut app);
        assert!(out.contains("累计2"), "无总量时应显示累计数: {}", out);
        assert!(!out.contains("2/0"), "不应出现除零式进度");
    }

    #[test]
    fn test_render_recent_failures() {
        let mut app = App::new("单次扫描", "srv".into());
        app.handle_event(AppEvent::RoundStart { total: 2 });
        app.handle_event(AppEvent::FileDone {
            filename: "ABC-123.mp4".into(),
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
        let mut app = App::new("单次扫描", "srv".into()).with_meta(true, 6);
        let out = visible_text(&mut app);
        assert!(out.contains("预览模式"), "dry-run 应有醒目徽章");
        assert!(out.contains("并发:6"));
    }

    #[test]
    fn test_render_empty_tasks_placeholder() {
        let mut app = App::new("单次扫描", "srv".into());
        let out = visible_text(&mut app);
        assert!(out.contains("暂无活动任务"));
    }

    #[test]
    fn test_render_logs_with_level_colors() {
        let mut app = App::new("文件监视", "srv".into());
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
        let mut app = App::new("单次扫描", "srv".into());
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
        let mut app = App::new("文件监视", "srv".into());
        app.handle_event(AppEvent::WatchReady {
            path: std::path::PathBuf::from("D:/videos"),
        });
        let out = visible_text(&mut app);
        assert!(out.contains("D:/videos"));
        assert!(out.contains("等待新视频文件"));
    }

    #[test]
    fn test_render_too_small_terminal() {
        let mut app = App::new("单次扫描", "srv".into());
        app.handle_event(AppEvent::Log {
            level: Level::INFO,
            message: "不应出现".into(),
        });

        let out = squeezed_text(&mut app, 40, 20);
        assert!(out.contains("终端尺寸过小"));
        assert!(out.contains("40×20"));
        assert!(!out.contains("不应出现"), "过小时不应渲染正常布局");
    }

    #[test]
    fn test_render_help_overlay() {
        let mut app = App::new("单次扫描", "srv".into());
        app.show_help = true;
        let out = visible_text(&mut app);
        assert!(out.contains("帮助"));
        assert!(out.contains("退出程序"));
        assert!(out.contains("翻页滚动日志"));
    }

    #[test]
    fn test_render_header_compact_hides_server() {
        let mut app = App::new("单次扫描", "http://localhost:8080".into());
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
        let mut app = App::new("单次扫描", "localhost".into());
        let cases = [
            ("ABC-123-C-LTX.mp4", "已解码+有字幕"),
            ("ABC-123-C_restored.mp4", "已解码+有字幕"),
            ("ABC-123_restored.mp4", "已解码"),
            ("ABC-123-C.mp4", "有字幕"),
            ("ABC-123.mp4", "无标记"),
        ];
        app.handle_event(AppEvent::RoundStart { total: cases.len() });
        for (filename, label) in cases {
            app.handle_event(AppEvent::FileStart {
                filename: filename.into(),
            });
            app.handle_event(AppEvent::FileAttributes {
                filename: filename.into(),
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
        let mut app = App::new("单次扫描", "localhost".into());
        let filename = "FC2-0012345-02-C-LTX.mp4".to_string();
        app.handle_event(AppEvent::FileStart {
            filename: filename.clone(),
        });
        app.handle_event(AppEvent::FileAttributes {
            label: crate::naming::parse(std::path::Path::new(&filename))
                .unwrap()
                .display_label(),
            filename: filename.clone(),
        });
        app.handle_event(AppEvent::FileStage {
            filename,
            stage: Stage::Move,
        });
        let compact = squeezed_text(&mut app, 50, 16);
        for text in ["FC2Part2", "已解码+有字幕", "移动文件"] {
            assert!(compact.contains(text), "{compact}");
        }
    }

    #[test]
    fn test_render_compact_long_filename() {
        let mut app = App::new("单次扫描", "localhost".into()).with_meta(true, 4);
        app.handle_event(AppEvent::RoundStart { total: 4 });
        let filename = format!("ABC-001-{}.mp4", "很长的文件名".repeat(12));
        app.handle_event(AppEvent::FileStart {
            filename: filename.clone(),
        });
        app.handle_event(AppEvent::FileAttributes {
            filename: filename.clone(),
            label: "已解码+有字幕".into(),
        });
        app.handle_event(AppEvent::FileStage {
            filename,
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
                "退出",
            ] {
                assert!(text.contains(label), "{w}x{h} 缺少 {label}: {text}");
            }
        }
    }
    #[test]
    fn test_render_log_scroll_keeps_position() {
        let mut app = App::new("文件监视", "localhost".into());
        for message in ["start", "before", "middle", "end"] {
            app.handle_event(AppEvent::Log {
                level: Level::INFO,
                message: message.into(),
            });
        }
        app.scroll_logs_up();
        app.handle_event(AppEvent::Log {
            level: Level::INFO,
            message: "latest".into(),
        });
        let out = visible_text(&mut app);
        assert!(out.contains("middle"));
        assert!(!out.contains("[INFO]end"));
        app.scroll_logs_bottom();
        assert!(visible_text(&mut app).contains("latest"));
    }
}

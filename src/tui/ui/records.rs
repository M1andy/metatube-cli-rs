//! 状态列表、选中项预览与整页详情。
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Stylize};
use ratatui::text::Line;
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::{
    color, format_duration, panel, phase, split, split_at_width, truncate, App, Screen, Stage,
    Status, TaskState, BG, CYAN, FG, LABEL, RAIL, YELLOW,
};

fn size(bytes: u64) -> String {
    let mut n = bytes as f64;
    for unit in ["B", "KB", "MB", "GB", "TB"] {
        if n < 1000.0 || unit == "TB" {
            return format!("{n:.1} {unit}");
        }
        n /= 1000.;
    }
    unreachable!()
}

pub(super) fn preview(f: &mut Frame, area: Rect, app: &App, status: Status) {
    let rows = app.list(status);
    if rows.is_empty() {
        f.render_widget(format!("暂无{}任务", status.label()).fg(LABEL), area);
        return;
    }
    for (task, rect) in rows.iter().zip(area.rows()) {
        let mut line = Line::from(vec![format!("#{:<5} │ ", task.id).fg(LABEL)]);
        let w = (area.width as usize).saturating_sub(line.width());
        let name = task.filename();
        if let Some(reason) = &task.reason {
            line.push_span(truncate(&name, w / 2).fg(FG));
            line.push_span(" · ".fg(LABEL));
            line.push_span(
                truncate(reason, (area.width as usize).saturating_sub(line.width()))
                    .fg(color(status)),
            );
        } else {
            if w >= 48 {
                line.push_span(format!("{:>9} │ ", size(task.size)).fg(LABEL));
            }
            line.push_span(
                truncate(&name, (area.width as usize).saturating_sub(line.width())).fg(FG),
            );
        }
        f.render_widget(line, rect);
    }
}

fn detail(app: &App, status: Status, task: &TaskState) -> Vec<String> {
    let mut lines = vec![];
    match status {
        Status::Failed | Status::Skipped => lines.push(format!(
            "{}原因  {}",
            status.label(),
            task.reason.as_deref().unwrap_or("未知原因")
        )),
        Status::Running => lines.push(format!(
            "当前阶段  {}",
            task.stage.map(Stage::label).unwrap_or("识别番号")
        )),
        _ => {}
    }
    if let Some(out) = &task.output {
        let label = if app.dry_run {
            "预计输出"
        } else {
            "实际输出"
        };
        lines.push(format!(
            "{} {label}  {}",
            if app.nav.output { "▶" } else { " " },
            out.display()
        ));
    }
    lines.push(format!(
        "{} 输入路径  {}",
        if !app.nav.output || task.output.is_none() {
            "▶"
        } else {
            " "
        },
        task.path.display()
    ));
    lines.push(format!(
        "序号  #{}    文件大小  {}",
        task.id,
        size(task.size)
    ));
    if let Some(attrs) = &task.attributes {
        lines.push(format!("番号  {}    属性  {attrs}", task.number));
    }
    lines
}

fn summary(app: &App) -> Vec<String> {
    let mut lines = vec![phase(app).0];
    if let Some(msg) = &app.fatal {
        lines.push(msg.clone());
    }
    if let Some(r) = &app.last_round {
        lines.push(format!(
            "本轮  {} 成功   {} 失败   {} 跳过",
            r.success, r.failed, r.skipped
        ));
    }
    lines.extend([
        format!("模式  {}    并发  {}", app.mode.label(), app.concurrency),
        format!("服务  {}", app.server_url),
        format!("已用耗时  {}", format_duration(app.elapsed_secs())),
        format!(
            "累计处理  {}    运行  {}    待处理  {}",
            app.done,
            app.running().len(),
            app.list(Status::Pending).len()
        ),
        format!(
            "完成  {}    失败  {}    跳过  {}",
            app.stats.success, app.stats.failed, app.stats.skipped
        ),
    ]);
    if let Some(path) = &app.watch_dir {
        lines.push(format!("监视目录  {}", path.display()));
    }
    if let Some(at) = app.next_schedule {
        lines.push(format!("下次调度  {at}"));
    }
    lines
}

/// 同目录下的长路径优先保留文件名，搜索时让匹配部分进入视口。
fn path_window(path: &str, width: usize, query: &str) -> String {
    if path.width() <= width || width <= 1 {
        return truncate(path, width);
    }
    let mut start = path.len();
    let mut remaining = width - 1;
    for (i, ch) in path.char_indices().rev() {
        let n = ch.width().unwrap_or(0);
        if n > remaining {
            break;
        }
        remaining -= n;
        start = i;
    }
    if !query.is_empty() {
        if let Some(hit) = path.to_ascii_lowercase().find(&query.to_ascii_lowercase()) {
            start = start.min(hit);
        }
    }
    if start == 0 {
        truncate(path, width)
    } else {
        format!("…{}", truncate(&path[start..], width - 1))
    }
}

fn table_line(text: String, query: &str, selected: bool) -> Line<'static> {
    let mut line = Line::default();
    if query.is_empty() {
        line.push_span(text);
    } else {
        let mut last = 0;
        for (i, matched) in text
            .to_ascii_lowercase()
            .match_indices(&query.to_ascii_lowercase())
        {
            line.push_span(text[last..i].to_owned());
            last = i + matched.len();
            line.push_span(
                text[i..last]
                    .to_owned()
                    .fg(BG)
                    .bg(YELLOW)
                    .add_modifier(Modifier::UNDERLINED),
            );
        }
        line.push_span(text[last..].to_owned());
    }
    if selected {
        line.bg(RAIL).fg(YELLOW).bold()
    } else {
        line
    }
}

fn list(f: &mut Frame, area: Rect, app: &mut App, status: Status) {
    let count = app.list(status).len();
    let scope = if app.watch_dir.is_some() {
        "本次监视"
    } else {
        "本轮"
    };
    let title = format!("{} · {scope} · {count} 项", status.label());
    let rect = panel(f, area, &title, true, color(status));
    let width = rect.width as usize;
    let height = rect.height as usize;
    let stacked = width < 46 && height >= 2;
    let stride = if stacked { 2 } else { 1 };
    let heading = height >= 2 * stride;
    app.nav.page = (height / stride)
        .saturating_sub(usize::from(heading))
        .max(1);
    app.nav.fit_selection(count);
    if count == 0 {
        f.render_widget(format!("暂无{}任务", status.label()).fg(LABEL), rect);
        return;
    }
    let mut lines = Vec::new();
    let id_width = app
        .list(status)
        .front()
        .map_or(5, |task| (task.id.to_string().len() + 1).max(5));
    let mut row = |rank: &str,
                   id: &str,
                   number: &str,
                   size: &str,
                   path: &str,
                   selected: bool,
                   heading: bool| {
        let marker = if selected { "▶" } else { " " };
        let pad =
            |s: &str, width: usize| format!("{}{s}", " ".repeat(width.saturating_sub(s.width())));
        let fixed = format!("{marker} {} │ {} │ ", pad(rank, 4), pad(id, id_width));
        let available = width
            .saturating_sub(fixed.width() + if stacked { 0 } else { 22 })
            .clamp(4, 12);
        let num = truncate(number, available);
        let first = format!(
            "{fixed}{num}{}",
            " ".repeat(available.saturating_sub(num.width()))
        );
        let prefix = format!("{} │ ", pad(size, 9));
        let used = prefix.width() + if stacked { 0 } else { first.width() + 3 };
        let path = path_window(path, width.saturating_sub(used), &app.nav.search);
        let second = format!("{prefix}{path}");
        let mut push = |text: String| {
            let text = truncate(&text, width);
            lines.push(if heading {
                Line::from(text).fg(LABEL).bold()
            } else {
                table_line(text, &app.nav.search, selected)
            });
        };
        if stacked {
            push(first);
            push(second);
        } else {
            push(format!("{first} │ {second}"));
        }
    };
    if heading {
        row("排序", "序号", "番号", "文件大小", "文件路径", false, true);
    }
    let rows = app.list(status);
    for (index, task) in rows
        .iter()
        .enumerate()
        .skip(app.nav.first)
        .take(app.nav.page)
    {
        let path = task
            .output
            .as_ref()
            .filter(|out| {
                let query = app.nav.search.to_ascii_lowercase();
                query.is_empty()
                    || out.to_string_lossy().to_ascii_lowercase().contains(&query)
                    || !task
                        .path
                        .to_string_lossy()
                        .to_ascii_lowercase()
                        .contains(&query)
            })
            .unwrap_or(&task.path);
        row(
            &(index + 1).to_string(),
            &format!("#{}", task.id),
            if task.number.is_empty() {
                "—"
            } else {
                &task.number
            },
            &size(task.size),
            &path.to_string_lossy(),
            index == app.nav.selected,
            false,
        );
    }
    f.render_widget(Paragraph::new(lines), rect);
}

pub(super) fn draw(f: &mut Frame, mut body: Rect, app: &mut App) {
    let status = app.nav.status();
    let is_list = app.nav.screen == Screen::List;
    if is_list {
        let height = if body.height < 7 {
            body.height
        } else {
            ((body.height as u32 * 3 + 2) / 5) as u16
        };
        let (above, below) = split(body, height);
        list(f, above, app, status);
        if below.is_empty() {
            return;
        }
        body = below;
    }
    let (title, lines) = if app.nav.screen == Screen::Summary {
        ("队列详情".to_owned(), summary(app))
    } else if let Some(task) = app.selected() {
        (
            format!("{} · #{}", status.label(), task.id),
            detail(app, status, task),
        )
    } else {
        ("选中任务".into(), vec!["暂无任务".into()])
    };
    let rect = panel(f, body, &title, !is_list, LABEL);
    let mut wrapped = Vec::new();
    for text in &lines {
        let mut rest = text.as_str();
        while !rest.is_empty() {
            let (chunk, tail) = split_at_width(rest, rect.width as usize);
            wrapped.push(Line::from(chunk).fg(if text.starts_with('▶') { CYAN } else { FG }));
            rest = tail;
        }
    }
    let len = wrapped.len();
    let mut paragraph = Paragraph::new(wrapped);
    if !is_list {
        app.nav.page = rect.height as usize;
        app.nav.max_scroll = len.saturating_sub(app.nav.page);
        app.nav.scroll = app.nav.scroll.min(app.nav.max_scroll);
        paragraph = paragraph.scroll((app.nav.scroll as u16, 0));
    }
    f.render_widget(paragraph, rect);
}

#[cfg(test)]
mod tests {
    use unicode_width::UnicodeWidthStr;

    use super::path_window;

    #[test]
    fn test_records_path_window_preserves_name_or_search_hit() {
        let path = "D:/library/中文目录/abcdefg/movie-01.mp4";
        assert!(path_window(path, 16, "").ends_with("movie-01.mp4"));
        for q in ["LIB", "文目", "MOVIE"] {
            let text = path_window(path, 12, q);
            assert!(text.width() <= 12);
            assert!(text.to_ascii_lowercase().contains(&q.to_ascii_lowercase()));
        }
    }
}

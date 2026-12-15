/// 全屏 TUI：ratatui + crossterm。
/// 渲染线程独占终端，通过 mpsc 通道消费业务事件；
/// 退出（完成/按键）时恢复终端——alt-screen 整体消失，终端历史零残留。
pub mod app;
pub mod event;
pub mod ui;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::DefaultTerminal;
use tracing::error;

use crate::tui::app::App;
use crate::tui::event::AppEvent;

/// 渲染 tick 间隔（同时也是键盘事件的响应粒度）。
const TICK: Duration = Duration::from_millis(100);

/// 进入 TUI 模式：raw mode + 备用屏幕 + panic 恢复钩子。
/// panic 时先恢复终端再传播，避免终端残留乱码。
pub fn setup() -> std::io::Result<DefaultTerminal> {
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = ratatui::try_restore();
        previous_hook(info);
    }));
    ratatui::try_init()
}

/// TUI 渲染线程主循环。线程返回前恢复终端。
pub fn render_loop(
    mut terminal: DefaultTerminal,
    rx: Receiver<AppEvent>,
    quit_flag: Arc<AtomicBool>,
    mut app: App,
) {
    let mut dirty = true;
    let mut last_second = 0;
    while !app.exit {
        // 在固定帧间隔内连续消费事件，避免按每条日志重绘或饿死键盘输入。
        let deadline = Instant::now() + TICK;
        while !app.exit && Instant::now() < deadline {
            match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(event) => {
                    app.handle_event(event);
                    dirty = true;
                }
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => app.exit = true,
            }
        }
        app.tick = app.tick.wrapping_add(1);

        // 键盘事件（非阻塞扫描，只处理按下）
        while crossterm::event::poll(Duration::ZERO).unwrap_or(false) {
            dirty = true;
            let event = match crossterm::event::read() {
                Ok(ev) => ev,
                Err(e) => {
                    // 终端事件流已损坏（如终端被关闭），无法继续渲染
                    error!("读取键盘事件失败: {}", e);
                    app.exit = true;
                    break;
                }
            };
            let Event::Key(key) = event else {
                continue;
            };
            if key.kind != KeyEventKind::Press {
                continue;
            }

            // 帮助浮层打开时：仅响应关闭浮层，其余按键不透传
            if app.show_help
                && !matches!(key.code, KeyCode::Char('q'))
                && !(key.code == KeyCode::Char('c')
                    && key.modifiers.contains(KeyModifiers::CONTROL))
            {
                if matches!(key.code, KeyCode::Char('?') | KeyCode::Esc) {
                    app.show_help = false;
                }
                continue;
            }

            let quit = matches!(key.code, KeyCode::Char('q') | KeyCode::Esc)
                || (key.code == KeyCode::Char('c')
                    && key.modifiers.contains(KeyModifiers::CONTROL));
            if quit {
                app.exit = true;
                quit_flag.store(true, Ordering::SeqCst);
            } else {
                match key.code {
                    KeyCode::Up => app.scroll_logs_up(),
                    KeyCode::Down => app.scroll_logs_down(),
                    KeyCode::PageUp => app.scroll_logs_page_up(),
                    KeyCode::PageDown => app.scroll_logs_page_down(),
                    KeyCode::Home => app.scroll_logs_top(),
                    KeyCode::End => app.scroll_logs_bottom(),
                    KeyCode::Char('?') => app.show_help = true,
                    _ => {}
                }
            }
        }

        let second = app.elapsed_secs();
        dirty |= app.scanning || !app.tasks.is_empty() || second != last_second;
        if app.exit || !dirty {
            continue;
        }
        last_second = second;
        dirty = false;
        if let Err(e) = terminal.draw(|f| ui::render(&app, f)) {
            error!("TUI 渲染失败: {}", e);
            app.exit = true;
        }
    }
    quit_flag.store(true, Ordering::Relaxed);

    ratatui::restore();
}

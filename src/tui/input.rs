//! 总览与子页共用的导航。业务事件独立于当前页面持续更新。
use std::path::Path;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use super::app::{App, Status, TaskState};

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Panel {
    #[default]
    Queue,
    States,
    Running,
    Logs,
    Recent(Status),
}

pub const PANELS: [Panel; 8] = [
    Panel::Queue,
    Panel::States,
    Panel::Running,
    Panel::Logs,
    Panel::Recent(Status::Pending),
    Panel::Recent(Status::Done),
    Panel::Recent(Status::Failed),
    Panel::Recent(Status::Skipped),
];

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    #[default]
    Overview,
    Summary,
    List,
    Item,
    Logs,
}

#[derive(Default, Debug)]
pub struct Navigation {
    pub screen: Screen,
    pub focus: Panel,
    pub col: usize,
    pub selected: usize,
    pub first: usize,
    pub page: usize,
    pub scroll: usize,
    pub max_scroll: usize,
    pub help_scroll: usize,
    pub horizontal: usize,
    pub max_horizontal: usize,
    pub stride: usize,
    pub search: String,
    pub editing: bool,
    pub backwards: bool,
    pub feedback: Option<String>,
    prefix: bool,
    from_list: bool,
    pub output: bool,
}

impl Navigation {
    pub fn status(&self) -> Status {
        Status::ALL[self.col]
    }

    /// 后台启动或完成任务时，详情跟随同一任务，列表尽量保持光标位置。
    pub fn transition(&mut self, from: Status, index: Option<usize>, to: Status, target: usize) {
        if !matches!(self.screen, Screen::List | Screen::Item) {
            return;
        }
        if self.status() == from {
            if index == Some(self.selected) && self.screen == Screen::Item {
                self.col = to as usize;
                self.selected = target;
                self.output = to == Status::Done;
                self.focus = Panel::States;
                self.scroll = 0;
                self.search.clear();
            } else if index.is_some_and(|i| i < self.selected) {
                self.selected -= 1;
                self.first = self.first.saturating_sub(1);
            }
        } else if self.status() == to
            && target == 0
            && to != Status::Running
            && (self.selected > 0 || self.screen == Screen::Item)
        {
            self.selected += 1;
            self.first += 1;
        }
    }

    fn move_panel(&mut self, delta: isize, tab: bool) {
        if tab && self.focus == Panel::States {
            if let Some(i) = self.col.checked_add_signed(delta).filter(|i| *i < 5) {
                self.col = i;
                return;
            }
        }
        let pos = PANELS
            .iter()
            .position(|p| *p == self.focus)
            .unwrap_or_default();
        self.focus = PANELS[step(pos, delta, PANELS.len(), true)];
        if tab && self.focus == Panel::States {
            self.col = if delta < 0 { 4 } else { 0 };
        }
    }

    fn open_list(&mut self, status: Status) {
        if self.status() != status {
            self.selected = 0;
            self.first = 0;
            self.search.clear();
        }
        self.col = status as usize;
        self.screen = Screen::List;
        self.output = status == Status::Done;
    }

    pub fn fit_selection(&mut self, len: usize) {
        let page = self.page.max(1);
        self.selected = self.selected.min(len.saturating_sub(1));
        let pad = usize::from(page >= 3);
        self.first = self
            .first
            .clamp(
                (self.selected + pad + 1).saturating_sub(page),
                self.selected.saturating_sub(pad),
            )
            .min(len.saturating_sub(page));
    }
}

fn step(pos: usize, delta: isize, len: usize, wrap: bool) -> usize {
    let last = len.saturating_sub(1);
    match delta {
        -1 if wrap && pos == 0 => last,
        1 if wrap && pos >= last => 0,
        _ => pos.saturating_add_signed(delta).min(last),
    }
}

impl App {
    pub fn selected(&self) -> Option<&TaskState> {
        self.list(self.nav.status()).get(self.nav.selected)
    }

    pub fn selected_path(&self) -> Option<&Path> {
        if !matches!(self.nav.screen, Screen::List | Screen::Item) {
            return None;
        }
        let task = self.selected()?;
        Some(if self.nav.output {
            task.output.as_deref().unwrap_or(&task.path)
        } else {
            &task.path
        })
    }

    fn find_next(&mut self, reverse: bool) {
        if self.nav.search.is_empty() {
            return;
        }
        let needle = self.nav.search.to_ascii_lowercase();
        let rows = self.list(self.nav.status());
        let dir = if reverse ^ self.nav.backwards { -1 } else { 1 };
        let mut i = self.nav.selected;
        for _ in 0..rows.len() {
            i = step(i, dir, rows.len(), true);
            let task = &rows[i];
            if format!(
                "#{} {} {} {} {}",
                task.id,
                task.number,
                task.path.display(),
                task.output.as_deref().unwrap_or(Path::new("")).display(),
                task.reason.as_deref().unwrap_or_default()
            )
            .to_ascii_lowercase()
            .contains(&needle)
            {
                self.nav.selected = i;
                return;
            }
        }
        self.nav.feedback = Some("未找到匹配任务".into());
    }

    fn navigate(&mut self, delta: isize, wrap: bool) {
        if self.show_help {
            self.nav.help_scroll =
                step(self.nav.help_scroll, delta, self.nav.max_scroll + 1, false);
            return;
        }
        match self.nav.screen {
            Screen::Overview => self.nav.move_panel(delta, false),
            Screen::List => {
                let len = self.list(self.nav.status()).len();
                self.nav.selected = step(self.nav.selected, delta, len, wrap);
                if !wrap {
                    self.nav.first = self.nav.first.saturating_add_signed(delta);
                }
                self.nav.fit_selection(len);
            }
            Screen::Logs => {
                self.scroll_logs(delta.saturating_neg());
                self.log_scroll_offset = self
                    .log_scroll_offset
                    .min(self.logs.len().saturating_sub(self.nav.page.max(1)));
            }
            _ => self.nav.scroll = step(self.nav.scroll, delta, self.nav.max_scroll + 1, false),
        }
    }

    fn open_panel(&mut self) {
        self.nav.scroll = 0;
        match self.nav.focus {
            Panel::Queue => self.nav.screen = Screen::Summary,
            Panel::Logs => self.nav.screen = Screen::Logs,
            Panel::States => self.nav.open_list(self.nav.status()),
            Panel::Running => self.nav.open_list(Status::Running),
            Panel::Recent(s) => self.nav.open_list(s),
        }
    }

    fn back(&mut self) {
        if self.nav.screen == Screen::Item && self.nav.from_list {
            self.nav.screen = Screen::List;
        } else {
            self.nav.screen = Screen::Overview;
            self.nav.search.clear();
        }
        self.nav.horizontal = 0;
        self.nav.scroll = 0;
    }

    pub fn handle_key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release
            || key
                .modifiers
                .intersects(KeyModifiers::ALT | KeyModifiers::SUPER)
        {
            return;
        }
        let press = key.kind == KeyEventKind::Press;
        let mut code = key.code;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let gg = std::mem::take(&mut self.nav.prefix);
        self.nav.feedback = None;
        if self.nav.editing {
            match code {
                KeyCode::Esc => {
                    self.nav.editing = false;
                    self.nav.search.clear();
                }
                KeyCode::Enter => {
                    self.nav.editing = false;
                    self.find_next(false);
                }
                KeyCode::Backspace => {
                    self.nav.search.pop();
                }
                KeyCode::Char('u' | 'U') if ctrl => self.nav.search.clear(),
                KeyCode::Char(c) if !ctrl => self.nav.search.push(c),
                _ => {}
            }
            return;
        }
        if ctrl {
            match code {
                KeyCode::Char('c' | 'C')
                    if press && !self.show_help && self.nav.screen == Screen::Overview =>
                {
                    self.exit = true;
                    return;
                }
                KeyCode::Char('d' | 'D') if self.nav.screen == Screen::List => {
                    code = KeyCode::PageDown
                }
                KeyCode::Char('u' | 'U' | 'p' | 'P') if self.nav.screen == Screen::List => {
                    code = KeyCode::PageUp
                }
                _ => return,
            }
        }
        let page = if self.nav.screen == Screen::Overview && !self.show_help {
            3
        } else {
            self.nav.page.max(1) as isize
        };
        match code {
            KeyCode::Char('j') | KeyCode::Down => self.navigate(1, true),
            KeyCode::Char('k') | KeyCode::Up => self.navigate(-1, true),
            KeyCode::PageUp => self.navigate(-page, false),
            KeyCode::PageDown => self.navigate(page, false),
            KeyCode::Char('g') if !gg => self.nav.prefix = true,
            KeyCode::Char('g') | KeyCode::Home => self.navigate(isize::MIN, false),
            KeyCode::Char('G') | KeyCode::End => self.navigate(isize::MAX, false),
            KeyCode::Char('?') | KeyCode::F(1) if press => {
                self.show_help = !self.show_help;
                self.nav.help_scroll = 0;
            }
            KeyCode::Esc if self.show_help => self.show_help = false,
            _ if self.show_help => {}
            KeyCode::Left | KeyCode::Right | KeyCode::Char('h' | 'l') => {
                let delta = if matches!(code, KeyCode::Left | KeyCode::Char('h')) {
                    -1
                } else {
                    1
                };
                match self.nav.screen {
                    Screen::Overview if self.nav.focus == Panel::States => {
                        self.nav.col = step(self.nav.col, delta, 5, true);
                    }
                    Screen::List => self.navigate(delta, true),
                    Screen::Logs => {
                        let nav = &mut self.nav;
                        nav.horizontal = match (delta, nav.horizontal) {
                            (-1, 0) => nav.max_horizontal,
                            (1, x) if x >= nav.max_horizontal => 0,
                            _ => nav
                                .horizontal
                                .saturating_add_signed(delta * nav.stride as isize)
                                .min(nav.max_horizontal),
                        };
                    }
                    _ => {}
                }
            }
            _ if !press => {}
            KeyCode::Esc => self.back(),
            KeyCode::Char('q' | 'Q') if self.finished() => self.exit = true,
            KeyCode::Char(c @ '1'..='5') => {
                self.nav.focus = Panel::States;
                self.nav.open_list(Status::ALL[c as usize - '1' as usize]);
            }
            KeyCode::Tab | KeyCode::BackTab => {
                if self.nav.screen == Screen::Overview {
                    let reverse =
                        code == KeyCode::BackTab || key.modifiers.contains(KeyModifiers::SHIFT);
                    self.nav.move_panel(if reverse { -1 } else { 1 }, true);
                } else if self.selected().is_some_and(|t| t.output.is_some()) {
                    self.nav.output = !self.nav.output;
                }
            }
            KeyCode::Enter | KeyCode::Char('z') if self.nav.screen == Screen::Overview => {
                self.open_panel()
            }
            KeyCode::Char('z') => {
                self.nav.from_list = false;
                self.back();
            }
            KeyCode::Enter | KeyCode::Char('i')
                if self.nav.screen == Screen::List && self.selected().is_some() =>
            {
                self.nav.from_list = true;
                self.nav.screen = Screen::Item;
                self.nav.scroll = 0;
            }
            KeyCode::Char('d' | 'D') if !self.running().is_empty() => {
                self.nav.from_list =
                    self.nav.screen == Screen::List && self.nav.status() == Status::Running;
                self.nav.open_list(Status::Running);
                self.nav.screen = Screen::Item;
                self.nav.scroll = 0;
            }
            KeyCode::Char('L') if self.nav.screen == Screen::Overview => {
                self.nav.focus = Panel::Logs;
                self.open_panel();
            }
            KeyCode::Char('/' | '\\') if self.nav.screen == Screen::List => {
                self.nav.editing = true;
                self.nav.backwards = code == KeyCode::Char('\\');
                self.nav.search.clear();
            }
            KeyCode::Char('n' | 'N') if self.nav.screen == Screen::List => {
                self.find_next(code == KeyCode::Char('N'))
            }
            KeyCode::Char('y' | 'o') => {
                if let Some(path) = self.selected_path() {
                    let result = if code == KeyCode::Char('y') {
                        super::desktop::copy(path)
                    } else {
                        super::desktop::locate(path)
                    };
                    self.nav.feedback = Some(result.unwrap_or_else(|e| format!("操作失败 {e}")));
                }
            }
            KeyCode::Char('r' | 'R') => self.nav.feedback = Some("已刷新".into()),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
    use tracing::Level;

    use super::{Panel, Screen};
    use crate::config::RunMode;
    use crate::tui::app::{App, Status};
    use crate::tui::event::{AppEvent, FileStatus, Stage};

    fn app() -> App {
        let mut app = App::new(RunMode::Once, "server".into());
        app.handle_event(AppEvent::round(32));
        app.nav.page = 6;
        app
    }

    fn key(app: &mut App, code: KeyCode) {
        app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    fn ctrl(app: &mut App, c: char) {
        app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL));
    }

    fn keys(app: &mut App, text: &str) {
        for c in text.chars() {
            key(app, KeyCode::Char(c));
        }
    }

    #[test]
    fn test_input_overview_focus_and_return() {
        let mut app = app();
        keys(&mut app, "k");
        assert_eq!(app.nav.focus, Panel::Recent(Status::Skipped));
        keys(&mut app, "jjh");
        assert_eq!(app.nav.focus, Panel::States);
        assert_eq!(app.nav.status(), Status::Skipped);
        key(&mut app, KeyCode::Right);
        assert_eq!(app.nav.status(), Status::Pending);
        key(&mut app, KeyCode::Tab);
        assert_eq!(app.nav.status(), Status::Running);
        key(&mut app, KeyCode::BackTab);
        key(&mut app, KeyCode::Enter);
        assert_eq!(app.nav.screen, Screen::List);
        keys(&mut app, "ji");
        assert_eq!(app.nav.screen, Screen::Item);
        key(&mut app, KeyCode::Esc);
        assert_eq!(app.nav.screen, Screen::List);
        assert_eq!(app.nav.selected, 1);
        keys(&mut app, "z");
        assert_eq!(app.nav.screen, Screen::Overview);
        keys(&mut app, "z");
        assert_eq!(app.nav.screen, Screen::List);
        for (i, s) in Status::ALL.into_iter().enumerate() {
            keys(&mut app, &(i + 1).to_string());
            assert_eq!(app.nav.status(), s);
        }
    }

    #[test]
    fn test_input_list_pages_prefix_and_search() {
        let mut app = app();
        keys(&mut app, "1k");
        assert_eq!(app.nav.selected, 31);
        key(&mut app, KeyCode::Down);
        assert_eq!(app.nav.selected, 0);
        ctrl(&mut app, 'd');
        assert_eq!(app.nav.selected, 6);
        ctrl(&mut app, 'p');
        assert_eq!(app.nav.selected, 0);
        keys(&mut app, "Gg");
        assert_eq!(app.nav.selected, 31);
        keys(&mut app, "g");
        assert_eq!(app.nav.selected, 0);
        keys(&mut app, "/FILE2");
        key(&mut app, KeyCode::Enter);
        assert_eq!(app.nav.selected, 2);
        keys(&mut app, "n");
        assert_eq!(app.nav.selected, 20);
        keys(&mut app, "N");
        assert_eq!(app.nav.selected, 2);
        keys(&mut app, "\\file2");
        key(&mut app, KeyCode::Enter);
        assert_eq!(app.nav.selected, 29);
        keys(&mut app, "/q");
        key(&mut app, KeyCode::Esc);
        assert!(!app.exit && app.nav.search.is_empty());
    }

    #[test]
    fn test_input_interruption_and_help_are_scoped() {
        let mut app = app();
        keys(&mut app, "qQ");
        key(&mut app, KeyCode::Esc);
        key(&mut app, KeyCode::F(1));
        keys(&mut app, "3j");
        ctrl(&mut app, 'c');
        assert!(app.show_help && !app.exit);
        assert_eq!(app.nav.screen, Screen::Overview);
        keys(&mut app, "?3");
        ctrl(&mut app, 'c');
        assert!(!app.exit);
        key(&mut app, KeyCode::Esc);
        let mut release = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        release.kind = KeyEventKind::Release;
        app.handle_key(release);
        assert!(!app.exit);
        ctrl(&mut app, 'c');
        assert!(app.exit);
        for mode in [RunMode::Once, RunMode::Cron] {
            let mut app = App::new(mode.clone(), "srv".into());
            app.handle_event(AppEvent::RoundDone {
                success: 0,
                skipped: 0,
                failed: 0,
                interrupted: false,
            });
            keys(&mut app, "Q");
            assert_eq!(app.exit, mode == RunMode::Once);
        }
    }

    #[test]
    fn test_input_detail_tracks_paths_through_concurrent_results() {
        let mut app = app();
        app.handle_event(AppEvent::RoundStart {
            files: vec![("a/video.mp4".into(), 11), ("b/video.mp4".into(), 22)],
        });
        keys(&mut app, "1ji");
        for path in ["a/video.mp4", "b/video.mp4"] {
            app.handle_event(AppEvent::FileStart {
                path: path.into(),
                size: 0,
            });
        }
        app.handle_event(AppEvent::FileStage {
            path: "b/video.mp4".into(),
            stage: Stage::Move,
        });
        assert_eq!(app.nav.status(), Status::Running);
        assert_eq!(app.selected().unwrap().stage, Some(Stage::Move));
        assert_eq!(app.running()[0].stage, None);
        for (path, out) in [("b/video.mp4", "out/b.mp4"), ("a/video.mp4", "out/a.mp4")] {
            app.handle_event(AppEvent::FileDone {
                path: path.into(),
                output: Some(out.into()),
                status: FileStatus::Success,
                reason: None,
            });
        }
        assert_eq!(app.nav.status(), Status::Done);
        assert_eq!(app.selected().unwrap().id, 2);
        assert_eq!(app.selected().unwrap().size, 22);
        assert_eq!(app.selected_path().unwrap().to_str(), Some("out/b.mp4"));
        key(&mut app, KeyCode::Tab);
        assert_eq!(app.selected_path().unwrap().to_str(), Some("b/video.mp4"));
    }

    #[test]
    fn test_input_log_navigation_anchors_and_follows() {
        let mut app = app();
        for i in 0..20 {
            app.handle_event(AppEvent::Log {
                level: Level::INFO,
                message: i.to_string(),
            });
        }
        keys(&mut app, "Lgg");
        assert_eq!(app.log_scroll_offset, 14);
        key(&mut app, KeyCode::PageDown);
        assert_eq!(app.log_scroll_offset, 8);
        app.handle_event(AppEvent::Log {
            level: Level::INFO,
            message: "new".into(),
        });
        assert_eq!(app.log_scroll_offset, 9);
        keys(&mut app, "G");
        assert_eq!(app.log_scroll_offset, 0);
    }
}

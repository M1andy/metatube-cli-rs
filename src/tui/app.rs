/// TUI 应用状态机：消费 `AppEvent`，维护渲染所需的全部状态。
/// 不含任何渲染逻辑，便于单元测试。
use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::Instant;

use chrono::{DateTime, Local};
use tracing::Level;

use super::event::{AppEvent, FileStatus, Stage};
use super::input::Navigation;
use crate::config::RunMode;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Pending,
    Running,
    Done,
    Failed,
    Skipped,
}

impl Status {
    pub const ALL: [Self; 5] = [
        Self::Pending,
        Self::Running,
        Self::Done,
        Self::Failed,
        Self::Skipped,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => "待处理",
            Self::Running => "运行",
            Self::Done => "完成",
            Self::Failed => "失败",
            Self::Skipped => "跳过",
        }
    }
}

/// 日志环形缓冲容量。
const LOG_BUFFER_MAX: usize = 500;

/// 监视模式常驻运行，每种结果只保留最近的 500 条，计数不截断。
const WATCH_HISTORY_MAX: usize = 500;

/// 盲文 spinner 帧（非 ASCII）。
pub const SPINNER_FRAMES: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

#[derive(Debug, Clone, Default)]
pub struct TaskState {
    pub id: usize,
    pub path: PathBuf,
    pub size: u64,
    pub number: String,
    pub attributes: Option<String>,
    pub stage: Option<Stage>,
    pub output: Option<PathBuf>,
    pub reason: Option<String>,
}

impl TaskState {
    pub fn filename(&self) -> std::borrow::Cow<'_, str> {
        self.path.file_name().unwrap_or_default().to_string_lossy()
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    pub success: u32,
    pub skipped: u32,
    pub failed: u32,
}

#[derive(Debug)]
pub struct RoundSummary {
    pub success: u32,
    pub skipped: u32,
    pub failed: u32,
    /// 用户中途退出导致的中断结束。
    pub interrupted: bool,
}

#[derive(Debug)]
pub struct LogLine {
    pub time: String,
    pub level: Level,
    pub message: String,
}

#[derive(Debug)]
pub struct App {
    pub mode: RunMode,
    pub server_url: String,
    /// 预览模式（dry-run），头部显示醒目徽章。
    pub dry_run: bool,
    /// 并发处理数。
    pub concurrency: usize,
    /// 是否正在扫描目录。
    pub scanning: bool,
    pub scan_dirs: usize,
    /// 当前轮进度。
    pub total: usize,
    pub done: usize,
    pub round_started_at: Option<Instant>,
    pub round_active: bool,
    rows: [VecDeque<TaskState>; 5],
    next_id: usize,
    pub stats: Stats,
    pub last_round: Option<RoundSummary>,
    pub nav: Navigation,
    pub mono: bool,
    /// 业务致命错误，进度区优先展示。
    pub fatal: Option<String>,
    pub next_schedule: Option<DateTime<Local>>,
    pub watch_dir: Option<PathBuf>,
    pub logs: VecDeque<LogLine>,
    /// 日志视图距底部的行数偏移（0 = 跟随最新）。
    pub log_scroll_offset: usize,
    /// 帮助浮层开关。
    pub show_help: bool,
    /// 渲染 tick，驱动 spinner 动画。
    pub tick: usize,
    /// 会话启动时刻，用于展示运行时长。
    pub started_at: Instant,
    pub exit: bool,
}

impl App {
    pub fn new(mode: RunMode, server_url: String) -> Self {
        Self {
            mode,
            server_url,
            dry_run: false,
            concurrency: 4,
            scanning: false,
            scan_dirs: 0,
            total: 0,
            done: 0,
            round_started_at: None,
            round_active: false,
            rows: Default::default(),
            next_id: 1,
            nav: Navigation::default(),
            mono: std::env::var_os("NO_COLOR").is_some(),
            stats: Stats::default(),
            last_round: None,
            fatal: None,
            next_schedule: None,
            watch_dir: None,
            logs: VecDeque::new(),
            log_scroll_offset: 0,
            show_help: false,
            tick: 0,
            started_at: Instant::now(),
            exit: false,
        }
    }

    /// 附加展示元信息（dry-run / 并发数）。
    pub fn with_meta(mut self, dry_run: bool, concurrency: usize) -> Self {
        self.dry_run = dry_run;
        self.concurrency = concurrency;
        self
    }

    pub fn list(&self, status: Status) -> &VecDeque<TaskState> {
        &self.rows[status as usize]
    }

    pub fn running(&self) -> &VecDeque<TaskState> {
        self.list(Status::Running)
    }

    pub fn finished(&self) -> bool {
        self.fatal.is_some() || (self.mode == RunMode::Once && self.last_round.is_some())
    }

    fn new_task(&mut self, path: PathBuf, size: u64) -> TaskState {
        let id = self.next_id;
        self.next_id += 1;
        TaskState {
            id,
            path,
            size,
            ..TaskState::default()
        }
    }

    pub fn handle_event(&mut self, event: AppEvent) {
        match event {
            AppEvent::ScanStart => {
                self.last_round = None;
                self.next_schedule = None;
                self.done = 0;
                self.total = 0;
                self.stats = Stats::default();
                self.rows = Default::default();
                self.nav = Navigation::default();
                self.round_started_at = None;
                self.scanning = true;
                self.scan_dirs = 0;
            }
            AppEvent::ScanProgress { dirs } => {
                self.scan_dirs = dirs;
            }
            AppEvent::ScanDone => {
                self.scanning = false;
            }
            AppEvent::RoundStart { files } => {
                self.total = files.len();
                self.done = 0;
                self.round_started_at = Some(Instant::now());
                self.round_active = true;
                self.rows = Default::default();
                self.next_id = 1;
                for (path, size) in files {
                    let task = self.new_task(path, size);
                    self.rows[Status::Pending as usize].push_back(task);
                }
                self.stats = Stats::default();
                self.last_round = None;
            }
            AppEvent::FileStart { path, size } => {
                // 扫描任务按入队顺序启动，监视任务则直接进入运行栏。
                let pending = &mut self.rows[Status::Pending as usize];
                let index = pending.iter().position(|t| t.path == path);
                let task = index
                    .and_then(|i| pending.remove(i))
                    .unwrap_or_else(|| self.new_task(path, size));
                let target = self.running().len();
                self.rows[Status::Running as usize].push_back(task);
                self.nav
                    .transition(Status::Pending, index, Status::Running, target);
            }
            AppEvent::FileAttributes {
                path,
                label,
                number,
            } => {
                if let Some(task) = self.rows[Status::Running as usize]
                    .iter_mut()
                    .find(|t| t.path == path)
                {
                    task.attributes = Some(label);
                    task.number = number;
                }
            }
            AppEvent::FileStage { path, stage } => {
                if let Some(task) = self.rows[Status::Running as usize]
                    .iter_mut()
                    .find(|t| t.path == path)
                {
                    task.stage = Some(stage);
                }
            }
            AppEvent::FileDone {
                path,
                status,
                reason,
                output,
            } => {
                let running = &mut self.rows[Status::Running as usize];
                let index = running.iter().position(|t| t.path == path);
                let mut task = index
                    .and_then(|i| running.remove(i))
                    .unwrap_or_else(|| self.new_task(path, 0));
                task.output = output;
                task.reason = reason;
                self.done += 1;
                let status = match status {
                    FileStatus::Success => {
                        self.stats.success += 1;
                        Status::Done
                    }
                    FileStatus::Skipped => {
                        self.stats.skipped += 1;
                        Status::Skipped
                    }
                    FileStatus::Failed => {
                        self.stats.failed += 1;
                        Status::Failed
                    }
                };
                let history = &mut self.rows[status as usize];
                history.push_front(task);
                if self.mode == RunMode::Watch {
                    history.truncate(WATCH_HISTORY_MAX);
                }
                self.nav.transition(Status::Running, index, status, 0);
            }
            AppEvent::RoundDone {
                success,
                skipped,
                failed,
                interrupted,
            } => {
                self.round_active = false;
                self.rows[Status::Running as usize].clear();
                self.stats = Stats {
                    success,
                    skipped,
                    failed,
                };
                self.done = success as usize + skipped as usize + failed as usize;
                self.last_round = Some(RoundSummary {
                    success,
                    skipped,
                    failed,
                    interrupted,
                });
            }
            AppEvent::NextSchedule { at } => {
                self.next_schedule = Some(at);
            }
            AppEvent::WatchReady { path } => {
                self.watch_dir = Some(path);
            }
            AppEvent::Fatal { message } => {
                self.fatal = Some(message);
            }
            AppEvent::Log { level, message } => {
                self.logs.push_back(LogLine {
                    time: Local::now().format("%H:%M:%S").to_string(),
                    level,
                    message,
                });
                if self.logs.len() > LOG_BUFFER_MAX {
                    self.logs.pop_front();
                }
                if self.log_scroll_offset > 0 {
                    self.log_scroll_offset = (self.log_scroll_offset + 1).min(self.logs.len() - 1);
                }
            }
            AppEvent::Shutdown => {
                self.exit = true;
            }
        }
    }

    /// 当前 spinner 字符。
    pub fn spinner_frame(&self) -> &'static str {
        SPINNER_FRAMES[self.tick % SPINNER_FRAMES.len()]
    }

    /// 基于已完成进度与耗时估算剩余时间；无进度时返回 None。
    pub fn eta_secs(&self) -> Option<u64> {
        let started = self.round_started_at?;
        if self.done == 0 || self.total <= self.done {
            return None;
        }
        let elapsed = started.elapsed().as_secs_f64();
        let per_item = elapsed / self.done as f64;
        let remaining = (self.total - self.done) as f64 * per_item;
        Some(remaining.round() as u64)
    }

    /// watch 模式没有轮次概念：有活动任务即视为处理中。
    pub fn watch_processing(&self) -> bool {
        !self.round_active && !self.scanning && !self.running().is_empty()
    }

    /// 会话运行时长（秒）。
    pub fn elapsed_secs(&self) -> u64 {
        self.started_at.elapsed().as_secs()
    }

    pub fn scroll_logs(&mut self, delta: isize) {
        self.log_scroll_offset = self
            .log_scroll_offset
            .saturating_add_signed(delta)
            .min(self.logs.len().saturating_sub(1));
    }
}

#[cfg(test)]
impl AppEvent {
    pub fn round(total: usize) -> Self {
        Self::RoundStart {
            files: (0..total)
                .map(|i| (format!("file{i}.mp4").into(), 0))
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use chrono::Local;
    use tracing::Level;

    use super::{App, Stats, Status, LOG_BUFFER_MAX, SPINNER_FRAMES, WATCH_HISTORY_MAX};
    use crate::config::RunMode;
    use crate::tui::event::{AppEvent, FileStatus, Stage};

    fn app() -> App {
        App::new(RunMode::Once, "http://localhost:8080".into())
    }

    #[test]
    fn test_app_round_summary_restores_counts_after_missing_events() {
        let mut app = app();
        app.handle_event(AppEvent::round(5));
        app.handle_event(AppEvent::RoundDone {
            success: 2,
            skipped: 1,
            failed: 1,
            interrupted: true,
        });
        assert_eq!(app.done, 4);
        assert_eq!(
            app.stats,
            Stats {
                success: 2,
                skipped: 1,
                failed: 1
            }
        );
        app.handle_event(AppEvent::ScanStart);
        assert!(app.last_round.is_none());
    }

    #[test]
    fn test_scan_lifecycle() {
        let mut app = app();
        app.handle_event(AppEvent::ScanStart);
        assert!(app.scanning);
        app.handle_event(AppEvent::ScanProgress { dirs: 5 });
        assert_eq!(app.scan_dirs, 5);
        app.handle_event(AppEvent::ScanDone);
        assert!(!app.scanning);
    }

    #[test]
    fn test_round_resets_state() {
        let mut app = app();
        app.handle_event(AppEvent::round(10));
        app.handle_event(AppEvent::FileStart {
            path: "a.mp4".into(),
            size: 0,
        });
        app.handle_event(AppEvent::FileDone {
            path: "a.mp4".into(),
            output: None,
            status: FileStatus::Skipped,
            reason: None,
        });
        assert_eq!(app.done, 1);
        assert_eq!(app.stats.skipped, 1);

        // 新一轮应清零
        app.handle_event(AppEvent::round(4));
        assert_eq!(app.total, 4);
        assert_eq!(app.done, 0);
        assert!(app.running().is_empty());
        assert_eq!(app.stats, Stats::default());
        assert!(app.round_active);
    }

    #[test]
    fn test_task_lifecycle_and_stats() {
        let mut app = app();
        app.handle_event(AppEvent::round(3));
        app.handle_event(AppEvent::FileStart {
            path: "SSIS-001.mp4".into(),
            size: 0,
        });
        assert_eq!(app.running().len(), 1);
        assert!(app.running()[0].stage.is_none());

        app.handle_event(AppEvent::FileStage {
            path: "SSIS-001.mp4".into(),

            stage: Stage::Search,
        });
        assert_eq!(app.running()[0].stage, Some(Stage::Search));

        app.handle_event(AppEvent::FileStage {
            path: "SSIS-001.mp4".into(),

            stage: Stage::Move,
        });
        assert_eq!(app.running()[0].stage, Some(Stage::Move));

        app.handle_event(AppEvent::FileDone {
            path: "SSIS-001.mp4".into(),
            output: None,
            status: FileStatus::Success,
            reason: None,
        });
        assert!(app.running().is_empty());
        assert_eq!(app.done, 1);
        assert_eq!(app.stats.success, 1);

        // 未知文件的 stage 事件不应插入新任务
        app.handle_event(AppEvent::FileStage {
            path: "ghost.mp4".into(),

            stage: Stage::Detail,
        });
        assert!(app.running().is_empty());
    }

    #[test]
    fn test_failed_status_counts() {
        let mut app = app();
        app.handle_event(AppEvent::round(1));
        app.handle_event(AppEvent::FileStart {
            path: "bad.mp4".into(),
            size: 0,
        });
        app.handle_event(AppEvent::FileDone {
            path: "bad.mp4".into(),
            output: None,
            status: FileStatus::Failed,
            reason: Some("网络超时".into()),
        });
        assert_eq!(app.stats.failed, 1);
        assert_eq!(app.done, 1);
        assert_eq!(app.list(Status::Failed).len(), 1);
        assert_eq!(app.list(Status::Failed)[0].filename(), "bad.mp4");
        assert_eq!(
            app.list(Status::Failed)[0].reason.as_deref(),
            Some("网络超时")
        );
    }

    #[test]
    fn test_round_done_summary() {
        let mut app = app();
        app.handle_event(AppEvent::round(2));
        assert!(app.round_active);
        app.handle_event(AppEvent::RoundDone {
            success: 1,
            skipped: 1,
            failed: 0,
            interrupted: false,
        });
        assert!(!app.round_active);
        let r = app.last_round.as_ref().unwrap();
        assert_eq!((r.success, r.skipped, r.failed), (1, 1, 0));
        assert!(!r.interrupted);
    }

    #[test]
    fn test_log_ring_buffer_cap() {
        let mut app = app();
        for i in 0..(LOG_BUFFER_MAX + 100) {
            app.handle_event(AppEvent::Log {
                level: Level::INFO,
                message: format!("msg-{i}"),
            });
        }
        assert_eq!(app.logs.len(), LOG_BUFFER_MAX);
        assert_eq!(app.logs.front().unwrap().message, "msg-100");
        assert_eq!(
            app.logs.back().unwrap().message,
            format!("msg-{}", LOG_BUFFER_MAX + 99)
        );
    }

    #[test]
    fn test_log_scroll_bounds() {
        let mut app = app();
        for i in 0..10 {
            app.handle_event(AppEvent::Log {
                level: Level::INFO,
                message: format!("m{i}"),
            });
        }
        assert_eq!(app.log_scroll_offset, 0);
        for _ in 0..20 {
            app.scroll_logs(1);
        }
        // 最大只能滚到第一条
        assert_eq!(app.log_scroll_offset, 9);
        for _ in 0..20 {
            app.scroll_logs(-1);
        }
        assert_eq!(app.log_scroll_offset, 0);
    }

    #[test]
    fn test_shutdown_sets_exit() {
        let mut app = app();
        assert!(!app.exit);
        app.handle_event(AppEvent::Shutdown);
        assert!(app.exit);
    }

    #[test]
    fn test_spinner_frames_cycle() {
        let mut app = app();
        let first = app.spinner_frame();
        for _ in 0..SPINNER_FRAMES.len() {
            app.tick += 1;
        }
        assert_eq!(app.spinner_frame(), first);
        assert_ne!(app.spinner_frame(), SPINNER_FRAMES[1]);
    }

    #[test]
    fn test_eta_requires_progress() {
        let mut app = app();
        assert_eq!(app.eta_secs(), None);

        app.handle_event(AppEvent::round(10));
        assert_eq!(app.eta_secs(), None); // done == 0

        app.handle_event(AppEvent::FileDone {
            path: "x.mp4".into(),
            output: None,
            status: FileStatus::Skipped,
            reason: None,
        });
        assert!(app.eta_secs().is_some());

        // 全部完成后不再估算
        for i in 0..9 {
            app.handle_event(AppEvent::FileDone {
                path: format!("f{i}.mp4").into(),
                output: None,
                status: FileStatus::Skipped,
                reason: None,
            });
        }
        assert_eq!(app.eta_secs(), None);
    }

    #[test]
    fn test_watch_ready_and_next_schedule() {
        let mut app = App::new(RunMode::Watch, "srv".into());
        app.handle_event(AppEvent::WatchReady {
            path: PathBuf::from("D:/videos"),
        });
        assert_eq!(app.watch_dir, Some(PathBuf::from("D:/videos")));

        let at = Local::now();
        app.handle_event(AppEvent::NextSchedule { at });
        assert_eq!(app.next_schedule, Some(at));
    }

    #[test]
    fn test_file_done_removes_first_matching_task_only() {
        // 不同目录的同名文件：一次 FileDone 只结束一个任务
        let mut app = app();
        app.handle_event(AppEvent::FileStart {
            path: "a.mp4".into(),
            size: 0,
        });
        app.handle_event(AppEvent::FileStart {
            path: "a.mp4".into(),
            size: 0,
        });
        app.handle_event(AppEvent::FileDone {
            path: "a.mp4".into(),
            output: None,
            status: FileStatus::Success,
            reason: None,
        });
        assert_eq!(app.running().len(), 1);
        assert_eq!(app.done, 1);
    }

    #[test]
    fn test_app_watch_history_capped() {
        let mut app = App::new(RunMode::Watch, "srv".into());
        for i in 0..WATCH_HISTORY_MAX + 2 {
            app.handle_event(AppEvent::FileDone {
                path: format!("f{i}.mp4").into(),
                output: None,
                status: FileStatus::Failed,
                reason: None,
            });
        }
        let rows = app.list(Status::Failed);
        assert_eq!(rows.len(), WATCH_HISTORY_MAX);
        assert_eq!(rows.back().unwrap().filename(), "f2.mp4");
        assert_eq!(app.stats.failed as usize, WATCH_HISTORY_MAX + 2);
    }

    #[test]
    fn test_round_done_interrupted_clears_tasks() {
        let mut app = app();
        app.handle_event(AppEvent::round(5));
        app.handle_event(AppEvent::FileStart {
            path: "a.mp4".into(),
            size: 0,
        });
        app.handle_event(AppEvent::FileStart {
            path: "b.mp4".into(),
            size: 0,
        });
        app.handle_event(AppEvent::RoundDone {
            success: 1,
            skipped: 0,
            failed: 0,
            interrupted: true,
        });
        assert!(!app.round_active);
        assert!(app.running().is_empty());
        assert!(app.last_round.as_ref().unwrap().interrupted);
    }

    #[test]
    fn test_watch_processing_state() {
        let mut app = App::new(RunMode::Watch, "srv".into());
        assert!(!app.watch_processing());
        app.handle_event(AppEvent::FileStart {
            path: "a.mp4".into(),
            size: 0,
        });
        assert!(app.watch_processing());
        app.handle_event(AppEvent::FileDone {
            path: "a.mp4".into(),
            output: None,
            status: FileStatus::Success,
            reason: None,
        });
        assert!(!app.watch_processing());

        // 轮次进行中不属于 watch 处理态
        app.handle_event(AppEvent::round(2));
        app.handle_event(AppEvent::FileStart {
            path: "b.mp4".into(),
            size: 0,
        });
        assert!(!app.watch_processing());
    }

    #[test]
    fn test_fatal_event_sets_message() {
        let mut app = app();
        assert!(app.fatal.is_none());
        app.handle_event(AppEvent::Fatal {
            message: "无法连接服务器".into(),
        });
        assert_eq!(app.fatal.as_deref(), Some("无法连接服务器"));
    }

    #[test]
    fn test_log_scroll_page_and_top_bottom() {
        let mut app = app();
        for i in 0..30 {
            app.handle_event(AppEvent::Log {
                level: Level::INFO,
                message: format!("m{i}"),
            });
        }
        app.scroll_logs(10);
        assert_eq!(app.log_scroll_offset, 10);
        app.scroll_logs(10);
        assert_eq!(app.log_scroll_offset, 20);
        app.scroll_logs(isize::MAX);
        assert_eq!(app.log_scroll_offset, 29);
        app.scroll_logs(-10);
        assert_eq!(app.log_scroll_offset, 19);
        app.scroll_logs(isize::MIN);
        assert_eq!(app.log_scroll_offset, 0);
    }

    #[test]
    fn test_with_meta_sets_display_fields() {
        let app = App::new(RunMode::Once, "srv".into()).with_meta(true, 8);
        assert!(app.dry_run);
        assert_eq!(app.concurrency, 8);
        assert!(app.elapsed_secs() < 5);
    }
}

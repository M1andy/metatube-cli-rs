use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use chrono::{DateTime, Local, Utc};
use tracing::{error, info};

use crate::config::Config;
use crate::processor;
use crate::tui::event::{AppEvent, Reporter};

pub async fn run_scheduled(
    config: &Config,
    cron_expr: &str,
    reporter: Arc<dyn Reporter>,
    quit_flag: &AtomicBool,
) -> anyhow::Result<()> {
    let schedule = croner::Cron::new(cron_expr).parse()?;

    run_once(config, reporter.clone(), quit_flag).await;

    loop {
        // 串行等待整轮结束再计算下一次触发，自然跳过重叠的时间点。
        let next = schedule.find_next_occurrence(&Utc::now(), false)?;
        let delay = (next - Utc::now()).to_std().unwrap_or_default();
        info!(
            "→ 下次执行: {}",
            next.with_timezone(&Local).format("%Y-%m-%d %H:%M:%S")
        );
        reporter.emit(AppEvent::NextSchedule {
            at: DateTime::<Local>::from(next),
        });
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            _ = processor::wait_for_quit(quit_flag) => break,
            _ = tokio::time::sleep(delay) => run_once(config, reporter.clone(), quit_flag).await,
        }
    }
    Ok(())
}

async fn run_once(config: &Config, reporter: Arc<dyn Reporter>, quit_flag: &AtomicBool) {
    match processor::run(config, reporter, quit_flag).await {
        Ok(()) => info!("✓ 本轮扫描完成"),
        Err(e) => error!("✗ 扫描执行失败，将在下次计划重试: {:#}", e),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn test_cron_parse_valid() {
        let schedule = croner::Cron::new("0 */6 * * *").parse();
        assert!(schedule.is_ok());
    }

    #[test]
    fn test_cron_parse_valid_every_minute() {
        let schedule = croner::Cron::new("* * * * *").parse();
        assert!(schedule.is_ok());
    }

    #[test]
    fn test_cron_parse_valid_daily() {
        let schedule = croner::Cron::new("0 9 * * *").parse();
        assert!(schedule.is_ok());
    }

    #[test]
    fn test_cron_parse_valid_weekly() {
        let schedule = croner::Cron::new("0 9 * * 1").parse();
        assert!(schedule.is_ok());
    }

    #[test]
    fn test_cron_parse_invalid() {
        let schedule = croner::Cron::new("not a cron expression").parse();
        assert!(schedule.is_err());
    }

    #[test]
    fn test_cron_parse_invalid_empty() {
        let schedule = croner::Cron::new("").parse();
        assert!(schedule.is_err());
    }

    #[test]
    fn test_cron_find_next_occurrence_future() {
        let schedule = croner::Cron::new("* * * * *").parse().unwrap();
        let now = chrono::Utc::now();
        let next = schedule.find_next_occurrence(&now, false).unwrap();
        assert!(next > now);
    }
}

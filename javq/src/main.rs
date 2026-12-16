mod config;
mod db;
mod platform;
mod progress;
mod scan;
mod tools;
mod ui;
mod worker;

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};

#[derive(Parser)]
#[command(name = "javq", version, about = "jasna 批量还原队列")]
struct Cli {
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    /// 扫描目录，新增任务并更新待处理文件
    Scan,
    /// 处理队列，在交互终端显示实时面板
    Run(Run),
    /// 当前任务完成后停止
    Stop {
        /// 立即中断当前任务并保留断点
        #[arg(long)]
        now: bool,
    },
    /// 列出队列任务
    List {
        #[arg(long,value_parser=["pending","running","done","failed","skipped"])]
        status: Option<String>,
        #[arg(long,default_value_t=30,value_parser=clap::value_parser!(i64).range(0..))]
        limit: i64,
    },
    /// 重新入队失败或跳过的任务
    Retry {
        #[arg(long, required_unless_present = "id", conflicts_with = "id")]
        all: bool,
        #[arg(long,value_parser=clap::value_parser!(i64).range(1..))]
        id: Option<i64>,
    },
    /// 跳过待处理或失败的任务
    Skip {
        #[arg(long,value_parser=clap::value_parser!(i64).range(1..))]
        id: i64,
    },
    /// 查看日志末尾
    Log {
        #[arg(long,value_parser=clap::value_parser!(i64).range(1..))]
        id: i64,
        #[arg(long, default_value_t = 40)]
        tail: usize,
    },
    /// 显示合并默认值后的配置
    Config,
    /// 检查程序、显卡和扫描目录
    Doctor,
    /// 导出程序、说明和许可证
    Pack {
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long)]
        force: bool,
    },
}

#[derive(Args)]
struct Run {
    /// 仅预览首个待处理任务
    #[arg(long)]
    dry_run: bool,
    /// 限制本次处理次数
    #[arg(long,value_parser=clap::value_parser!(u32).range(1..))]
    max: Option<u32>,
    /// 跳过启动扫描
    #[arg(long)]
    no_scan: bool,
    /// 首次失败后停止
    #[arg(long)]
    fail_fast: bool,
}

fn execute() -> Result<u8> {
    let cli = Cli::parse();
    if let Action::Pack { out, force } = cli.command {
        tools::pack(out, force)?;
        return Ok(0);
    }
    let (cfg, merged) = config::load()?;
    match cli.command {
        Action::Config => {
            let dir = std::env::current_dir()?;
            for (label, name) in [
                ("配置文件", "config.json"),
                ("数据库", "queue.db"),
                ("日志目录", "logs"),
            ] {
                println!("{label}: {}", dir.join(name).display());
            }
            println!("\n有效配置\n{}", serde_json::to_string_pretty(&merged)?);
        }
        Action::Doctor => tools::doctor(&cfg)?,
        Action::Log { id, tail } => println!(
            "{}",
            progress::tail(id, tail).with_context(|| format!("无法读取 logs/{id}.log"))?
        ),
        Action::Scan => scan::Rules::new(&cfg).scan(&cfg, Some(&mut db::open()?))?,
        Action::Run(args) => return worker::run(&mut db::open()?, &cfg, args),
        Action::Stop { now } => db::stop(&mut db::open()?, cfg.queue.heartbeat_stale_sec, now)?,
        Action::List { status, limit } => ui::list(&db::open()?, status, limit)?,
        Action::Retry { id, .. } => db::retry(&db::open()?, id)?,
        Action::Skip { id } => {
            let n = db::open()?.execute(
                "UPDATE jobs SET status='skipped' WHERE id=? AND status IN ('pending','failed')",
                [id],
            )?;
            println!(
                "任务 #{id} {}",
                if n == 1 {
                    "已跳过"
                } else {
                    "不存在或不可跳过"
                }
            );
        }
        Action::Pack { .. } => unreachable!(),
    }
    Ok(0)
}

fn main() -> ExitCode {
    match execute() {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("[错误] {e:#}");
            ExitCode::FAILURE
        }
    }
}

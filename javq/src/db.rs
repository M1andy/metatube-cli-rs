use std::path::PathBuf;
use std::process;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{ensure, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

use crate::platform;

pub fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

pub fn open() -> Result<Connection> {
    let mut db = Connection::open("queue.db")?;
    db.busy_timeout(Duration::from_secs(8))?;
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")?;
    migrate(&mut db)?;
    Ok(db)
}

fn migrate(db: &mut Connection) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(include_str!("schema.sql"))?;
    for (name, kind) in [
        ("stage", "TEXT"),
        ("stage_pct", "REAL"),
        ("stage_timings", "TEXT"),
    ] {
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('jobs') WHERE name=?)",
            [name],
            |row| row.get(0),
        )?;
        if !exists {
            tx.execute_batch(&format!("ALTER TABLE jobs ADD COLUMN {name} {kind}"))?;
        }
    }
    tx.commit()?;
    Ok(())
}

pub fn get(db: &Connection, key: &str) -> rusqlite::Result<String> {
    db.query_row(
        "SELECT COALESCE(value,'') FROM meta WHERE key=?",
        [key],
        |r| r.get(0),
    )
    .optional()
    .map(Option::unwrap_or_default)
}

pub fn set(db: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO meta(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        [key,value],
    )?;
    Ok(())
}

fn owner(db: &Connection, stale: f64) -> Result<Option<u32>> {
    let Ok(pid) = get(db, "worker_pid")?.parse::<u32>() else {
        return Ok(None);
    };
    let Some(current) = platform::identity(pid)? else {
        return Ok(None);
    };
    let token = get(db, "worker_identity")?;
    let alive = if !token.is_empty() {
        token == current
    } else {
        get(db, "worker_heartbeat")?
            .parse::<f64>()
            .is_ok_and(|time| now() - time <= stale)
    };
    Ok(alive.then_some(pid))
}

pub fn clear_child(db: &Connection) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE meta SET value='' WHERE key IN ('jasna_pid','jasna_identity','jasna_command')",
        [],
    )?;
    Ok(())
}

pub fn acquire(db: &mut Connection, stale: f64) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if let Some(pid) = owner(&tx, stale)? {
        anyhow::bail!("已有队列 worker 在运行 (PID {pid})");
    }
    if let Ok(pid) = get(&tx, "jasna_pid")?.parse::<u32>() {
        let token = get(&tx, "jasna_identity")?;
        if let Some(live) = platform::identity(pid)? {
            ensure!(
                !token.is_empty(),
                "旧子进程 PID {pid} 缺少创建时间，无法安全接管"
            );
            if token == live {
                ensure!(pid != process::id(), "旧子进程 PID 指向当前进程");
                platform::terminate_tree(pid, &token)?;
            }
        }
    }
    clear_child(&tx)?;
    tx.execute(
        "UPDATE jobs SET status='pending' WHERE status='running'",
        [],
    )?;
    let pid = process::id();
    set(&tx, "worker_pid", &pid.to_string())?;
    set(
        &tx,
        "worker_identity",
        &platform::identity(pid)?.unwrap_or_default(),
    )?;
    set(&tx, "worker_heartbeat", &now().to_string())?;
    set(&tx, "stop_flag", "")?;
    tx.commit()?;
    Ok(())
}

fn clear_lock(db: &Connection) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE meta SET value=''
         WHERE key IN ('worker_pid','worker_identity','worker_heartbeat','stop_flag')",
        [],
    )?;
    Ok(())
}

pub fn release(db: &mut Connection) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if get(&tx, "worker_pid")? == process::id().to_string() {
        clear_lock(&tx)?;
    }
    tx.commit()?;
    Ok(())
}

pub fn stop(db: &mut Connection, stale: f64, immediate: bool) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if let Some(pid) = owner(&tx, stale)? {
        let immediate = immediate || get(&tx, "stop_flag")? == "now";
        set(&tx, "stop_flag", if immediate { "now" } else { "graceful" })?;
        tx.commit()?;
        println!(
            "已通知 worker (PID {pid}) {}",
            if immediate {
                "立即中断并保留断点"
            } else {
                "完成当前任务后停止"
            }
        );
    } else {
        clear_lock(&tx)?;
        tx.commit()?;
        println!("当前没有运行中的 worker，无需停止");
    }
    Ok(())
}

pub struct Job {
    pub id: i64,
    pub src: PathBuf,
    pub out: Option<PathBuf>,
    pub size: u64,
    pub attempts: u32,
}

pub fn next(db: &Connection) -> rusqlite::Result<Option<Job>> {
    db.query_row(
        "SELECT id,src_path,NULLIF(out_path,''),COALESCE(src_size,0),attempts
         FROM jobs WHERE status='pending' ORDER BY id LIMIT 1",
        [],
        |r| {
            Ok(Job {
                id: r.get(0)?,
                src: r.get::<_, String>(1)?.into(),
                out: r.get::<_, Option<String>>(2)?.map(PathBuf::from),
                size: r.get(3)?,
                attempts: r.get(4)?,
            })
        },
    )
    .optional()
}

#[derive(Default)]
pub struct Summary {
    pub pending: u64,
    pub running: u64,
    pub done: u64,
    pub failed: u64,
    pub skipped: u64,
    pub bytes: f64,
    pub seconds_per_byte: Option<f64>,
    pub upcoming: Vec<(i64, String)>,
    pub failure: Option<(i64, String)>,
}

pub fn summary(db: &Connection) -> Result<Summary> {
    let tx = db.unchecked_transaction()?;
    let mut s = Summary::default();
    {
        let mut stmt =
            tx.prepare("SELECT status,COUNT(*),TOTAL(src_size) FROM jobs GROUP BY status")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let count = row.get(1)?;
            match row.get::<_, String>(0)?.as_str() {
                "done" => s.done = count,
                "failed" => s.failed = count,
                "skipped" => s.skipped = count,
                "running" => s.running = count,
                "pending" => {
                    s.pending = count;
                    s.bytes = row.get(2)?;
                }
                _ => {}
            }
        }
    }
    s.seconds_per_byte = tx.query_row(
        "SELECT TOTAL(finished_at-started_at)/TOTAL(src_size) FROM jobs
         WHERE status='done' AND finished_at>started_at AND src_size>0",
        [],
        |r| r.get(0),
    )?;
    s.upcoming = tx
        .prepare("SELECT id,src_path FROM jobs WHERE status='pending' ORDER BY id LIMIT 3")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    s.failure = tx
        .query_row(
            "SELECT id,src_path FROM jobs WHERE status='failed' ORDER BY id LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    tx.commit()?;
    Ok(s)
}

pub fn retry(db: &Connection, id: Option<i64>) -> Result<()> {
    let n = db.execute(
        "UPDATE jobs SET status='pending',attempts=0,error=NULL,exit_code=NULL,finished_at=NULL
         WHERE (?1 IS NULL OR id=?1) AND status IN ('failed','skipped')",
        params![id],
    )?;
    println!("已重置 {n} 个失败或跳过的任务");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{acquire, get, migrate, next, release, set, stop};
    use rusqlite::Connection;

    #[test]
    fn test_db_legacy_migration_lock_and_recovery() -> anyhow::Result<()> {
        let mut db = Connection::open_in_memory()?;
        let legacy = include_str!("schema.sql")
            .lines()
            .filter(|l| !l.trim().starts_with("stage"))
            .collect::<Vec<_>>()
            .join("\n");
        db.execute_batch(&legacy)?;
        db.execute_batch("INSERT INTO jobs(id,src_path,src_key,out_path,status,attempts) VALUES(89,'A','a','saved','running',2)")?;
        migrate(&mut db)?;
        migrate(&mut db)?;
        set(&db, "jasna_pid", &std::process::id().to_string())?;
        set(&db, "jasna_identity", "old-token")?;
        acquire(&mut db, 60.)?;
        let job = next(&db)?.unwrap();
        assert_eq!((job.id, job.attempts), (89, 2));
        assert_eq!(job.out.unwrap().to_str(), Some("saved"));
        set(&db, "worker_heartbeat", "0")?;
        assert!(acquire(&mut db, 60.).is_err());
        stop(&mut db, 60., true)?;
        assert_eq!(get(&db, "stop_flag")?, "now");
        release(&mut db)?;
        assert_eq!(get(&db, "worker_pid")?, "");
        Ok(())
    }
}

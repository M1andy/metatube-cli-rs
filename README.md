# metatube-cli-rs

从本地视频文件名提取番号，通过 MetaTube 服务查询影片与演员信息，按演员和番号整理视频。支持一次性扫描、定时任务和文件监视。

## 首次运行

准备稳定版 Rust 和可访问的 MetaTube 服务。默认服务地址为 `http://localhost:8080`。先预览归档路径，确认后去掉 `--dry-run` 执行移动。

```sh
cargo build --locked --release
cargo run --locked --release -- --jav-download ./downloads --jav-output ./library --dry-run
```

`--dry-run` 仍会向服务查询元数据。它只预览下载目录中的文件，不会回迁失败文件或写入归档。默认跳过小于 300 MiB 的文件，可用 `--min-size-mb` 调整。

## 配置

在工作目录创建 `config.toml`，或用 `--config <路径>` 指定配置文件，原有的 `--config-path` 也可使用。命令行参数优先于环境变量和配置文件。需要认证时可通过环境变量 `TOKEN` 提供令牌。

```toml
jav_download = "./downloads"
jav_output = "./library"
jav_failed = "./failed"
server_url = "http://localhost:8080"
mode = "once"
min_size_mb = 300
concurrency = 4
actor_name_normalization = true
unknown_actress_dir = "1-未知演员"
```

| 模式 | 用法 | 行为 |
| --- | --- | --- |
| 单次扫描 | `--mode once` | 递归扫描。交互模式保留汇总，按 q 退出 |
| 定时执行 | `--mode cron --cron "0 */6 * * *"` | 启动时执行一次，此后按 UTC 计算下次调度，跳过运行期间错过的时间点 |
| 文件监视 | `--mode watch` | 监视新增和变更，防抖 5 秒，再检查文件大小是否稳定至少 3 秒 |

`concurrency` 设置同时处理的文件数，最小值为 1。扫描和监视会跳过下载目录下的输出和失败子目录。建议三个目录互相独立。

## 归档与失败处理

- 文件路径形如 `library/演员甲,演员乙/ABC-123/ABC-123 - Original-C.mp4`。沿用原文件的 `-C`（有字幕）或 `-UC`（有字幕且无码），未标记的文件保持未标记。保留 `Copy B`、` - Part 1` 等副本和分段，跳过 `Restored` 与旧版修复文件。无演员信息时归入 `1-未知演员`。
- 目标同名文件已经存在时跳过，源文件留在原处。同卷优先使用硬链接后移除源文件，跨卷复制完成并同步后才移除源文件。
- 单次和定时模式把失败视频与 `failed_reason.txt` 放入失败目录。后续正式扫描会尝试回迁可重试文件，同名冲突时保留待重试文件。监视模式记录错误并保留源文件。

## 终端操作

支持 50×16 及以上终端，建议使用 80×24 或更大窗口。按 `?` 查看帮助，`↑` / `↓` 滚动日志，`PgUp` / `PgDn` 翻页，`Home` / `End` 跳到首条或恢复实时跟随。按 `q` 或 `Ctrl+C` 退出。无人值守时可指定 `--no-tui` 输出纯文本日志。

## 开发检查

```sh
cargo fmt -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --release
```

`src/processor.rs` 负责各模式共用的处理流程，`src/archive.rs` 管理文件移动、失败记录和重试。终端状态与绘制分别位于 `src/tui/app.rs` 和 `src/tui/ui.rs`。文件操作回归测试使用独立临时目录，界面测试使用 Ratatui 的 `TestBackend`。

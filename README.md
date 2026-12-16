# metatube-cli-rs

[![CI](https://github.com/M1andy/metatube-cli-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/M1andy/metatube-cli-rs/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/M1andy/metatube-cli-rs)](https://github.com/M1andy/metatube-cli-rs/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

从本地视频文件名提取番号，通过 MetaTube 服务查询影片与演员信息，按演员和番号整理视频。支持一次性扫描、定时任务和文件监视。

## 下载

从 [GitHub Releases](https://github.com/M1andy/metatube-cli-rs/releases) 下载对应平台的文件。每个版本附带 `SHA256SUMS`，可用于核对下载内容。

| 平台 | 整理工具 |
| --- | --- |
| Windows x86_64 | `metatube-cli-rs-windows-x86_64.exe` |
| Linux x86_64 | `metatube-cli-rs-linux-x86_64.tar.gz` |
| macOS Apple Silicon | `metatube-cli-rs-macos-aarch64.tar.gz` |
| macOS Intel | `metatube-cli-rs-macos-x86_64.tar.gz` |

Windows 批量还原队列见 [javq 使用说明](javq/README.md)。它是独立的 Rust 项目，使用原有的 `config.json` 和 `queue.db`。在仓库根目录执行 `cargo build --locked --release --manifest-path javq/Cargo.toml` 构建。

也可以直接下载 `javq-windows-x86_64.zip`。解压后请在队列目录运行 `javq.exe`。

## 首次运行

准备可访问的 MetaTube 服务，默认地址为 `http://localhost:8080`。先预览归档路径，确认后去掉 `--dry-run` 执行移动。使用下载版时，解压或重命名程序后运行以下命令，Windows 下使用 `.\metatube-cli-rs.exe`。

```sh
./metatube-cli-rs --jav-download ./downloads --jav-output ./library --dry-run
```

从源码构建时，安装稳定版 Rust 并在仓库根目录运行以下命令。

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

- 文件路径形如 `library/演员甲,演员乙/ABC-123/ABC-123-C.mp4`。无码使用 `UC` 后缀，无演员信息时归入 `1-未知演员`。
- 目标同名文件已经存在时跳过，源文件留在原处。同卷优先使用硬链接后移除源文件，跨卷复制完成并同步后才移除源文件。
- 单次和定时模式把失败视频与 `failed_reason.txt` 放入失败目录。后续正式扫描会尝试回迁可重试文件，同名冲突时保留待重试文件。监视模式记录错误并保留源文件。

## 终端操作

支持 50×16 及以上终端，建议使用 80×24 或更大窗口。按 `?` 查看帮助，`↑` / `↓` 滚动日志，`PgUp` / `PgDn` 翻页，`Home` / `End` 跳到首条或恢复实时跟随。按 `q` 或 `Ctrl+C` 退出。无人值守时可指定 `--no-tui` 输出纯文本日志。

## 开发检查

```sh
cargo fmt -- --check
cargo clippy --locked --release --all-targets -- -D warnings
cargo build --locked --release
cargo test --locked --release
```

`src/processor.rs` 负责各模式共用的处理流程，`src/archive.rs` 管理文件移动、失败记录和重试。终端状态与绘制分别位于 `src/tui/app.rs` 和 `src/tui/ui.rs`。文件操作回归测试使用独立临时目录，界面测试使用 Ratatui 的 `TestBackend`。

## 贡献与发布

分支推送和拉取请求会触发 [CI](.github/workflows/ci.yml)，检查格式、Clippy、构建和测试。可在对应的 Actions 运行页面下载构建产物，保留 7 天。

推送新标签会触发[发布工作流](.github/workflows/release.yml)。所有平台通过检查后，自动发布二进制文件、校验清单和按 PR 标签分类的发布说明，并附上主线提交记录。详细步骤见[贡献指南](CONTRIBUTING.md)。报告安全问题请参阅[安全报告指南](SECURITY.md)。

## 许可证

`metatube-cli-rs` 和 `javq` 均采用 [MIT 许可证](LICENSE)。

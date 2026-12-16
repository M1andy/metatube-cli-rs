# 参与开发

遇到问题时，请先搜索 [已有 Issue](https://github.com/M1andy/metatube-cli-rs/issues)。报告问题请附操作系统、版本、复现命令和脱敏日志。涉及令牌泄漏或安全漏洞，请参阅[安全报告指南](SECURITY.md)。

## 本地验证

根目录是跨平台整理工具。`javq/` 是独立的 Windows 队列工具。两者分别维护 `Cargo.toml` 和 `Cargo.lock`。请安装稳定版 Rust、rustfmt 和 Clippy，在改动涉及的项目目录运行以下命令。

```sh
cargo fmt -- --check
cargo clippy --locked --release --all-targets -- -D warnings
cargo build --locked --release
cargo test --locked --release
```

文件操作测试请使用独立临时目录和虚构文件。手工验证整理行为时，先在测试目录运行 `--dry-run`。请勿提交个人配置、队列数据库、令牌、日志或媒体文件。

## 提交变更

- 一个 PR 聚焦一个问题，写明可观察到的变化、验证方法和兼容性影响。修复问题时请附回归测试。
- 提交标题使用 Conventional Commits，例如 `fix(watch): 保留尚未写完的文件`。提交标题会出现在发布说明中。
- 维护者可给 PR 添加 `breaking-change`、`enhancement`、`bug`、`documentation` 或 `dependencies` 标签。未分类的 PR 会列入“其他变更”。

## 发布版本

1. 核对主程序的 `Cargo.toml` 版本与计划发布的版本，更新相应的锁文件并提交。仅在队列工具版本变化时更新 `javq/` 的版本和锁文件。
2. 等待目标提交的 CI 通过，再在该提交上创建并推送新标签。例如发布 1.2.3 时运行 `git tag -a v1.2.3 -m "v1.2.3"` 和 `git push origin v1.2.3`。
3. 在 [Release 工作流](https://github.com/M1andy/metatube-cli-rs/actions/workflows/release.yml) 检查结果。每个新标签都会触发发布，请勿推送临时标签。形如 `v1.2.3-rc.1` 或 `1.2.3-beta.1` 的标签会创建预发布版。

工作流会重新构建并测试标签对应的代码，生成 SHA-256 校验清单和发布说明。发布说明包含 GitHub 生成的 PR 分类以及自上一个可达标签以来主线最近 100 条非合并提交。发布任务使用仓库内置的 `GITHUB_TOKEN`，需要 `contents: write` 权限。

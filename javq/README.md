# javq · Windows 还原队列

运行时需要 `javq.exe` 和自行安装的 jasna。升级前先停止旧 worker，把新程序放入原队列目录，保留 `config.json`、`queue.db`、`logs` 和所有断点目录。第一次访问旧库时只补缺少的 stage、stage_pct、stage_timings 列。

**先在 PowerShell 中切换到队列目录。** 配置、数据库、日志和相对路径都以当前工作目录为准。计划任务也要把“起始于”设为该目录，以免创建空队列。

运行 `.\javq.exe config` 生成或检查配置。在 `config.json` 中填写 `jasna.exe` 和 `scan.input_root` 后，运行 `.\javq.exe doctor` 检查目录、程序版本和 GPU。下表用 `javq` 简写 `.\javq.exe`。

| 命令 | 作用 |
|---|---|
| javq scan | 递归入队，跳过已有产物与断点目录 |
| javq run | 先扫描再按 ID 处理，交互终端自动显示面板 |
| javq run --dry-run --no-scan | 只预览首个待处理任务，不启动 jasna |
| javq run --max 1 --fail-fast | 限制处理次数，首次失败后停止 |
| javq stop | 当前任务完成后停止 |
| javq stop --now | 立即请求保存断点并退出 |
| javq list --status pending --limit 30 | 筛选状态或限制行数，支持 pending、running、done、failed、skipped |
| javq skip --id 1 | 跳过待处理或失败任务 |
| javq retry --id 1 或 javq retry --all | 重置失败和跳过的任务，保留已记录的输出路径 |
| javq log --id 1 --tail 40 | 查看清理控制字符后的日志尾部 |
| javq pack [--out ZIP] [--force] | 只导出程序、本文档和 MIT 许可证 |

原 status 命令及 --watch、--json 已移除。run 界面按 D 展开路径与命令，方向键、PageUp、PageDown、Home、End 滚动，R 刷新，Q 做完当前任务后停。Ctrl+C 请求中断，再按一次强制停止。中断退出码为 130，不消耗重试次数。重定向输出时自动使用纯文本，NO_COLOR 可关闭配色。

默认每个任务最多尝试 3 次。非零退出后自动重试。已有输出会跳过，若同时存在断点，请先人工核对输出完整性。修改 jasna 参数或更新外部程序可能让断点失效。

从源码构建需要 Windows、Rust 1.89+ 和 MSVC C++ 工具链。在 javq 源码目录运行 `cargo build --locked --release` 和 `cargo test --locked --release`。生成的程序位于 `target\release\javq.exe`。

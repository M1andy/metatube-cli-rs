# metatube-cli-rs

从本地视频文件名提取番号，通过 MetaTube 服务查询影片与演员信息，按演员和番号整理视频。支持一次性扫描、定时任务和文件监视。

## 首次运行

准备稳定版 Rust 和可访问的 MetaTube 服务。默认服务地址为 `http://localhost:8080`。先预览归档路径，确认后去掉 `--dry-run` 执行移动。

```sh
cargo build --locked --release
cargo run --locked --release -- --jav-download ./downloads --jav-output ./library --dry-run
```

`--dry-run` 只预览下载目录中的文件，不会回迁失败文件或写入归档。普通影片仍需查询服务，FC2 在本地识别。默认不限制视频大小。要沿用原来的 300 MiB 门槛，可设置 `--min-size-mb 300`。

## 配置

在工作目录创建 `config.toml`，或用 `--config <路径>` 指定配置文件，原有的 `--config-path` 也可使用。命令行参数优先于环境变量和配置文件。需要认证时可通过环境变量 `TOKEN` 提供令牌。

```toml
jav_download = "./downloads"
jav_output = "./library"
jav_failed = "./failed"
server_url = "http://localhost:8080"
mode = "once"
min_size_mb = 0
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

## 版本识别与 Jellyfin 命名

下载目录中受支持的视频默认全部入队，包括已命名的 `Original`、`Restored` 和旧版 `_restored` 文件。程序从文件名末尾逐个提取标记，用剩余部分搜索番号。界面和日志显示源文件标注的属性，程序不会检测视频内容。影片详情提供标准番号和演员，API 番号上的 `-C` 或 `-UC` 不会改变本地属性。

| 输入 | 界面和日志 | 归档文件 |
| --- | --- | --- |
| `ABC-123.mp4` | 无标记 | `ABC-123 - Original.mp4` |
| `ABC-123-C.mp4` | 有字幕 | `ABC-123 - Original-C.mp4` |
| `ABC-123-LTX.mp4`、`ABC-123_restored.mp4` | 已解码 | `ABC-123 - Restored.mp4` |
| `ABC-123-UC.mp4`、`ABC-123-C-LTX.mp4`、`ABC-123-C_restored.mp4` | 已解码+有字幕 | `ABC-123 - Restored-C.mp4` |
| `ABC-123-LTX-C Copy B-CD2.mp4` | 已解码+有字幕 | `ABC-123 - Restored-C Copy B - Part 2.mp4` |

字幕和解码标记可以叠加，顺序不限。分段或副本编号有冲突时跳过并保留源文件。例如 `-CD1-Part2` 会被跳过，`-CD1-Part1` 只生成一个 ` - Part 1`。未识别的末尾标记会停止向左提取。

### FC2 本地归档

以 `FC2-`、`FC-2-`、`FC2PPV-`、`FC2-PPV-` 或 `FC2_PPV_` 等格式开头的数字番号统一归档到 `{jav_output}/FC2/FC2-{数字}/`，保留编号前导零。无需搜索影片、查询演员或访问 MetaTube。仅有 FC2 前缀不会设置已解码或有字幕属性。

| 输入 | 归档文件 |
| --- | --- |
| `FC2-0012345-1.mp4` | `FC2-0012345 - Original - Part 1.mp4` |
| `FC2_PPV_0012345_02.mp4` | `FC2-0012345 - Original - Part 2.mp4` |
| `FC2PPV-0012345-C-LTX-1.mp4` | `FC2-0012345 - Restored-C - Part 1.mp4` |
| `FC2-PPV-0012345-2-C_restored.mp4` | `FC2-0012345 - Restored-C - Part 2.mp4` |

FC2 支持用 `-` 或 `_` 连接 1–99 的分段号，也接受 `01` 至 `09`。可使用 `CD`、`Part`、`Disc`、`Disk`、`PT` 等标记。字幕、解码和分段可以交换顺序。字母后缀不会被推断为分段。

分段可单独到达。程序按番号、字幕、解码和副本分组，结合已有归档核对分段。同一组内分段号重复时即使扩展名不同也会跳过并保留源文件。发现缺段或未标分段的文件与分段文件并存时只记录警告，保留原有编号。普通影片继续按演员归档。

### 编译内置规则

`build.rs` 在构建时收集 [输入规则](rules/input)、[本地系列规则](rules/series/fc2.toml) 和 [输出模板](rules/output/jellyfin.toml)，校验后嵌入程序。发布时只需分发可执行文件。运行时不读取 `rules/`。修改、增删规则后执行 `cargo build --locked --release`，再用新程序的 `--dry-run` 检查归档路径。

`rules/series/*.toml` 按文件名顺序匹配，首个命中的系列使用 `series_id` 捕获组生成本地番号。只在编号之后解析标记，每轮优先匹配系列内的 `[[rules]]`，再尝试公共输入规则。系列的 `directory` 指定归档目录，文件名沿用公共模板。将 `enabled` 设为 `false` 后重新编译可恢复普通查询流程。

例如要将 `-XYZ` 也标为已解码，新增 `rules/input/xyz.toml`，写入以下内容。

```toml
[[rules]]
name = "decoded_xyz"
type = "suffix"
values = ["XYZ"]
set = { decoded = true }
```

- `suffix` 接受 `-`、`_`、`.` 分隔符，`suffix_literal` 包含分隔符原文，`regex` 使用带命名组的正则。默认忽略大小写，匹配文件名去掉扩展名后的末尾。
- 规则名必须唯一。`priority` 默认为 0，数值越大越先匹配。同优先级按文件名和文件内声明顺序匹配。默认每次剥离一个后缀，再从头匹配。`consume = false` 表示保留匹配内容并停止提取，`enabled = false` 可禁用一条规则。
- `set` 设置布尔值、文本或非负整数，`capture` 支持 `integer`、`uppercase` 和 `text`。正则中的 `keep` 组指定保留到哪个位置，示例见 [旧版命名规则](rules/input/legacy.toml)。
- `rules/output/` 保留一个 TOML 文件。目录和文件名模板可引用 `{actors}`、`{number}`、`{ext}` 和组件名。布尔组件使用 `true_value`、`false_value`，文本或数字组件使用含 `{value}` 的 `format` 和可选的 `empty`。新增自定义属性后，可添加同名或不同名组件并在模板中引用。

## 归档与失败处理

- 文件路径形如 `library/演员甲,演员乙/ABC-123/ABC-123 - Original-C.mp4`。无演员信息时归入 `1-未知演员`。
- 目标同名文件已经存在时跳过，源文件留在原处。同卷优先使用硬链接后移除源文件，跨卷复制完成并同步后才移除源文件。
- 单次和定时模式把失败视频与 `failed_reason.txt` 放入失败目录。后续正式扫描会尝试回迁可重试文件，同名冲突时保留待重试文件。监视模式记录错误并保留源文件。

## 终端操作

建议使用 80×24 或更大窗口。总览采用 javq 0.6 的暖色主题，粗框和 `▶` 标明焦点。窗口较小时只显示部分栏目，移动焦点即可查看其余内容。设置 `NO_COLOR` 可切换到单色显示，`--no-tui` 或重定向输出时使用纯文本日志。

| 位置 | 操作 |
|---|---|
| 总览 | `j/k` 或上下键切换栏目，状态栏内用 `h/l` 或左右键切换状态。`Tab`、`Shift+Tab` 逐项遍历，`Enter` 展开，`z` 在栏目和总览间切换 |
| 直达 | `1` 待处理、`2` 运行、`3` 完成、`4` 失败、`5` 跳过。`d` 查看运行任务详情，总览按 `L` 打开实时日志 |
| 列表 | `j/k` 或方向键循环选择，`Enter` 或 `i` 查看详情。`/` 正向搜索，`\` 反向搜索，`Enter` 查找，`n/N` 同向或反向重复查找 |
| 路径 | 列表和详情中用 `Tab` 在已记录的输入和输出路径间切换，`y` 复制，`o` 定位文件或打开所在目录。Linux 复制需要 `wl-copy` 或 `xclip` |
| 翻页 | `PgUp/PgDn` 翻页，`gg` 或 `Home` 到顶部，`G` 或 `End` 到底部。列表也支持 `Ctrl+U`、`Ctrl+P` 上翻和 `Ctrl+D` 下翻 |
| 日志 | `j/k` 上下滚动，`h/l` 横向查看长行，`G` 恢复实时跟随 |
| 通用 | `?` 或 `F1` 切换帮助，`r` 重绘，`Esc` 逐层返回。运行时在总览按 `Ctrl+C` 中断，单次扫描结束后按 `q` 退出 |

列表只供查看。单次和定时模式展示本轮扫描，监视模式为完成、失败和跳过各保留最近 500 条记录，状态栏显示累计数量。任务序号在本轮内保持不变，退出后不保存列表。

## 开发检查

```sh
cargo fmt -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --release
```

`src/processor.rs` 负责各模式共用的处理流程，`src/archive.rs` 管理文件移动、失败记录和重试。终端状态、按键和绘制分别位于 `src/tui/app.rs`、`src/tui/input.rs` 和 `src/tui/ui.rs`。文件操作回归测试使用独立临时目录，界面测试使用 Ratatui 的 `TestBackend`。

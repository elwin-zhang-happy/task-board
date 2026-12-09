# tb: Python → Rust 移植说明

原 `skills/lighthouse-task-board/scripts/tb`（Python 3 标准库）已移植为
`crates/tb` 的 `tb` 二进制，现在是 skill 唯一的 CLI 入口。目的是去掉 Python
运行时依赖，同时保持命令、退出码和输出行为不变。

## API 映射

| Python | Rust |
| --- | --- |
| 常量、`Config`、`CFG` | 同名常量、`Config`、`CONFIG: OnceLock` |
| `die()` | `CliError { code, message }` + `main()` |
| `LimitedWriter` | `Out`（按字节限流，不切开 UTF-8） |
| `_NoRedirect` / `OPENER` | `reqwest` client，`redirect(Policy::none())`、`no_proxy()` |
| `env_int()` | `env_int()` |
| `install_deadline()` | `install_deadline()`（watchdog 线程） |
| `audit()` | `audit()` |
| `checked_path()` / `read_text()` / `read_body_arg()` | 同名函数 |
| `validate_base()` / `configured_base()` | 同名函数 |
| `token_candidates()` / `app_data_token_paths()` | 同名函数 |
| `discover()` / `load_config()` | `discover_config()` / `config()` |
| `api_text()` / `api()` / `public_get()` | 同名函数 |
| `_print_http_error()` | `http_error()` |
| `normalize_path()` | `normalize_path()` |
| `CardRef` / `resolve_card()` | `CardRef` / `resolve_card()` |
| `normalize_title()` / `title_score()` / `rank_title_matches()` | 同名函数 |
| `resolve_status()` / `status_label()` | 同名函数 |
| `resolve_label()` / `resolve_project()` | 同名函数 |
| `description_problems()` / `enforce_description()` | 同名函数 |
| `guard_archive()` / `_has_archive_marker()` | `guard_archive()` / `has_archive_marker()` |
| `card_line()` / `print_issue()` / `dump()` | 同名函数 |
| `cmd_*()` | `cmd_*()` |

## 测试映射

原实现没有测试。Rust 侧补了 7 个特征测试（`crates/tb/src/main.rs` 的 `tests`）：

- `normalizes_title_fragments`
- `scores_exact_prefix_substring_and_word_matches`
- `ranks_by_score_then_number`
- `resolves_status_aliases`
- `requires_every_description_section_and_checkbox`
- `detects_nested_archive_markers`
- `normalizes_api_paths`

## 有意差异

1. **运行时**：Python 标准库 → `clap` + `reqwest`（blocking）+ `serde_json`；
   编译后无运行时依赖。`reqwest` 未启用 TLS，因此只支持回环 `http://`，
   `https://` 会被明确拒绝。
2. **可读文件范围**：原为当前目录、skill 目录、`TMPDIR` 和 `/tmp`；Rust 二进制
   不知道 skill 目录，改为当前目录、可执行文件目录、`TMPDIR`/`TEMP`/`TMP` 和系统
   临时目录。`LIGHTHOUSE_TASK_BOARD_ALLOW_ANY_PATH=1` 仍可放行任意路径。
3. **换行**：Rust 在所有平台写 `\n`；Python 在 Windows 管道上写 `\r\n`。
4. **`--json` 键顺序**：`serde_json` 默认按键排序，Python 保留服务端返回顺序；
   JSON 语义相同。
5. **大小写归一**：保留 NFKC 全角/半角归一；用 Unicode lowercase 代替 Python
   `casefold()`，`ß` 等少数折叠规则可能不同。
6. **编号解析**：Python 整数无界，Rust 用 `i64`；超出范围的编号按“找不到”处理。
7. **提示文案**：标题匹配失败提示改用 `tb find`，不再出现 `python3 scripts/tb`。
8. **审计时间戳**：RFC3339（`...Z`）代替 Python 的 `...+00:00`。
9. **帮助文本**：由 clap 生成，与 argparse 不同。

## 保留的怪癖

- `doctor` 在 `/api/meta` 失败时只打印错误，仍以退出码 `0` 结束。
- `comment` 同时给正文和 `--file` 时，`--file` 优先。
- `find --fts` 只有配合 `--full` 才打印总数；普通子串搜索总是打印总数。
- `add` 的重复检查只比较精确标题，且只看未归档卡片。
- 标题片段优先匹配未归档卡片；唯一或前缀分明显更高时才自动解析。
- `move` 仍走 `POST /api/issues/batch`。
- 归档检查递归扫描 JSON body 里的 `archive: true` 和非空 `archived_at`。

## 验证

在仓库内运行过：

```sh
cargo build -p lighthouse-task-board-tb
cargo test -p lighthouse-task-board-tb
cargo clippy -p lighthouse-task-board-tb --all-targets -- -D warnings
cargo fmt -p lighthouse-task-board-tb -- --check
```

另起临时后端（端口 `17899`、临时 SQLite）与原 Python 客户端做差异对比：

- `show --comments`、`ls --limit`、`find`、`config`、建卡校验提示：文本一致
  （忽略 Windows 换行差异）。
- `show --json`：解析后的 JSON 相等。
- 错误路径：缺卡、标题无匹配、归档拦截、重复标题退出码一致。
- 状态流转、评论、编辑、FTS 搜索均通过。

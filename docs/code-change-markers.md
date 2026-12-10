# 代码改动标记

生成日期：2026-12-10
范围：本文只整理需要改代码的点；文档侧修改记录见 §5。
结论：当前没有必须修改的代码。两个代码候选（C1、C2）都需要产品决策，当前建议保持
代码不变、文档已按实际行为对齐。

## 1. 待决策的代码改动

| ID | 代码位置 | 现状 | 可选方案 | 关联文档 | 建议 |
| --- | --- | --- | --- | --- | --- |
| C1 | `crates/tb/src/main.rs:181-186`、`cmd_show` | `tb show` 的 `comments` 默认 `false`，加 `--comments` 才请求评论 | A. 保持现状；B. 默认带评论并增加 `--no-comments` | `SKILL.md`、[desktop-cli.md](desktop-cli.md) §7.1 | A |
| C2 | `src-tauri/src/lib.rs:190-200` | 仅在 `tray_by_id` 存在时拦截关闭；托盘创建失败时关闭窗口会退出 | A. 保持现状；B. 无条件隐藏，并提供无托盘恢复入口 | [features.md](features.md) §1.1、[architecture.md](architecture.md) §3、根 `README.md` | A |

### C1. `tb show` 的评论默认值

**现状**

- `crates/tb/src/main.rs` 的 `Show.comments` 是可选 flag，默认 `false`。
- 文本输出默认只打印卡片；`--comments` 时额外打印评论。
- `--json` 且带 `--comments` 时返回 `{ "issue": ..., "comments": ... }`，否则只返回
  任务对象。

**为什么考虑改**

- `skills/lighthouse-task-board/SKILL.md` 原命令表写“默认连评论”，与代码不一致。
- 目前已按“保持代码”的方向修改了技能文档，因此代码无需改动。

**方案 B（若产品选择改代码）**

1. 把 `Show.comments` 默认值改为 `true`，新增 `--no-comments` 关闭。
2. 明确 `--json` 的输出：默认是否始终返回 `{issue, comments}`；若改变现有形状，
   需要同步 `skills/lighthouse-task-board/contract.md`、[desktop-cli.md](desktop-cli.md)
   与相关测试。
3. 验收：`tb show 12` 默认包含评论；`tb show 12 --no-comments` 不请求评论；
   `tb show 12 --json` 的输出形状与文档一致，并有测试覆盖。

**建议**：采用方案 A。保留代码默认值，技能文档按“按需 `--comments`”表述，避免
改变现有 agent 的输出大小与 JSON 契约。

### C2. 托盘不可用时关闭窗口的行为

**现状**

- `src-tauri/src/lib.rs` 的 `WindowEvent::CloseRequested` 只在
  `app_handle().tray_by_id(TRAY_ID).is_some()` 时 `prevent_close()` 并隐藏窗口。
- 托盘创建失败时没有托盘入口，关闭窗口会正常退出进程。
- 这是有意的防锁死行为：无托盘还隐藏窗口会让用户无法恢复看板。

**为什么考虑改**

- [features.md](features.md) §1.1 原表述为“关闭窗口总是隐藏到托盘”，与实际行为
  不一致。当前已按“托盘可用时”修改文档。

**方案 B（若产品选择改代码）**

1. 关闭窗口时始终 `prevent_close()` 并隐藏，不再依赖托盘是否存在。
2. 必须同时提供无托盘恢复入口，例如：
   - 单实例二次启动时 `show_main_window`（现有 single-instance 回调已经会做）；
   - 明确 `Cmd+Q` / `ExitRequested` 的退出路径；
   - 或在托盘创建失败时给出可见提示。
3. 验收：托盘创建失败后关闭窗口，应用仍在运行；再次启动能聚焦已有窗口；
   用户仍可正常退出；不出现无法恢复的隐藏窗口。

**建议**：采用方案 A。保留“有托盘才隐藏”的防锁死逻辑；文档已限定“托盘可用时”，
并记录图标创建失败时关闭会正常退出。

## 2. 必须改代码

无。

本轮文档优化修正的以下内容，代码侧均已实现，无需改动：

- 持久化 `api-token`、`tb` 的 token/端口发现与 `api_config` IPC；
- worktree 清理策略 `keep:N` / `on_success` / `never`；
- 取消运行时的 4 秒终止宽限与 2 秒强制终止等待；
- `status_def.key`、`board_revision.id`、`default-<tenant_id>` 非 UUID 的例外；
- `--desc-file` / `--file` 的读取路径限制与 `LIGHTHOUSE_TASK_BOARD_ALLOW_ANY_PATH`；
- `board_revision` 只在 API 写事务后自增，运行队列写入不自增；
- 数据模型、SSE 事件、限流/限制数值与 API 错误码。

## 3. 代码-文档同步标记

以下常量/行为在文档中被引用；以后改代码时必须同步更新对应文档，不是现在需要改。

| 代码位置 | 当前值/行为 | 文档 |
| --- | --- | --- |
| `crates/tb/src/main.rs:18` | 端口范围 `17820–17839` | [desktop-cli.md](desktop-cli.md) §7.2、[http-api.md](http-api.md) §1 |
| `crates/tb/src/main.rs:22-26` | 请求 20 秒、硬超时 60 秒、输出 1 MiB | [desktop-cli.md](desktop-cli.md) §7.3 |
| `src-tauri/src/httpd.rs:5-6` | `START_PORT = 17820`，`PORT_END = 17840` | [architecture.md](architecture.md) §3 |
| `crates/backend/src/lib.rs:286` | 请求体上限 1 MiB | [architecture.md](architecture.md) §8、[http-api.md](http-api.md) §2.1 |
| `crates/backend/src/platform/db.rs:34,57` | 5 个连接、`busy_timeout = 5s` | [backend.md](backend.md) §2、[data-model.md](data-model.md) 开头 |
| `crates/backend/src/platform/position.rs:9,12` | 位置步长 1024、最小间距 `1e-3` | [architecture.md](architecture.md) §6、[data-model.md](data-model.md) §4 |
| `crates/backend/src/modules/issues/service.rs:39-43` | 列表默认/上限 2000、批量 200 | [http-api.md](http-api.md) §5.2/§5.9 |
| `crates/backend/src/modules/runs/event_store.rs:33-39` | 批 20 条 / 50ms、单运行 50,000 条 | [backend.md](backend.md) §6.5、[http-api.md](http-api.md) §11 |
| `crates/backend/src/modules/runs/stream.rs:34,37` | SSE 缓冲 1024、心跳 15 秒 | [architecture.md](architecture.md) §5.5、[http-api.md](http-api.md) §12 |
| `src/features/issue/useIssueDraft.ts:15` | 编辑保存防抖 500ms | [features.md](features.md) §2.5、[frontend.md](frontend.md) §8 |
| `src/features/board/SearchBar.vue:24` | 搜索防抖 200ms | [features.md](features.md) §6.5、[frontend.md](frontend.md) §7.4 |
| `src/features/runs/runStore.ts:6,15` | 每运行 2,000 事件、最多跟踪 20 个运行 | [frontend.md](frontend.md) §9.1 |
| `src/shared/boardViews.ts:22` | 看板至少保留 3 列可见 | [features.md](features.md) §6.4、[frontend.md](frontend.md) §6.1 |
| `src-tauri/src/lightweight.rs:21` | 窗口隐藏 15 秒后挂起 WebView | [desktop-cli.md](desktop-cli.md) §3 |
| `src-tauri/src/tray.rs:29` | 托盘计数每 3 秒刷新 | [features.md](features.md) §1.1、[desktop-cli.md](desktop-cli.md) §3 |
| `src-tauri/src/lib.rs:254` | 退出时等待运行收尾最多 6 秒 | [desktop-cli.md](desktop-cli.md) §3 |

## 4. 已核对一致（节选）

- token 持久化、`tb` 的 token/端口发现、`api_config` IPC：
  [http-api.md](http-api.md) §1、[desktop-cli.md](desktop-cli.md) §2–§7。
- 运行状态机：取消 → `cancelled`，超时 → `failed(timeout)`，状态回写条件：
  [architecture.md](architecture.md) §5.4、[features.md](features.md) §7.5–7.7。
- `board_revision` 只在 API 写事务后自增，运行队列不自增：
  [architecture.md](architecture.md) §5.5、[backend.md](backend.md) §3.4。
- worktree 清理策略与终止时序：
  [features.md](features.md) §7.6–7.7、[backend.md](backend.md) §6.3。
- 数据模型 id 例外与迁移清单：
  [data-model.md](data-model.md) §1、§2.9、§6。
- 前端测试文件数量、轮询与缓存常量：
  [frontend.md](frontend.md) §5、§9、§12。

## 5. 已处理的文档项（非代码）

2026-12-10 已完成：

- `SKILL.md`：`tb show` 说明改为“加 `--comments` 同时取评论”。
- [features.md](features.md) §1.1、[architecture.md](architecture.md) §3、根
  `README.md`：关闭窗口的行为补充“托盘可用时”，并说明图标创建失败时正常退出。
- [features.md](features.md) §1：独立服务器改为“可与桌面应用共用同一数据库和
  路由；也可单独配置”。
- `AGENTS.md`：测试说明更新为 Vitest 已配置，并补充 `npm test` 检查。

## 6. 校验方式

文档侧：

```sh
python - <<'PY'
import pathlib, re
for f in [*pathlib.Path("docs").glob("*.md"), pathlib.Path("README.md")]:
    text = f.read_text(encoding="utf-8")
    assert text.count(chr(96) * 3) % 2 == 0, f
    for target in re.findall(r"\[[^\]]*\]\(([^)]+)\)", text):
        if target.startswith(("http://", "https://", "#")):
            continue
        path = (f.parent / target.split("#", 1)[0]).resolve()
        assert path.exists(), (f, target)
PY
```

代码侧（本次未改代码，仅记录）：

```sh
cargo test
npm test
```

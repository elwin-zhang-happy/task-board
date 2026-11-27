# 在 Axum 里调用本机 Claude Code CLI

结论：Claude Code 没有 Rust SDK，正确做法是把 `claude` 当作子进程执行：

```
tokio::process::Command -> claude -p (无头模式) -> 解析 stream-json / json
```

这样才能复用它已经登录的凭据、`CLAUDE.md`、skills、MCP 和权限系统；如果不需要这些，直接用 HTTP API 更简单。

本目录是一个可独立编译的参考实现，**不属于** task-board 的 workspace，也不会被根工作区吸收（`Cargo.toml` 里有一个空的 `[workspace]`）。

## 文件

| 文件 | 作用 |
|---|---|
| `src/claude.rs` | 子进程封装：参数拼装、cwd 校验、超时、stderr、流式/一次性两种模式 |
| `src/main.rs` | axum 路由：`POST /api/agent/run`（SSE 流）、`POST /api/agent/once`（一次性 JSON） |
| `Cargo.toml` | axum 0.8 + tokio + serde |

已验证环境：Claude Code 2.1.332、axum 0.8.9、Rust 1.99（`cargo clippy -- -D warnings` 与 `cargo test` 均通过，两个端点做过真实调用）。

## 跑起来

```bash
cd docs/examples/claude-cli-axum
CLAUDE_BIN="$(command -v claude)" AGENT_WORKSPACE="$PWD" RUST_LOG=info cargo run
# 监听 127.0.0.1:3210
```

环境变量：

- `CLAUDE_BIN`：CLI 绝对路径。Tauri 从 GUI 启动时 `PATH` 很窄，别依赖 `PATH` 里的 `claude`。
- `AGENT_WORKSPACE`：允许 agent 工作的根目录，请求里的 `cwd` 只能落在它里面。
- `CLAUDE_PERMISSION_MODE`：`plan`（默认，只读）/ `dontAsk` / `acceptEdits` / `bypassPermissions`。

## 端点

流式（SSE，每一行是 CLI 原样的 stream-json 事件）：

```bash
curl -N -X POST http://127.0.0.1:3210/api/agent/run \
  -H 'content-type: application/json' \
  -d '{"prompt":"把 README 里的拼写问题列出来"}'
```

一次性（返回 `type=result` 的对象）：

```bash
curl -sS -X POST http://127.0.0.1:3210/api/agent/once \
  -H 'content-type: application/json' \
  -d '{"prompt":"只回复两个字：ok"}'
```

请求体字段：

```json
{
  "prompt": "……",
  "resume": "已有会话的 UUID（多轮继续）",
  "session_id": "新会话的 UUID（服务端生成，便于持久化后 resume）",
  "cwd": "/abs/path/inside/AGENT_WORKSPACE"
}
```

前端不能用 `EventSource`（它只能 GET），用 `fetch` 读流：

```ts
const res = await fetch("/api/agent/run", {
  method: "POST",
  headers: { "content-type": "application/json" },
  body: JSON.stringify({ prompt }),
});
const reader = res.body!.getReader();
const decoder = new TextDecoder();
let buffer = "";
for (;;) {
  const { value, done } = await reader.read();
  if (done) break;
  buffer += decoder.decode(value, { stream: true });
  const blocks = buffer.split("\n\n");
  buffer = blocks.pop() ?? "";
  for (const block of blocks) {
    const line = block.split("\n").find((l) => l.startsWith("data: "));
    if (line) dispatch(JSON.parse(line.slice(6)));
  }
}
```

（`dispatch` 里建议按 `event.type` 过滤掉 `system/thinking_tokens` 这类噪声事件，只处理 `system/init`、`assistant`、`user`、`result`。）

## 参数说明（本机 2.1.332 实测）

| 参数 | 说明 |
|---|---|
| `-p` / `--print` | 无头模式，打印结果后退出；不加会进交互 TUI |
| `--output-format stream-json` | 每行一个 JSON 事件：`system/init`、`assistant`、`user`、`result`，工具事件需要 `--verbose` |
| `--output-format json` | 一次性输出；**本机实测返回的是事件数组**，需要取 `type=result` 的那条（示例已兼容） |
| `--verbose` | 每个事件带更多细节（工具结果等），做 UI 一般打开；关掉也能拿到 `tool_use` |
| `--permission-mode` | `plan` 只读；`dontAsk` 只放行 `--allowedTools`；`acceptEdits` 自动批文件编辑；`bypassPermissions` 全放行（只能配沙箱） |
| `--resume <uuid>` | 继续已有会话（transcript 存在 `~/.claude/projects/<cwd-slug>/`） |
| `--session-id <uuid>` | 新会话指定 UUID，服务端可先写库再执行 |
| `--max-budget-usd <n>` | 花费上限，超出后 `result.is_error=true` |
| `--include-partial-messages` | 输出 token 级增量（配 stream-json 使用） |
| `--input-format stream-json` | 常驻进程，多轮从 stdin 写 user 帧，延迟最低 |
| `--allowedTools` / `--disallowedTools` | 工具白/黑名单；`AskUserQuestion` 在服务端无人可答，通常要禁用 |
| `--add-dir`、`--settings`、`--mcp-config`、`--strict-mcp-config` | 额外的目录、设置、MCP 配置 |
| `--max-turns` | 限制回合数（`--help` 未列出，multica 实现里在用） |

## 坑（都已实测）

1. **会话落盘依赖 `~/.claude` 可写**。目录不可写时 CLI 不报错，只在 debug 日志里写 `Transcript write failed (EPERM)`，随后 `--resume` 报 `No conversation found`。容器/沙箱里要挂载它，或用 `CLAUDE_CONFIG_DIR` 指向可写目录（记得把 `settings.json` 一起带过去）。
2. **`-p` 跳过 workspace trust 对话框**，任何 `cwd` 都直接跑。目录必须由服务端白名单限制，不能信前端传的路径。
3. **`json` 模式的形状因版本而异**：2.1.332 返回数组，文档写的是单个对象。代码要两种都能解析。
4. **`kill_on_drop` 只杀直接子进程**。CLI 还会起 MCP server、Bash 工具等孙进程。生产环境应 `setsid` 建进程组后 `kill(-pid, SIGTERM)`，再升级 `SIGKILL`（multica 的 Go 实现见 `refs/multica/server/pkg/agent/claude_process.go` 的 `signalProcessTree`）。
5. **认证来自 CLI 自己的环境**：`~/.claude/settings.json` 的 `env`、`ANTHROPIC_*` 变量、macOS keychain。服务端不要 `env_clear()`，否则登录态和本地网关配置一起丢。
6. **同一 `session_id` 不能并发**，否则 transcript 会互相覆盖；按会话串行执行。

## 生产化清单

- cwd 白名单（示例已做 canonicalize + `starts_with`），每个任务一个 git worktree 更稳。
- 权限模式显式指定，另加 `--permission-prompts none`，让本该弹窗的动作直接拒绝。
- `--max-budget-usd` + 服务端超时 + 全局 `Semaphore` 限流；每次运行把 `result.total_cost_usd` 记账。
- 客户端断开 → 通道发送失败 → 丢弃子进程；SSE 的 `KeepAlive` 用来及早发现断线。
- 原始事件按 JSONL 落库，前端可回放；`session_id` 存在任务表，下一轮 `--resume`。
- 多轮三选一：每轮新进程 + `--resume`（简单、冷启动 1–2s）；常驻进程 + `--input-format stream-json`（低延迟、实现复杂）；`claude --bg` 后台会话（适合人看，不适合结构化 API）。

## 接到 task-board

- 把 `claude.rs` 放到 `crates/backend/src/agent/claude.rs`，`Runner` 放进 `AppState`（`Arc<Runner>`）。
- 路由 `POST /api/issues/{id}/run`：先落一条 run 记录和服务端生成的 `session_id`，再把 SSE 转发给前端，同时把事件写进 run 日志表。
- 前端事件映射：`assistant` 文本 → 流式消息；`tool_use` → 时间线步骤；`result` → 结束状态与成本。
- 产品配置只暴露 `plan` / `acceptEdits` / `dontAsk`，不暴露 `bypassPermissions`；权限模式从 agent 配置传入，不能硬编码。
- 产品化步骤见 [V1.1 实施文档](../../implementation/V1.1/README.md)；计划中已包含 V1.1。
</content>

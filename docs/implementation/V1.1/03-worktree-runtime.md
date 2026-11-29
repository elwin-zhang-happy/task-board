# V1.1-03 · worktree 与 CLI 运行时

| 项 | 内容 |
|---|---|
| 所属阶段 | V1.1 |
| 依赖 | V1.1-02 |
| 预计 | 3–4 天 |
| 对应需求 | FR-AG-03、FR-AG-05 |
| 对应设计 | [§8.6](../../task-board-design.md#86-执行流程)、[§8.9](../../task-board-design.md#89-worktree-隔离与清理) |
| 状态 | [x] 已完成 |

## 目标

- 每次运行创建独立 worktree，主仓库不被修改。
- 按租户隔离：`tenants/<tenant>/worktrees/<run_id>`。
- spawn `claude`，解析 NDJSON，收集 stderr。
- 进程组取消；超时与异常可回收。

## 步骤

1. 校验 repo：存在、是 git 仓库、磁盘 > 1GB。
2. 创建 worktree：

```bash
git -C "$REPO" worktree add \
  -b "agent/TASK-<number>-<run-short>" \
  "<app_data>/tenants/<tenant>/worktrees/<run_id>" HEAD
```

3. 拼 prompt：任务标题、描述、worktree 规则、不要 push、结束时总结。超过 32KB 时改走 stdin（需在目标 CLI 版本验证）。
4. spawn：

```bash
"$CLAUDE_BIN" -p "$PROMPT" \
  --output-format stream-json \
  --permission-mode "<agent.permission_mode>" \
  [--model ...] [--max-turns ...] [--max-budget-usd ...] [--session-id <uuid>]
```

5. `permission_mode` 必须来自 agent 配置，不能硬编码 `acceptEdits`；`bypassPermissions` 不暴露。
6. cwd = worktree；环境变量用显式 allowlist（`PATH`、`HOME`、`LANG`、必要的 `CLAUDE_*`），保留登录所需的 `ANTHROPIC_*`；不要用 `*_KEY`/`*_TOKEN` 宽匹配，也不 `env_clear()`。
7. Unix 进程组 `setsid` + `kill(-pid)`；Windows Job Object 或 `taskkill /T /F`。
8. stdout 逐行 NDJSON → 事件 sink；stderr 环形缓冲 200 行；写入前做敏感信息脱敏。
9. 结束后：`git add -A && git commit`，或导出 `git diff` patch 并校验保存成功；再生成变更摘要；只有改动已持久化才按策略清理 worktree，保留分支。
10. 清理策略：默认保留 7 天；支持成功后立即删除 / 永不删；`on_success_delete` 仅在 commit 或 patch 已保存时允许；启动时 GC 前再次检查未提交改动。
11. 运行文件权限 `0600`，目录 `0700`。

## 验收

- [x] 运行前后主仓库 `git status` 无未预期变更（作为检测，不作为安全保证）。
- [x] worktree 路径在应用数据目录、按租户分开。
- [x] 非 git 项目触发运行被拒绝。
- [x] 取消后子进程与孙进程都退出。
- [x] 清理前改动已 commit 或 patch 已保存；分支保留。
- [x] `plan`/`dontAsk` 配置真实生效，不被硬编码覆盖。

## 测试

- fake CLI：成功、失败、挂起、超大输出、非 NDJSON。
- 进程组 kill 测试（含孙进程）。
- worktree 创建失败、磁盘不足、分支冲突。

## 实现补充

- 数据目录：`AppConfig::data_dir()` 从 SQLite 路径推导。桌面端数据库在 `app_data_dir`，worktree 落在 `<app_data>/tenants/<tenant>/worktrees/<run_id>`；独立服务器使用数据库所在目录。
- 接线：`ClaudeRuntime` 实现 `RunExecutor`，由 `AppState::initialize_with_token` 装配并启动后台 GC。`AppState::with_token` 继续使用 `HoldExecutor`，测试不会误启动真实 CLI。
- 事件 seam：`RunEventSink` + `NullEventSink`；V1.1-04 替换为 `run_event` 落库与 SSE。原始日志写入 `<data_dir>/tenants/<tenant>/runs/<run_id>/`（`stdout.ndjson`、`stderr.log`、`run.json`），目录 `0700`、文件 `0600`，写入前统一脱敏。
- 运行参数：`-p`、`--output-format stream-json --verbose`、`--permission-mode`（来自 agent，拒绝 `bypassPermissions`）、可选 `--model`/`--max-turns`/`--max-budget-usd`、`--session-id`。Prompt 超过 32KB 改走 stdin；其余作为末尾位置参数，不经过 shell。
- 环境变量：不使用 `env_clear()`；保留 `PATH`、`HOME`、`LANG`/`LC_*`、代理、证书与 `CLAUDE_*`/`ANTHROPIC_*`，移除其余变量；`PWD` 显式设为 worktree。
- 取消：Unix 用 `process_group(0)` 建组，SIGTERM 后最多 4 秒再 SIGKILL；`ProcessGroup` 的 Drop 也会 SIGKILL，覆盖 executor future 被丢弃的情况。Windows 使用 `taskkill /T`（必要时 `/F`）。超时沿用 executor 已收集的 worktree/branch/exit_code/cost，只是把结果标为 `timeout`。
- 持久化：成功运行由运行器 `git add -A && git commit`（固定 agent 身份）；commit 失败则导出 `changes.patch` 并校验非空。两者都失败时 run 以 `persist_failed` 失败且不清理 worktree。失败/取消的 worktree 保留原样，GC 会跳过有未提交改动的目录。
- 清理：默认保留 7 天；`TASK_BOARD_WORKTREE_CLEANUP=keep|keep:<N>|keep_days:<N>|on_success|never` 选择策略（也接受裸天数）。`on_success` 仅在改动已持久化后删除；启动时后台 GC，只删除干净且过期的 worktree，分支永不自动删除。
- 运行元数据 `run.json` 记录 repo、worktree、branch、base_head、commit/patch、变更文件、退出码、session 与 cost，供 V1.1-04 写评论/摘要使用。
- 未在真实 CLI 上验证 stdin 大 prompt；默认测试全部使用 fake CLI。
- 退出：`RunService::shutdown` 先把活动 run 记为 `failed(interrupted)`、回写 issue，再向所有活动 runner 发取消信号，并在 5 秒宽限内等待进程组退出；Tauri 退出最多等待 6 秒。仅记状态不杀进程会让 CLI 在应用退出后继续运行并产生费用。
- GC：含 `changes.patch` 的 runs 目录不随日志保留期删除；commit 失败时 patch 是唯一持久化副本。

## 风险

- `kill_on_drop` 只杀直接子进程；必须自建进程组。
- 不要 `env_clear()`，否则 Claude 登录态与网关配置丢失；也不要用 `*_KEY`/`*_TOKEN` 宽匹配误删 `ANTHROPIC_*`。
- worktree 不要放在仓库内部，避免污染 `git status`。
- worktree 不是文件系统沙箱；文档和 UI 不能承诺主工作区绝对不被访问。

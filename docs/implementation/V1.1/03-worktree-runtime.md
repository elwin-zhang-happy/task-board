# V1.1-03 · worktree 与 CLI 运行时

| 项 | 内容 |
|---|---|
| 所属阶段 | V1.1 |
| 依赖 | V1.1-02 |
| 预计 | 3–4 天 |
| 对应需求 | FR-AG-03、FR-AG-05 |
| 对应设计 | [§8.6](../../task-board-design.md#86-执行流程)、[§8.9](../../task-board-design.md#89-worktree-隔离与清理) |
| 状态 | [ ] 未开始 |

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

- [ ] 运行前后主仓库 `git status` 无未预期变更（作为检测，不作为安全保证）。
- [ ] worktree 路径在应用数据目录、按租户分开。
- [ ] 非 git 项目触发运行被拒绝。
- [ ] 取消后子进程与孙进程都退出。
- [ ] 清理前改动已 commit 或 patch 已保存；分支保留。
- [ ] `plan`/`dontAsk` 配置真实生效，不被硬编码覆盖。

## 测试

- fake CLI：成功、失败、挂起、超大输出、非 NDJSON。
- 进程组 kill 测试（含孙进程）。
- worktree 创建失败、磁盘不足、分支冲突。

## 风险

- `kill_on_drop` 只杀直接子进程；必须自建进程组。
- 不要 `env_clear()`，否则 Claude 登录态与网关配置丢失；也不要用 `*_KEY`/`*_TOKEN` 宽匹配误删 `ANTHROPIC_*`。
- worktree 不要放在仓库内部，避免污染 `git status`。
- worktree 不是文件系统沙箱；文档和 UI 不能承诺主工作区绝对不被访问。

# V1.1 · 本地 Claude Code 执行

| 项 | 内容 |
|---|---|
| 所属阶段 | V1.1 |
| 依赖 | M2-01（看板与详情可用）+ M4-02（评论表） |
| 预计 | 4–6 周 |
| 对应需求 | [§13](../../kanban-requirements.md#13-后续版本-v11本地-claude-code-执行需求摘要) |
| 对应设计 | [§8](../../task-board-design.md#8-智能体执行设计v11) |
| 状态 | 进行中（V1.1-01 ~ 03 已完成） |

## 范围

**做**：卡片触发一次本地 `claude`；流式日志；git worktree 隔离；取消、超时、并发队列；结束后自动评论并推进状态。

**不做**：云端、多 runtime、远程执行机、MCP 配置管理、审批 UI、多租户调度。

## 安全门（开工前必须确认）

- [ ] 团队接受智能体可读写仓库文件、执行命令；这是“受信任的本机执行”。
- [ ] 默认权限模式为 `acceptEdits`；`bypassPermissions` 不暴露；权限模式从 agent 配置传入。
- [ ] 只允许在 worktree 内运行；worktree 不是文件系统沙箱，不承诺主工作区绝对不被访问。
- [ ] 运行器在清理 worktree 前必须 commit 或导出 patch，未持久化的改动不得删除。
- [ ] 子进程使用显式环境变量 allowlist，并保留登录所需的 `ANTHROPIC_*`；日志统一脱敏。
- [ ] 每次运行有超时、并发上限和可选预算上限。
- [ ] 取消必须在 5 秒内杀掉进程组（含孙进程）。

## 文档顺序

```
V1.1-01 配置与探测
   ↓
V1.1-02 运行队列（run 表、并发、取消、恢复）
   ↓
V1.1-03 worktree 与 CLI 运行时（spawn、NDJSON）
   ↓
V1.1-04 事件流与状态回写（run_event、SSE、评论）
   ↓
V1.1-05 运行面板（触发、日志、取消、历史）
```

| 编号 | 文档 | 目标 |
|---|---|---|
| V1.1-01 | [配置与探测](01-config-probe.md) | agent 表、CLI 探测、设置页 |
| V1.1-02 | [运行队列](02-run-queue.md) | run 表、队列、并发、状态机 |
| V1.1-03 | [worktree 与 CLI 运行时](03-worktree-runtime.md) | 隔离、spawn、NDJSON、进程组 |
| V1.1-04 | [事件流与状态回写](04-events-status.md) | run_event、SSE、评论、状态 |
| V1.1-05 | [运行面板](05-run-ui.md) | 触发、时间线、取消、历史 |

## 完成定义

- [ ] 一条带验收标准的任务：运行 → 流式日志 → 自动评论 → `in_review`。
- [ ] 取消后 5 秒内进程退出，issue 恢复原状态（仍为 `in_progress` 且未归档时）。
- [ ] 强杀应用后重启，run 为 `failed(interrupted)`，日志保留。
- [ ] 主仓库 `git status` 无未预期变更（作为检测，不作为安全保证）。
- [ ] 清理 worktree 前改动已 commit 或 patch 已保存。
- [ ] 跨租户不可见、不可取消他人的 run。
- [ ] 默认测试不调用真实 CLI（使用 fake fixture）。

## 风险

- CLI 版本漂移、`~/.claude` 不可写、Windows 进程树、日志膨胀、worktree 磁盘占用。
- 详细应对见设计 §8.16。

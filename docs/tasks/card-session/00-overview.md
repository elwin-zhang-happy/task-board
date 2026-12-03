# 卡片即会话（Phase 1）任务清单

## 背景

Lighthouse Task Board 目前每次「运行」都是一次性执行：`claude -p --session-id <新 UUID>`、新 worktree、run 结束后 `session_id` 只落库不续用。用户看完结果想补一句要求，只能点「重跑」，会丢上一轮上下文。

参考的 `dsh-task-board` 把「一张卡 = 一条可持续的 agent 会话」作为核心体验。本期只做 Phase 1：**运行结束后在卡片里继续发消息，用 `claude -p --resume <session-id>` 在同一个 worktree 里接着跑**，日志沿用现有 SSE，结果照常回写卡片状态。

## 范围

**做：**
- 终态 run（`succeeded` / `failed` / `cancelled`）且带 `session_id` 时，允许续聊。
- 续聊 run 继承父 run 的 agent、session、worktree、branch。
- worktree 被清理后，按记录的 branch 在原路径恢复。
- 卡片运行面板增加「继续会话」输入框。
- 更新 HTTP API、功能文档与 skill reference。

**不做：**
- 运行中插话/审批（`--input-format stream-json`）。
- 图片/文件附件、引用选中文本。
- 总览页、任务清单、定时/巡航、跨设备同步。
- 为 MCP 新增专用 `continue` 工具（现有 `api` 工具可直接调用新端点）。
- 把续聊消息写进评论时间线：Phase 1 只存 `run.prompt`，由运行面板展示（见 06）。将来要统一成「评论区即会话」时，在 02 里补一步 `insert_comment`，并把 06 的气泡换成评论来源即可。

## 总体设计

- 新端点 `POST /api/runs/{id}/follow-up`，body `{"message": "..."}`，返回 `202` + queued `Run`。
- `run` 表只加 `parent_run_id TEXT`；续聊 run 插入时复制父 run 的 `session_id` / `worktree_path` / `branch`。
- 执行器增加 `ResumeTarget`；`claude` 命令二选一：
  - 普通 run：`--session-id <new-uuid>`
  - 续聊 run：`--resume <parent-session-id>`（不传 `--session-id`）
- 同一张卡仍然只允许一个 queued/running run；续聊只是普通排队 run，复用现有并发、取消、超时、恢复逻辑。
- 状态语义不变：启动时 `in_progress`，成功 `in_review`，失败 `blocked`，取消恢复 `previous_status`。

## 部署与回滚

- `0009` 只加列，旧数据、旧读取路径都兼容；回滚点就是 `git revert` 掉后端改动，数据库不需要改回去。
- **但应用一旦应用了 `0009`，回滚到不含该迁移的旧版本会启动失败。** `sqlx` 会校验「数据库已应用、代码里没有」的迁移，实测报错：

  ```
  Error: failed to apply database migrations
  Caused by: migration 9 was previously applied but is missing in the resolved migrations
  ```

  `platform/db.rs` 会先做迁移前备份、失败后恢复，数据不丢，但进程不会起来。因此本期发布说明必须写明**不支持降级**（07 负责落到文档），验证时不要用旧二进制去开新库。

## 任务顺序

| # | 文件 | 内容 | 依赖 | 可并行 |
| --- | --- | --- | --- | --- |
| 01 | [01-schema-and-repo.md](01-schema-and-repo.md) | 迁移、DTO、repo 字段与插入/更新 SQL | 无 | 起点 |
| 02 | [02-follow-up-service-api.md](02-follow-up-service-api.md) | `follow_up` 服务、路由、校验与错误码 | 01 | 与 03 并行 |
| 03 | [03-worktree-restore.md](03-worktree-restore.md) | worktree 复用/按 branch 恢复 | 无（01 更佳） | 与 02 并行 |
| 04 | [04-claude-resume.md](04-claude-resume.md) | `ResumeTarget`、`--resume`、续聊 prompt | 03（以及 01/02 的 run 行） | 02/03 之后 |
| 05 | [05-frontend-api-state.md](05-frontend-api-state.md) | schema、`followUpRun`、`useRuns.followUp` | 02 | 04 前后均可 |
| 06 | [06-run-panel-ui.md](06-run-panel-ui.md) | 运行面板输入框、用户消息、历史标记 | 05 | 05 之后 |
| 07 | [07-docs.md](07-docs.md) | `http-api.md`、`features.md`、skill reference | 02 | 任意 |
| 08 | [08-integration-verification.md](08-integration-verification.md) | 全量测试与手工冒烟 | 全部 | 最后 |

建议一个任务一次会话、一个 commit。推荐提交前缀：

- 01：`feat(runs): add follow-up run schema`
- 02：`feat(runs): queue follow-up runs`
- 03：`feat(runs): restore session worktrees`
- 04：`feat(runs): resume Claude sessions`
- 05：`feat(runs): add follow-up client state`
- 06：`feat(board): add session composer`
- 07：`docs(runs): document follow-up runs`
- 08：`test(runs): verify follow-up sessions`

## 全局基线

- 当前工作区干净。本次会话已经写过的后端半成品已 stash 为 `wip: card-session backend (partial)`：
  - 查看：`git stash show -p stash@{0}`
  - 不需要时：`git stash drop stash@{0}`
- 普通运行行为必须保持不变：`parent_run_id = null`、`resume = None`、仍生成新 session。
- 迁移必须纯增量，不修改 `0001`–`0008`。

## 全局验收

- [x] 普通运行、排队、取消、超时、恢复的现有测试全部通过。
- [x] 续聊使用同一 `session_id`，cwd 仍是父 run 的 worktree。
- [x] 续聊成功后卡片回到 `in_review`，失败进入 `blocked`。
- [x] 续聊期间不能再次触发/续聊同一张卡（409）。
- [x] 续聊消息为 CJK 长文本（≥ 10,000 汉字，字节数超过 32 KiB）时改走 stdin 投递，仍能正常执行。
- [x] 续聊 run 回报的 session id 与父会话不一致时，run 以 `resume_mismatch` 失败，不会静默换成新会话。
- [x] worktree 被删除后能按 branch 在原路径恢复；无法恢复时 run 失败并说明原因。
- [x] `cargo fmt --all --check`、`cargo clippy --workspace --all-targets --all-features -- -D warnings`、`cargo test --workspace`、`npm test`、`npm run build` 全部通过。

## 使用方式

1. 按上表顺序打开一个任务文件。
2. 只改该文件列出的范围，按「验收标准」逐条勾选。
3. 运行该文件的「验证方式」；全绿后再进入下一个任务。
4. 最后一个任务跑完整冒烟，再考虑合并/发 PR。

# 08 · 集成验证与手工冒烟

## 背景

01–07 分别完成后，需要一次端到端验证：普通运行不回归、续聊真的续接同一 session/worktree、状态回写正确、所有边界错误可解释。

## 目标

在合并/发 PR 前，跑完整自动化检查与手工冒烟，留下证据（命令输出、截图或评论）。

## 前置

- 01–07 全部完成。
- 工作区没有未提交的半成品；如果用了 stash，先确认不需要恢复。
- 桌面应用已重启（后端改动需要新进程）。

## 自动化验证

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
npm test
npm run build
```

期望：全部退出码 0；`npm run build` 的 `vue-tsc` 无类型错误。

## 手工冒烟

准备：本地有可运行的 Claude Code CLI、一个测试仓库路径、一个启用的 agent。

### 1. 普通运行不回归

- [x] 新建一张卡，点「运行」。
- [x] 确认新 worktree、新 session id、日志流式输出。
- [x] 成功后卡片进入「待验收」，评论包含分支/改动摘要。
- [x] 「重跑」仍然开新 session（session id 与上一次不同）。

### 2. 续聊成功

- [x] 打开刚跑完的卡片，运行面板出现「继续会话」输入框。
- [x] 输入「把测试补上，再跑一遍」，发送。
- [x] 新 run 进入 queued/running；卡片进入「进行中」。
- [x] 日志流式显示；cwd/branch/worktree 与父 run 相同；命令使用 `--resume`（可从 run.json 或日志确认）。
- [x] 成功后卡片回到「待验收」；用户消息气泡显示在时间线顶部；历史里有「跟进」标记。

### 3. 续聊失败与取消

- [x] 让续聊执行一个会失败的任务，确认卡片进入「阻塞」，评论说明失败原因。
- [x] 在续聊运行中取消，确认卡片恢复运行前状态，worktree/branch 保留。
- [x] 取消后再次续聊，确认仍能恢复同一会话。

### 4. Worktree 被清理

- [x] 找到续聊父 run 的 worktree 路径，手动删除该目录。
- [x] 再次续聊，确认在原路径重新创建 worktree，且能看到上一轮 commit 的文件。
- [x] 若 branch 也被删除，确认 run 失败、错误码 `resume_unavailable`、卡片进入「阻塞」。

### 5. 并发与边界

- [x] 运行中再次点「继续会话」不可用；直接发接口返回 409 `run_already_active`。
- [x] 对没有 session 的失败 run（spawn 前失败/queued 取消）续聊，返回 409 `parent_run_missing_session`。
- [x] 对已归档卡片续聊，返回 409 `issue_archived`。
- [x] 空白消息、20,001 字符消息被前端/后端拒绝；空 body 调接口返回 400 而不是 422。
- [x] 发一条 10,000 个汉字的续聊消息（字节数远超 32 KiB）：能正常执行，确认走的是 stdin 投递而不是 argv。
- [x] 应用重启后，queued 续聊继续执行；running 续聊按现有恢复逻辑标为 `failed(interrupted)`。

### 6. 跨租户与鉴权

- [x] 用错误 token 调 follow-up → 401。
- [x] 用另一个租户头调同一 run id → 404。
- [x] 缺少 token 的 SSE/接口行为与现有接口一致。

### 7. 升级与回滚

- [x] 用旧数据库启动新版本：日志里出现「迁移前备份」路径，`sqlite3 <db> "select max(version) from _sqlx_migrations;"` 读到 `9`。
- [x] 确认 `docs/features.md` 已写明**升级后不支持降级**。
- [x] 回滚演练只做文档确认，不要真拿旧二进制开新库：它必然以 `migration 9 was previously applied but is missing in the resolved migrations` 退出（已实测），这是 `sqlx` 的迁移校验，不是本次改动的缺陷。

## 证据记录

- 自动化命令输出贴到 PR 描述或卡片评论。
- 手工冒烟至少保留一张截图：续聊运行中 + 完成后卡片状态。
- 如果某项无法验证（例如没有第二个租户），在 PR 里明确写出未覆盖项。

## 完成标准

- [x] 自动化五项全绿。
- [x] 手工冒烟 1–6 全过，或未过项有明确说明。
- [x] 文档（07）与实现一致。
- [x] 没有把 `.db`、`logs/`、`target/`、`node_modules/` 等本地产物带进提交。

## 备注

- 建议本任务单独一个 commit：`test(runs): verify follow-up sessions`。
- 如果冒烟发现实现问题，回到对应任务修复，不要在本任务里堆无关改动。
- PR 描述模板：背景、改动、验证命令、截图、未覆盖项、迁移/权限影响。

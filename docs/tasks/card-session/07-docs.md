# 07 · 文档与 skill reference

## 背景

02–06 完成后，接口、前端和 skill 文档需要同步，否则 agent 只知道旧的 `/api/issues/{id}/run`，人会以为「重跑」就是继续会话。

## 目标

把续聊的接口、语义、限制写进项目文档和 agent skill，不改任何代码。

## 实现步骤

1. `docs/http-api.md`
   - 端点总表增加 `POST /api/runs/{id}/follow-up`。
   - Run 对象字段表增加 `parent_run_id`。
   - 新增「续聊」小节：
     - 请求体 `{"message": string}`，1–20,000 字符；
     - `202` 返回 queued run；
     - agent 继承父 run；session/worktree/branch 复制父 run；
     - 仅允许终态父 run，且父 run 必须有 session；
     - 同一张卡只允许一个 queued/running run；
     - 错误码表：`parent_run_not_terminal`、`parent_run_missing_session`、`run_already_active`、`issue_archived`、`agent_disabled`、`agent_cli_unavailable`；运行期失败码 `resume_unavailable`、`resume_mismatch`；请求体不是合法 JSON 时为 `400 bad_request`（与 422 的 `validation_failed` 分开写）。
   - 说明续聊运行失败时卡片进入 `blocked`，成功回到 `in_review`；对 `done` 卡续聊成功后同样回到 `in_review`（等于退回待验收）。
   - 给一条 curl 示例。

2. `docs/features.md` 第 7 节
   - 在「触发与排队」后增加「继续会话」：
     - 入口在卡片运行面板；
     - 续聊沿用父 run 的 agent、session、worktree；
     - worktree 被清理时按 branch 在原路径恢复；
     - 不支持运行中插话；
     - 「重跑」= 新会话，「继续会话」= 同一会话；
     - 续聊也走同一队列、并发、取消、超时与恢复。
   - 在「当前不包含的能力」里保持「运行中插话」不在本期。

3. `skills/lighthouse-task-board/reference.md`
   - Runs 小节增加 follow-up 端点、请求体、错误码。
   - 说明现有 `api` 工具可直接调用，不需要新增 MCP tool。

4. `skills/lighthouse-task-board/SKILL.md` / `contract.md`
   - 各加一句：需要让 agent 继续某张卡已有会话时，用 `api POST runs/<id>/follow-up`；不要让 agent 直接调用 HTTP。
   - 不新增 `tb` 子命令。

5. `docs/features.md` 第 8 节「数据与可靠性」
   - 写明：升级到含 `0009` 的版本后**不支持降级**到旧版本——`sqlx` 会因「已应用但代码里缺失的迁移」拒绝启动；升级前会自动备份数据库，但应用起不来。
   - 这句是给运维/用户看的，不要写成内部实现笔记。

## 基线

- `docs/http-api.md` 的 Runs 表只有 trigger/list/get/cancel/events。
- `docs/features.md` 第 7 节没有「继续会话」。
- `reference.md` 的 Runs 与 `http-api.md` 镜像。
- MCP `TOOLS` 列表没有 follow-up，但 `api` 工具可发任意受控请求。

## 验收标准

- [x] 文档中的路径、请求体、状态码与 02 的实现逐字一致。
- [x] `parent_run_id` 出现在 Run 对象字段表，并注明普通 run 为 `null`。
- [x] 文档明确「重跑 = 新会话」「继续会话 = 同一会话」「不支持运行中插话」。
- [x] skill reference 与 `http-api.md` 没有互相矛盾。
- [x] `http-api.md` 同时写清 `400 bad_request` 与 `422 validation_failed` 的边界，以及 `resume_mismatch`。
- [x] `features.md` 写明升级后不支持降级到不含 `0009` 的版本。
- [x] 不修改 MCP 工具列表，不新增未实现的命令。

## 验证方式

```sh
rg -n "follow-up|parent_run_id|继续会话" docs skills/lighthouse-task-board
```

对照实现检查：

- `crates/backend/src/modules/runs/api.rs` 的路由；
- `crates/backend/src/modules/runs/dto.rs` 的字段；
- `crates/backend/src/modules/runs/service.rs` 的错误码。

## 备注

- 依赖 02 的接口形状最终确定；如果 02 调整了错误码，以代码为准同步文档。
- 文档用中文，与现有 `docs/` 一致；skill reference 保持英文。

# 02 · 续聊服务与 HTTP 路由

## 背景

数据层能表达续聊之后，还缺少一个入口把「针对某个已结束 run 的消息」变成新的 queued run。现有 `POST /api/issues/{id}/run` 只能开新会话，不能指定父 run。

## 目标

新增 `POST /api/runs/{id}/follow-up`，把消息排进同一张卡的队列，并把父 run 的 agent/session/worktree/branch 复制到新 run。

完成本任务后，接口层可以创建续聊 run；执行器仍会按普通 run 处理（真正的 `--resume` 在 04）。

## 接口

```http
POST /api/runs/{id}/follow-up
Authorization: Bearer <token>
X-Tenant-ID: <tenant>
Content-Type: application/json

{"message": "把测试补上，再跑一遍"}
```

成功：`202 Accepted`

```json
{
  "id": "…",
  "issue_id": "…",
  "parent_run_id": "…",
  "agent_id": "…",
  "status": "queued",
  "prompt": "把测试补上，再跑一遍",
  "session_id": "…",
  "worktree_path": "…",
  "branch": "agent/TASK-12-…"
}
```

## 实现步骤

1. `crates/backend/src/modules/runs/service.rs`
   - 抽出 `load_created_run(conn, tenant, id)`，把 `trigger()` 里「读取新 run + 计算 queue_position」的代码复用到两处。
   - 新增校验：

     ```rust
     fn validate_follow_up_message(raw: Option<String>) -> Result<String, AppError>
     ```

     规则：trim 后非空、≤ 20,000 字符；错误走 `AppError::Validation`，字段名 `message`，值为 `required` / `too_long`。

   - 新增：

     ```rust
     pub async fn follow_up(
         self: &Arc<Self>,
         tenant: TenantId,
         parent_run_id: &str,
         message: Option<String>,
     ) -> Result<Run, AppError>
     ```

     在 `with_write_tx` 内按顺序：
     1. 校验 message。
     2. `repo::get_in` 读父 run；不存在 → 404 `run`。
     3. 父 run 状态必须是 `succeeded` / `failed` / `cancelled`，否则 409 `parent_run_not_terminal`。
     4. 父 run 必须有 `session_id`、`worktree_path`、`branch`，缺一 → 409 `parent_run_missing_session`。
     5. 读 active issue；归档 → 409 `issue_archived`，不存在 → 404 `issue`。
     6. 读父 run 的 agent；停用 → 409 `agent_disabled`；CLI 探测失败 → 409 `agent_cli_unavailable`。
     7. `repo::active_for_issue` → 409 `run_already_active`；唯一索引仍作第二道防线，唯一冲突映射同一错误。
     8. 插入 `NewRun`：
        - `agent_id` 继承父 run；
        - `prompt = message`；
        - `previous_status = issue.status`；
        - `issue_revision = issue.revision`；
        - `session_id` / `worktree_path` / `branch` 复制父 run；
        - `parent_run_id = Some(parent.id)`。
     9. 事务提交后 `publish_run`、`start()`、`wake.notify_one()`，与 `trigger()` 一致。

2. `crates/backend/src/modules/runs/api.rs`
   - `routes()` 增加：

     ```rust
     .route("/api/runs/{id}/follow-up", post(follow_up))
     ```

   - handler：

     ```rust
     async fn follow_up(
         State(state): State<AppState>,
         Extension(tenant): Extension<TenantId>,
         Path(id): Path<String>,
         ApiJson(input): ApiJson<FollowUpRun>,
     ) -> Result<(StatusCode, Json<Run>), AppError> {
         let run = state.runs.follow_up(tenant, &id, input.message).await?;
         Ok((StatusCode::ACCEPTED, Json(run)))
     }
     ```

   - 更新 `use` 引入 `FollowUpRun`。

## 错误码

| 场景 | 状态码 | code |
| --- | --- | --- |
| 请求体不是合法 JSON、缺 `Content-Type`、或超过 1 MiB | 400 | `bad_request` |
| 请求体是合法 JSON，但 message 缺失/空白/超长 | 422 | `validation_failed`（字段 `message`） |
| 父 run 不存在 / 跨租户 | 404 | `not_found`（resource `run`） |
| 父 run 仍在 queued/running | 409 | `parent_run_not_terminal` |
| 父 run 没有 session/worktree/branch | 409 | `parent_run_missing_session` |
| 卡片已归档 | 409 | `issue_archived` |
| 卡片已有活动 run | 409 | `run_already_active` |
| 智能体停用 | 409 | `agent_disabled` |
| CLI 不可用 | 409 | `agent_cli_unavailable` |

`ApiJson` 把所有 JSON 解析失败（空 body、语法错误、缺 `Content-Type`、超过 1 MiB）统一映射成 `400 bad_request`，只有「body 能解析、但 `message` 不合法」才走到服务层的 `422`（见 `platform/extract.rs` 的注释）。因此 `{}` 是 422，完全没有 body 是 400——文档不要写混。

## 基线

- 没有 `/api/runs/{id}/follow-up` 路由。
- 父 run 的 session/worktree/branch 只用于展示，没有任何写入路径。
- 同一张卡的活动 run 由 `ux_run_active_issue` 与 `active_for_issue` 双重拦截。

## 验收标准

- [x] 终态父 run + 合法 message → `202`，新 run 为 `queued`，`parent_run_id`、`agent_id`、`session_id`、`worktree_path`、`branch` 均与父 run 一致，`prompt` 等于 trim 后的 message。
- [x] 父 run 为 `queued`/`running` → 409 `parent_run_not_terminal`。
- [x] 父 run 无 `session_id`（例如 spawn 前失败、queued 取消）→ 409 `parent_run_missing_session`。
- [x] 卡片已有活动 run → 409 `run_already_active`；并发两次续聊只有一次成功。
- [x] `{"message": ""}`、纯空白、20,001 字符 → 422；20,000 字符 → 成功；空 body / 非 JSON → 400 `bad_request`。
- [x] 对 `done` 卡续聊可以成功（`previous_status = done`）；失败进入 `blocked`，取消回到 `done`，成功回到 `in_review`。
- [x] 卡片已归档 → 409 `issue_archived`；不存在 → 404。
- [x] 跨租户的 run id → 404，不泄露存在性。
- [x] 普通 `POST /api/issues/{id}/run` 的行为和测试不变。

## 验证方式

```sh
cargo test -p lighthouse-task-board-backend runs::
cargo test --workspace
```

手工（可选）：

```sh
TOKEN=$(cat api-token)
curl -s -X POST http://127.0.0.1:17820/api/runs/<run-id>/follow-up \
  -H "Authorization: Bearer $TOKEN" \
  -H "X-Tenant-ID: 00000000-0000-0000-0000-000000000001" \
  -H "Content-Type: application/json" \
  -d '{"message":"把测试补上"}'
```

## 备注

- 本任务只负责排队；父 run 的 session/worktree/branch 已复制到新 run，执行器是否使用交由 04。
- 「已完成」的卡也能续聊：`previous_status = done`，成功会回到 `in_review`（等于把卡退回待验收）。这是有意的——续聊产生了新改动，需要重新验收；不接受就在前端隐藏入口，但不要在服务端偷偷改语义。
- 为测试 409 场景，可复用 `runs/api.rs` 里现有的 `RecordingExecutor` / `SucceedingExecutor` / `HoldExecutor` 与 `wait_for_run`。
- 队列顺序、并发、取消、超时、恢复全部复用现有逻辑，不要另写一套。

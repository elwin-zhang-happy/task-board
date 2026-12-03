# 01 · 迁移、DTO 与 repo 字段

## 背景

`run` 表已经持久化 `session_id`、`worktree_path`、`branch`，但没有任何字段表示「这次 run 续的是哪条会话」；`NewRun` 也只能插入 `NULL` 的 session/worktree/branch。后续的服务层和执行器没有地方表达续聊关系。

## 目标

让数据层能够保存并读取续聊关系，同时不改变普通 run 的行为：

- 新增 `parent_run_id`；
- 插入 run 时可以预填 `session_id` / `worktree_path` / `branch`；
- 运行时回报缺字段时，不冲掉预填值。

完成本任务后，现有运行链路仍能编译、测试通过；续聊只是数据上可表达。

## 实现步骤

1. 新建 `crates/backend/migrations/0009_follow_up_run.sql`：

   ```sql
   ALTER TABLE run ADD COLUMN parent_run_id TEXT;
   ```

   不要修改已应用的 `0001`–`0008`，也**不要建索引**：Phase 1 没有任何查询按父 run 过滤，多余索引只会增加写放大；等真正需要「按父列出会话链」时再加 `ix_run_parent`。

2. `crates/backend/src/modules/runs/dto.rs`
   - 在 `TriggerRun` 附近新增：

     ```rust
     #[derive(Debug, Default, Deserialize)]
     pub struct FollowUpRun {
         #[serde(default)]
         pub message: Option<String>,
     }
     ```

   - `Run` 增加 `pub parent_run_id: Option<String>`，放在 `issue_id` 之后。

3. `crates/backend/src/modules/runs/repo.rs`
   - `RunRow` 增加 `parent_run_id: Option<String>`。
   - `FromRow` 增加 `row.try_get("parent_run_id")?`。
   - `row_to_run` 增加 `parent_run_id: row.parent_run_id`。
   - 所有列清单补上 `parent_run_id`（放在 `issue_id` 后）：
     `SELECT_RUN`、`RETURNING_RUN`、`SELECT_QUEUED`、`SELECT_RUNNING`、`list()` 内联 SELECT、`list_queued_for_tenant()` 内联 SELECT。
   - `NewRun` 增加：

     ```rust
     pub session_id: Option<&'a str>,
     pub worktree_path: Option<&'a str>,
     pub branch: Option<&'a str>,
     pub parent_run_id: Option<&'a str>,
     ```

   - `insert()` 的列清单与 `VALUES` 按新顺序重写，绑定上述字段，不再写死 `NULL`。
   - `finish()` 把 `session_id = ?` 改成 `session_id = COALESCE(?, session_id)`，与 worktree/branch 一致。

4. `crates/backend/src/modules/runs/service.rs`
   - `trigger()` 构造 `NewRun` 时补 `session_id: None`、`worktree_path: None`、`branch: None`、`parent_run_id: None`。
   - 本任务不新增 `follow_up`。

## 基线

- `run` 表没有 `parent_run_id`；`INSERT` 写死 `session_id = NULL`。
- `finish()` 会用运行结果覆盖 `session_id`，即使结果里是 `NULL`。
- 普通 run 的 API 响应没有 `parent_run_id`。

## 验收标准

- [ ] `0009` 在全新数据库和已有 `0008` 数据库上都能应用，`PRAGMA table_info(run)` 能看到 `parent_run_id`。
- [ ] 普通 run 插入后 `parent_run_id` 为 `null`，行为与改动前一致。
- [ ] `NewRun` 预填 `session_id` / `worktree_path` / `branch` 后，`insert()` 能写入；`finish()` 收到 `None` 时不会清空预填的 `session_id`。
- [ ] 所有 run 查询（详情、列表、排队扫描）都能正确读出 `parent_run_id`，不会因列顺序错位。
- [ ] `Run` 序列化包含 `parent_run_id`；旧数据返回 `null`。

## 验证方式

```sh
cargo check -p lighthouse-task-board-backend
cargo test -p lighthouse-task-board-backend
```

若想手动验证迁移，先复制数据库再启动独立服务器，避免动到桌面应用正在使用的库：

```sh
cp task-board.db /tmp/task-board-migration-check.db
cargo run -p lighthouse-task-board-backend --bin server -- --db /tmp/task-board-migration-check.db --port 17839
sqlite3 /tmp/task-board-migration-check.db "PRAGMA table_info(run);"
```

## 备注

- 列顺序必须与 `RunRow` / `FromRow` 一致；当前实现按列名取值，但 SQL 列表漏列仍会导致运行时错误。
- 备注：`parent_run_id` 不建外键，保持与现有 `run` 表风格一致；租户作用域由查询条件保证。
- 迁移是纯追加列：旧版本读新库不受影响（多一列不读即可），但**新库不能给旧版本用**——`sqlx` 会因为 `0009` 不在旧代码的迁移列表里直接判启动失败，见 00 的「部署与回滚」。本地验证必须用新构建的二进制，不要复用旧 `target/debug/server`。
- 如果先做本任务，后续 02/03 可以并行开始。

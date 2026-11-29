# V1.1-01 · 配置与探测

| 项 | 内容 |
|---|---|
| 所属阶段 | V1.1 |
| 依赖 | M2-01 |
| 预计 | 1–2 天 |
| 对应需求 | FR-AG-01 |
| 对应设计 | [§8.4](../../task-board-design.md#84-配置与探测) |
| 状态 | [x] 已完成 |

## 目标

- 租户内创建/编辑智能体配置。
- 探测 CLI：绝对路径、版本、可执行性。
- 设置页展示探测结果；不可用时禁止创建 run。
- 登录状态不猜测；“测试连接”由用户主动触发。需求文档已同步为“不猜测登录态”，不再要求启动时探测是否已登录。
- 配置包含可选的单次预算上限。

## 数据

实现补充：`cli_path` 保存解析后的 CLI 绝对路径（迁移 `0005_agent.sql`）。设计 §8.3 的字段表没有列出这一列，但“保存绝对路径”与“GUI 启动时 PATH 很窄”需要它；`NULL` 表示下次探测时重新解析。

```sql
CREATE TABLE agent (
  id TEXT PRIMARY KEY,
  tenant_id TEXT NOT NULL REFERENCES tenant(id),
  name TEXT NOT NULL,
  runtime TEXT NOT NULL DEFAULT 'claude-code',
  model TEXT,
  repo_path TEXT NOT NULL,
  permission_mode TEXT NOT NULL DEFAULT 'acceptEdits'
    CHECK (permission_mode IN ('plan','acceptEdits','dontAsk')),
  max_turns INTEGER,
  timeout_secs INTEGER NOT NULL DEFAULT 1800,
  concurrency INTEGER NOT NULL DEFAULT 1 CHECK (concurrency BETWEEN 1 AND 4),
  max_budget_usd REAL,
  cli_path TEXT,
  enabled INTEGER NOT NULL DEFAULT 1,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  UNIQUE (tenant_id, id)
);
CREATE INDEX ix_agent_tenant ON agent(tenant_id, enabled);
```

`run` 表由 V1.1-02 创建。删除时的检查：有活跃 run 返回 `409 agent_has_active_runs`；只有历史 run 返回 `409 agent_has_runs`（`run.agent_id` 外键保留审计记录，建议禁用而不是删除）。

## 接口

| 方法 | 路径 |
|---|---|
| GET/POST | `/api/agents` |
| PATCH/DELETE | `/api/agents/{id}` |
| POST | `/api/agents/{id}/probe` |
| POST | `/api/agents/{id}/test` |

`probe` 返回：

```json
{ "installed": true, "path": "/usr/local/bin/claude", "version": "2.1.332" }
```

## 实现步骤

1. 解析 CLI 路径：配置值 → `PATH` → 常见安装位置；保存绝对路径。
2. `probe`：执行 `claude --version`，3 秒超时，返回版本；不判断登录态。
3. `repo_path`：canonicalize，校验存在且是 git 仓库。
4. `test`：`--max-turns 1 --max-budget-usd 0.01`，前端明确提示会产生少量费用。
5. 设置页：表单 + 探测按钮 + 结果展示 + 首次启用确认；预算为空表示不设上限。

## 实现位置

- 后端：`crates/backend/src/modules/agents/`（`api` / `dto` / `repo` / `service` / `cli`），迁移 `crates/backend/migrations/0005_agent.sql`。
- 前端：`src/api/agents.ts`、`src/features/settings/`，入口在工具栏「设置」。
- CLI 解析顺序：显式 `cli_path`（canonicalize 后使用，找不到即失败）→ 空值时按 `PATH` → 常见安装位置；GUI 启动的窄 `PATH` 由保存的绝对路径兜底。
- `test` 使用 `plan` 权限模式，避免测试连接修改仓库；模型输出按 `--output-format json` 的单对象或事件数组两种形状解析。
- 服务启动后由 `AppState::initialize_with_token` 后台调用 `probe_enabled`，对每个 `enabled` agent 执行一次 `probe`，解析并保存 CLI 绝对路径、记录版本；不阻塞启动。
- `Agent` 响应增加 `cli_available`，由服务端检查 `cli_path` 是否可执行；前端据此过滤运行入口，未探测到 CLI 时禁用运行。

## 验收

- [x] 未安装 CLI 时 `probe` 返回 `installed:false`，运行入口禁用。
- [x] `repo_path` 非法时保存失败并给出原因。
- [x] 配置只在当前租户可见。
- [x] 删除有活跃 run 的 agent 返回 409。
- [x] 测试连接成功后能看到模型返回。

## 测试

- fake CLI fixture 的 probe（成功/不存在/超时）。
- 跨租户读取/修改 agent 返回 404。
- `repo_path` 指向非 git 目录返回 422。

## 风险

- GUI 启动的 `PATH` 很窄，必须存绝对路径。
- 不要用一次真实调用做自动探测，避免隐藏费用。

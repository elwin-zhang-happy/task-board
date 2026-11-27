# V1.1-01 · 配置与探测

| 项 | 内容 |
|---|---|
| 所属阶段 | V1.1 |
| 依赖 | M2-01 + M4-02（评论表） |
| 预计 | 1–2 天 |
| 对应需求 | FR-AG-01 |
| 对应设计 | [§8.4](../../task-board-design.md#84-配置与探测) |
| 状态 | [ ] 未开始 |

## 目标

- 租户内创建/编辑智能体配置。
- 探测 CLI：绝对路径、版本、可执行性。
- 设置页展示探测结果；不可用时禁止创建 run。
- 登录状态不猜测；“测试连接”由用户主动触发。需求文档已同步为“不猜测登录态”，不再要求启动时探测是否已登录。
- 配置包含可选的单次预算上限。

## 数据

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
  enabled INTEGER NOT NULL DEFAULT 1,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  UNIQUE (tenant_id, id)
);
CREATE INDEX ix_agent_tenant ON agent(tenant_id, enabled);
```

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

## 验收

- [ ] 未安装 CLI 时 `probe` 返回 `installed:false`，运行入口禁用。
- [ ] `repo_path` 非法时保存失败并给出原因。
- [ ] 配置只在当前租户可见。
- [ ] 删除有活跃 run 的 agent 返回 409。
- [ ] 测试连接成功后能看到模型返回。

## 测试

- fake CLI fixture 的 probe（成功/不存在/超时）。
- 跨租户读取/修改 agent 返回 404。
- `repo_path` 指向非 git 目录返回 422。

## 风险

- GUI 启动的 `PATH` 很窄，必须存绝对路径。
- 不要用一次真实调用做自动探测，避免隐藏费用。

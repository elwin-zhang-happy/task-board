# M3-01 · 标签（项目延后）

| 项 | 内容 |
|---|---|
| 所属阶段 | M3 |
| 依赖 | M2-01 |
| 预计 | 1 天 |
| 对应需求 | FR-10（标签）；项目分组为后续 Could，延后到 v0.3 |
| 对应设计 | [§7.2](../../task-board-design.md#72-接口清单)、[§9](../../task-board-design.md#9-数据模型mvp) |
| 状态 | [ ] 未开始 |

## 目标

- 标签：创建、改名/改色、删除；任务打标/取消。
- 全部带租户；删除标签自动清理关联。
- 项目 CRUD、`issue.project_id`、项目筛选/批量不在本文件交付；统一延后到 v0.3，落地时另起文档，避免与后续迁移冲突。

## 接口

| 方法 | 路径 |
|---|---|
| GET/POST | `/api/labels` |
| PATCH/DELETE | `/api/labels/{id}` |

任务上的标签通过 Issue 的创建/更新与列表返回 `labels[]`，不单独暴露打标接口。

## 实现步骤

1. 迁移：`label`、`issue_label` 均含 `tenant_id`；`label` 加 `UNIQUE (tenant_id, name)` 与 `UNIQUE (tenant_id, id)`；`issue_label` 使用 `(tenant_id, issue_id)`、`(tenant_id, label_id)` 复合外键。
2. `modules/labels`：CRUD + 删除时清理 `issue_label`（同事务）。
3. Issue 列表返回 `labels[]`：两条 SQL 批量取标签，避免 N+1。
4. 前端：标签选择器；卡片最多 3 个标签 + `+N`。
5. 标签名称 1–40 字符、颜色 `#RRGGBB`，后端与前端都校验。
6. 项目相关能力（`project` 表、`project_id`、项目筛选/批量）延后，不在本文件实现。

## 验收

- [ ] 同一租户内标签名唯一；跨租户可同名。
- [ ] 删除标签后所有任务上的关联消失。
- [ ] 标签改名后卡片同步。
- [ ] 跨租户 CRUD 返回 404。
- [ ] 跨租户的 `issue_label` 写入被数据库或服务层拒绝。

## 测试

- 标签 CRUD + 关联清理。
- 列表标签批量查询无 N+1。
- `issue_label` 复合外键与跨租户测试。

## 风险

- 标签删除必须事务内清理关联，避免悬挂。
- 不要在 M3 提前引入 `project_id`；否则 v0.3 的项目迁移要处理半成品字段。
- 标签颜色只接受 `#RRGGBB`，避免前端注入任意 CSS。

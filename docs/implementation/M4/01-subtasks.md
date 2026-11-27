# M4-01 · 子任务与完成度

| 项 | 内容 |
|---|---|
| 所属阶段 | M4 |
| 依赖 | M2-01 |
| 预计 | 1 天 |
| 对应需求 | 后续 Could（子任务） |
| 对应设计 | [§7.2](../../task-board-design.md#72-接口清单)；`parent_id` 属于本文档，§9 只含 MVP 表 |
| 状态 | [ ] 未开始 |

## 目标

- 任务可挂在父任务下，形成邻接表层级。
- 父任务显示直接子任务与完成度。
- 写入时检查环，禁止自己挂自己。
- 所有查询带租户。

## 数据

`issue` 增加：

```sql
ALTER TABLE issue ADD COLUMN parent_id TEXT;
CREATE INDEX ix_issue_parent ON issue (tenant_id, parent_id, position);
-- issue 已有 UNIQUE (tenant_id, id)，这里用复合外键防止跨租户父子关系
-- FOREIGN KEY (tenant_id, parent_id) REFERENCES issue(tenant_id, id)
```

迁移编号按实际合并顺序追加；不要插入已发布的编号之前。SQLite 的 `ALTER TABLE` 不能追加复合外键；实施时要么重建 `issue` 表，要么用触发器/应用层校验补上跨租户约束。

## 接口

| 方法 | 路径 |
|---|---|
| GET | `/api/issues/{id}/children` |
| POST | `/api/issues`（带 `parent_id`） |
| PATCH | `/api/issues/{id}`（改 `parent_id`） |

## 实现步骤

1. 创建子任务：若项目已启用则继承父任务的 `project_id`；v0.3 前项目不存在，跳过该字段。
2. 环检测：沿 `parent_id` 向上遍历，遇到自身则 422。
3. 完成度：只统计**直接子级**中 `done` / `cancelled` 的比例。
4. 删除/归档父任务：子任务保留，`parent_id` 指向归档父任务；UI 显示“父任务已归档”。
5. 前端：详情页子任务区块、进度条、快速新增。

## 验收

- [ ] 可创建多级子任务；层级在详情页正确显示。
- [ ] 父任务完成度只统计直接子级。
- [ ] 自己挂自己、A→B→A 均被拒绝。
- [ ] 跨租户父任务不可见（404）。
- [ ] 归档父任务不级联删除子任务。

## 测试

- 递归 CTE 查询层级；环检测用例。
- 完成度在 0/1/部分完成三种情况下的值。

## 风险

- 不要做无限层级汇总；MVP 只算直接子级。
- 归档父任务时明确 UI 语义，避免用户以为子任务被删。

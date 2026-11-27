# M4-02 · 评论与活动

| 项 | 内容 |
|---|---|
| 所属阶段 | M4 |
| 依赖 | M2-01 |
| 预计 | 1.5 天 |
| 对应需求 | 后续 Could（评论、活动） |
| 对应设计 | [§7.2](../../task-board-design.md#72-接口清单)（基础 Issue API）；评论接口与评论表由本文档定义，V1.1 只写入 |
| 状态 | [ ] 未开始 |

## 目标

- 任务详情支持评论：新增、编辑、删除、单层回复。
- 记录活动：创建、状态变更、属性变更、归档。
- 评论与活动按时间线展示，均带租户。

## 数据

```sql
CREATE TABLE issue_comment (
  id TEXT PRIMARY KEY,
  tenant_id TEXT NOT NULL REFERENCES tenant(id),
  issue_id TEXT NOT NULL,
  parent_id TEXT,
  author_type TEXT NOT NULL CHECK (author_type IN ('user','agent','system')),
  author_name TEXT,
  body TEXT NOT NULL,
  metadata TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  UNIQUE (tenant_id, id),
  FOREIGN KEY (tenant_id, issue_id) REFERENCES issue(tenant_id, id) ON DELETE CASCADE,
  FOREIGN KEY (tenant_id, parent_id) REFERENCES issue_comment(tenant_id, id)
);
CREATE INDEX ix_comment_issue ON issue_comment (tenant_id, issue_id, created_at);

CREATE TABLE issue_activity (
  id TEXT PRIMARY KEY,
  tenant_id TEXT NOT NULL REFERENCES tenant(id),
  issue_id TEXT NOT NULL,
  kind TEXT NOT NULL,
  payload TEXT NOT NULL,
  created_at TEXT NOT NULL,
  FOREIGN KEY (tenant_id, issue_id) REFERENCES issue(tenant_id, id) ON DELETE CASCADE
);
```

`issue_comment` 是评论表的唯一 owner；V1.1 只写入 `author_type='agent'/'system'` 的评论，不重复建表。迁移编号按实际合并顺序追加。

## 接口

| 方法 | 路径 |
|---|---|
| GET/POST | `/api/issues/{id}/comments` |
| PATCH/DELETE | `/api/comments/{id}` |
| GET | `/api/issues/{id}/activity` |

## 实现步骤

1. 评论 CRUD；回复只允许一层，`parent_id` 必须是顶层评论。
2. 活动由 service 在写操作中记录，不由客户端上报。
3. 前端时间线：评论与活动合并按时间排序；评论可折叠回复。
4. 编辑/删除评论仅限本租户；MVP 不做权限细分。
5. 评论正文最长 20,000 字符，按纯文本渲染；不写入原始 HTML。

## 验收

- [ ] 新增评论立即出现；刷新仍在。
- [ ] 回复显示在父评论下，不能二级嵌套。
- [ ] 状态/优先级/日期变更产生活动记录。
- [ ] 删除评论后时间线更新。
- [ ] 跨租户评论返回 404。
- [ ] 跨租户的 `issue_id` / `parent_id` 写入被数据库或服务层拒绝。
- [ ] V1.1 能复用本表写入 agent/system 评论，不需要新建表。

## 测试

- 评论 CRUD + 回复约束。
- 活动在 issue create/update/archive 时正确写入。
- 时间线排序稳定（同一时间戳按 id）。

## 风险

- 活动日志不要在前端拼；后端写入保证审计。
- 评论正文做长度限制与基础转义，不渲染原始 HTML。

# M5-01 · 搜索与快捷键

| 项 | 内容 |
|---|---|
| 所属阶段 | M5 |
| 依赖 | M3-02 |
| 预计 | 1 天 |
| 对应需求 | FR-13（快捷键，Should）；全文搜索为后续 Could |
| 对应设计 | [§13](../../task-board-design.md#13-性能设计) |
| 状态 | [ ] 未开始 |

## 目标

- 全文搜索标题与描述，结果高亮。
- 快捷键：`C` 新建、`/` 搜索、`J/K` 上下条、`Esc` 关闭；其中 `C`/`Esc` 由 M2-01 交付，本文件补充 `/`、`J/K` 与全文搜索。
- 输入框聚焦时快捷键不生效。

## 数据

```sql
CREATE VIRTUAL TABLE issue_fts USING fts5(
  title, description,
  content='issue', content_rowid='rowid'
);
-- 使用触发器同步 insert/update/delete
```

搜索必须再按 `tenant_id` 过滤（FTS 只负责匹配）；FTS 表不存租户，join `issue` 时同时过滤 `tenant_id` 与 `archived_at IS NULL`。

## 接口

```http
GET /api/search?q=登录&limit=20
X-Tenant-ID: <uuid>
```

返回：

```json
{ "items": [{ "issue": { "...": "..." }, "snippet": "…<mark>登录</mark>…" }] }
```

## 实现步骤

1. 建 FTS 表与触发器；迁移时回填已有数据。
2. `search(tenant, q)`：先 FTS 匹配，再 join `issue` 过滤租户与归档。
3. 前端搜索框：防抖 200ms；键盘上下选择；Enter 打开。
4. 快捷键注册在全局，输入框/编辑器聚焦时禁用。
5. `J/K` 在当前列表或看板中移动选中项。

## 验收

- [ ] 搜索标题和描述均能命中；结果只含当前租户。
- [ ] 归档任务不出现在搜索结果。
- [ ] `/` 聚焦搜索框，`Esc` 退出。
- [ ] 输入描述时按 `C` 不触发新建。
- [ ] 200 条数据搜索无明显卡顿。

## 测试

- FTS 触发器 insert/update/delete 同步。
- 跨租户搜索不泄露。
- 快捷键在输入框内失效。

## 风险

- FTS5 的中文分词有限；MVP 用 `unicode61`，后续再评估分词器。
- 搜索查询不要做全表扫描；先 FTS 再 join。

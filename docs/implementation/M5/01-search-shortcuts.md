# M5-01 · 搜索与快捷键

| 项 | 内容 |
|---|---|
| 所属阶段 | M5 |
| 依赖 | M3-02 |
| 预计 | 1 天 |
| 对应需求 | FR-13（快捷键，Should）；全文搜索为后续 Could |
| 对应设计 | [§13](../../task-board-design.md#13-性能设计) |
| 状态 | [x] 已完成 |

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

- [x] 搜索标题和描述均能命中；结果只含当前租户。
- [x] 归档任务不出现在搜索结果。
- [x] `/` 聚焦搜索框，`Esc` 退出。
- [x] 输入描述时按 `C` 不触发新建。
- [x] 200 条数据搜索无明显卡顿（FTS 先匹配再 join，且结果有 limit 上限）。

## 测试

- FTS 触发器 insert/update/delete 同步。
- 跨租户搜索不泄露。
- 快捷键在输入框内失效。

## 风险

- FTS5 的中文分词有限；MVP 用 `unicode61`，后续再评估分词器。
- 搜索查询不要做全表扫描；先 FTS 再 join。

## 涉及文件

```
crates/backend/migrations/0003_issue_fts.sql                      # 新增
crates/backend/src/modules/search/{mod,dto,repo,service,api}.rs   # 新增
crates/backend/src/modules/{mod}.rs
crates/backend/src/modules/issues/service.rs                      # hydrate_issues 供搜索复用
crates/backend/src/lib.rs
src/api/{search,schemas,keys}.ts                                  # 新增 search.ts
src/features/board/SearchBar.vue                                  # 新增
src/features/board/{BoardPage,BoardColumn,useBoard}.ts/vue
src/stores/ui.ts
src/features/board/BoardPage.spec.ts
```

## 实现说明

### 后端

- 迁移 `0003_issue_fts.sql` 建 `issue_fts` 外部内容表（`content='issue'`、
  `content_rowid='rowid'`），只索引标题与描述；插入、更新、删除三个触发器保持同步，
  更新触发器只监听 `title`/`description`，状态或位置变化不重写索引。迁移末尾用
  `INSERT INTO issue_fts(issue_fts) VALUES('rebuild')` 回填已有任务。
- `GET /api/search?q=&limit=`：FTS 表达式把每个空白分隔的词包成带引号的短语，内部
  双引号转义为两个，因此 `"`、`*`、`OR` 等只会被当作文字，不会变成查询语法；多个词
  之间是 FTS5 的隐式 AND。
- 查询先 `issue_fts MATCH`，再 `JOIN issue` 应用 `tenant_id` 与 `archived_at IS NULL`；
  索引里不保存租户，跨租户命中在 join 阶段被丢弃。排序为 `bm25`、更新时间、id。
- 结果复用 issues 模块的 `hydrate_issues`，返回的 `issue` 与列表接口完全同形；
  `snippet()` 用私用区字符标记命中，服务层先转义 HTML 再替换成 `<mark>`/`</mark>`，
  避免标题或描述中的标记注入。
- `q` 去空白后必填、上限 200 字符；`limit` 默认 20、夹在 1~100。非法值返回
  `422 validation_failed`（`q=required` / `q=too_long`）。

### 前端

- `SearchBar.vue`：200ms 防抖后用 Vue Query 请求 `/api/search`；输入框获得焦点即展开
  结果，首条默认选中，`↑`/`↓` 循环移动，`Enter` 打开当前命中，点击条目同样打开；
  点击外部或失焦折叠，`Esc` 清空并退出。
- `SearchBar` 的摘要用 `v-html` 渲染，因为后端已对任务文本做 HTML 转义，只保留
  `<mark>` 高亮。
- `BoardPage` 注册全局快捷键：`/` 聚焦搜索框，`J`/`K` 在渲染出的看板顺序中移动选中
  卡片并滚动到可见区域，`Enter` 打开选中卡片（焦点仍在页面时），`Esc` 清空选中并
  收起搜索；`C` 保持原行为。输入框、编辑器或详情面板获得焦点时全部快捷键让位。
- `J/K` 选中项存在 `ui.selectedIssueId`，卡片加 `.selected` 样式；筛选或归档导致选中
  卡片离开看板时自动清除。
- 搜索结果可能被当前筛选隐藏，列表缓存里没有它。`useBoard` 用 `externalIssue`
  保存这次打开的任务，详情面板从它读取；保存与状态变更分别走单条 PATCH 和
  “读取完整目标列后追加到列尾”的 move，不修改看板列表缓存。

## 测试

后端（`modules/search/api.rs` 9 例、`service.rs` 2 例）：

- 标题与描述都能命中，摘要带 `<mark>`；中文整词命中。
- 归档任务、归档前可命中、归档后消失。
- 跨租户搜索互不可见。
- 缺省/空白/超长 `q` 返回 422；`limit` 截断与 0 下限；FTS 语法字符按文字处理。
- 触发器 insert/update/delete 同步；`rebuild` 回填旧数据。
- 摘要转义标题里的 HTML。
- FTS 表达式转义引号、摘要渲染转义。

前端（`BoardPage.spec.ts` 新增 5 例）：

- `/` 聚焦搜索框，200ms 内不发请求、防抖后请求并渲染高亮。
- `↑`/`↓` 切换命中，`Enter` 打开对应任务。
- `Esc` 清空退出；搜索框聚焦时 `C` 不触发新建。
- `J`/`K` 按看板顺序移动选中项，`Enter` 打开选中卡片。
- 打开被筛选隐藏的搜索结果，并完成编辑与状态变更。

## 验证记录

- `cargo test`：后端 146 例、Tauri 5 例通过。
- `cargo clippy --all-targets --all-features -- -D warnings`：通过。
- `cargo fmt --check`：通过。
- `npm test`：8 个文件、143 个用例通过。
- `npm run build`（`vue-tsc --noEmit && vite build`）：通过。

## 风险

- FTS5 `unicode61` 不对中文分词：无空格的中文按整段作为一个词，只有查询与整词一致
  才能命中；分词器评估留到后续。M3-02 的列表关键词仍是子串匹配，接口语义未变。
- `snippet` 直接取自内容表，返回值是 HTML；任何新调用方都必须按“后端已转义”使用，
  不要再次插入未转义文本。
- 搜索打开的任务不在当前筛选列表里；其状态变更通过读取完整列表计算目标列锚点，
  多一次本地请求，失败时由面板显示错误而不是猜测位置。

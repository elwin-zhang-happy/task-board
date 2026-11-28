# M3-01 · 标签（项目延后）

| 项 | 内容 |
|---|---|
| 所属阶段 | M3 |
| 依赖 | M2-01 |
| 预计 | 1 天 |
| 对应需求 | FR-10（标签）；项目分组为后续 Could，延后到 v0.3 |
| 对应设计 | [§7.2](../../task-board-design.md#72-接口清单)、[§9](../../task-board-design.md#9-数据模型mvp) |
| 状态 | [x] 已完成 |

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

## 涉及文件

```
crates/backend/src/modules/labels/{mod,dto,repo,service,api}.rs   # 新增
crates/backend/src/modules/{mod,issues/dto,issues/repo,issues/service}.rs
crates/backend/src/lib.rs                       # 合并标签路由
src/api/{labels.ts,labels.spec.ts,schemas.ts,keys.ts,issues.ts}
src/features/issue/{LabelPicker.vue,IssueFields.vue,IssuePanel.vue,useIssueDraft.ts,useIssueDraft.spec.ts}
src/features/board/{useBoard.ts,BoardPage.vue,BoardPage.spec.ts}
```

## 实现说明

### 迁移与约束

- `0001_init.sql` 已包含 `label`、`issue_label` 及两条复合外键，本文件无需新增迁移。
- `issue_label` 的主键是 `(tenant_id, issue_id, label_id)`，同一任务不会重复关联同一标签；
  跨租户关联在数据库层被复合外键拒绝（`db.rs` 已有对应测试）。

### 后端

- `modules/labels`：服务层校验名称（trim 后 1–40 字符）与颜色（`#` + 6 位十六进制）。
- 同一租户内名称唯一：写事务内先查重再插入，命中返回 `422 validation_failed`、`fields.name = "duplicate"`；
  `PATCH` 改名到未变化的名称不会误报冲突。跨租户可同名。
- 删除标签在同一事务里显式删除 `issue_label` 再删除 `label`；schema 的 `ON DELETE CASCADE`
  仍然保留，但显式清理保证即使将来去掉级联也不会留下悬挂关联。
- Issue 创建/更新接受 `label_ids`（创建时可选，更新时缺省表示不改、显式 `null` 或 `[]` 表示清空）。
  传入的 id 先做 UUID 规范化并去重；写事务内校验这些标签都属于当前租户，否则返回
  `422 validation_failed`、`fields.label_ids = "unknown"`（跨租户 id 与不存在 id 表现一致）。
- 标签集合按集合语义比较：仅调整顺序不会写库、不会增加 `revision`；真正变化时走同一条
  `UPDATE issue ... revision = revision + 1`，因此标签变更与字段变更共享乐观并发语义。
- 列表接口固定两条 SQL：先取 issue 行，再用一条 `... issue_id IN (...)` 查询批量取标签并
  按 `issue_id` 分组，页面大小不影响查询条数。单条读取（GET/创建/更新/归档/移动）复用
  `fetch_labels` helper。
- 标签响应内嵌于 issue 时按名称排序，前端取前 3 个展示，顺序稳定。

### 前端

- `IssueDraft` 增加 `label_ids`，与标题/描述等字段共用同一条 500ms 防抖保存链；
  打标/取消因此和字段编辑一样具备串行、`expected_revision` 与失败回滚语义。
- `draftsEqual` 把 `label_ids` 当集合比较（排序后逐项对比），后端返回的名称排序不会触发多余保存。
- `LabelPicker`：
  - 已选标签以彩色 chip 展示，`×` 取消；
  - 「添加标签」下拉只列出未选标签；
  - 「新建标签」内联表单（名称 + 颜色选择器），创建成功后自动打在当前任务上；
  - 「管理标签」可改名/改色/删除；删除需二次点击确认；
  - 名称/颜色在提交前本地校验，服务端错误（`duplicate` 等）映射为中文提示。
- 颜色只通过 `<input type="color">` 或 `#RRGGBB` 校验后的值写库，避免任意 CSS 注入。
- 标签写操作在 `useBoard` 中统一做 Query 失效：改色/改名/删除后刷新标签列表并 `reconcile()`
  任务列表，卡片上的内嵌标签随之同步。

### 项目延后

未引入 `project` 表或 `issue.project_id`，与文档要求一致；v0.3 落地时另起迁移文档。

## 验收

- [x] 同一租户内标签名唯一；跨租户可同名。
- [x] 删除标签后所有任务上的关联消失。
- [x] 标签改名后卡片同步。
- [x] 跨租户 CRUD 返回 404。
- [x] 跨租户的 `issue_label` 写入被数据库或服务层拒绝。

## 测试

后端（`modules/labels/api.rs`，共 14 例）：

- 创建/列表（排序）、名称与颜色边界、同名冲突与跨租户同名；
- PATCH 改名/改色、显式 `null` 拒绝、无变化 no-op、重名冲突；
- 删除清理 `issue_label` 并让 issue 的 `labels` 变空；重复删除 404；
- 跨租户 GET/PATCH/DELETE 404、列表租户隔离；
- Issue 创建打标与去重、更新替换/清空、标签变化与 revision、未知/跨租户标签 422；
- GET/列表/更新/移动/归档响应均内嵌标签；改名/删除同步到任务列表；重启后标签保留。

前端：

- `BoardPage.spec.ts` 新增 7 例：卡片最多 3 个标签 + `+N`、面板添加/移除标签并同步卡片、
  新建标签并自动打标、重名提示、管理面板改名同步卡片、删除二次确认并清空卡片标签；
- `useIssueDraft.spec.ts` 新增 1 例：标签集合重排不触发保存、真正变化才保存；
- `labels.spec.ts`（3 例）：列表/创建/更新/删除的 URL、方法与请求体，以及 id 路径编码。

## 验证记录

- `npm test`：6 个文件、96 个用例通过。
- `npm run build`（`vue-tsc --noEmit && vite build`）：通过。
- `cargo test -p task-board-backend --offline`：122 个用例通过（原 108，新增 14）。
- `cargo fmt --all -- --check`：通过。
- `cargo clippy --workspace --all-targets --all-features --offline -- -D warnings`：通过
  （仅沙箱环境的 linker 缓存警告，与代码无关）。
- 真实后端冒烟（独立 `server` + 临时 SQLite）：创建 bug/feature 标签 → 重名 422 `duplicate`、
  非法颜色 422 `invalid` → 列表按名称排序 → 创建任务带重复 `label_ids` 去重为 2 个 →
  PATCH 替换为 1 个且 revision 递增 → 标签改名后列表内嵌名称同步 → 其他租户 PATCH 404 →
  删除标签后任务 `labels` 为空、重复删除 404。
- UI：组件测试覆盖选择器、打标/取消、新建、改名、删除与卡片同步；当前环境无法打开
  Tauri 窗口或应用内浏览器预览，未做真实窗口目视检查。

## 风险

- 标签删除必须事务内清理关联，避免悬挂。
- 不要在 M3 提前引入 `project_id`；否则 v0.3 的项目迁移要处理半成品字段。
- 标签颜色只接受 `#RRGGBB`，避免前端注入任意 CSS。
- Issue 的 `label_ids` 使用集合语义：改动 `draftsEqual` 或 PATCH 的标签比较逻辑时，
  要跑「重排不保存」「仅标签变化也增加 revision」两组用例。
- 批量取标签依赖 `IN (...)` 参数个数；若未来去掉列表 2000 条上限，需重新评估 SQLite
  变量上限或改为临时表连接。

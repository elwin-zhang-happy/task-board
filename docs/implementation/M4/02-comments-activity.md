# M4-02 · 评论与活动

| 项 | 内容 |
|---|---|
| 所属阶段 | M4 |
| 依赖 | M2-01 |
| 预计 | 1.5 天 |
| 对应需求 | 后续 Could（评论、活动） |
| 对应设计 | [§7.2](../../task-board-design.md#72-接口清单)（基础 Issue API）；评论接口与评论表由本文档定义，V1.1 只写入 |
| 状态 | [x] 已完成 |

## 目标

- 任务详情支持评论：新增、编辑、删除、单层回复。
- 记录活动：创建、状态变更、属性变更、归档。
- 评论与活动按时间线展示，均带租户。

## 数据

迁移文件：`crates/backend/migrations/0003_comments_activity.sql`。

```sql
CREATE TABLE issue_comment (
  id TEXT PRIMARY KEY,
  tenant_id TEXT NOT NULL REFERENCES tenant(id),
  issue_id TEXT NOT NULL,
  parent_id TEXT,
  author_type TEXT NOT NULL CHECK (author_type IN ('user','agent','system')),
  author_name TEXT,
  body TEXT NOT NULL CHECK (length(trim(body)) BETWEEN 1 AND 20000),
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
CREATE INDEX ix_activity_issue ON issue_activity (tenant_id, issue_id, created_at);
```

`issue_comment` 是评论表的唯一 owner；V1.1 只写入 `author_type='agent'/'system'` 的评论，不重复建表。
`kind` 不设 CHECK，后续活动类型可以追加；当前写入 `created` / `updated` / `moved` / `archived`。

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

## 实现说明

### 后端

- **模块**：`modules/comments`（DTO/repo/service/api）与 `modules/activity`（DTO/repo/service/api）；
  `router` 合并两组路由。评论与活动读取都先按租户校验 issue 存在，跨租户与不存在统一 `404`。
- **写入身份**：公开的 `POST /comments` 固定写入 `author_type='user'`、`author_name=NULL`；
  `metadata` 保留为空。V1.1 直接通过 `activity`/`comments` 的 service 或 repo 写入
  `agent`/`system` 行，不需要新建表。前端把 `user` 显示为“我”，agent/system 使用
  `author_name` 或类型名。
- **回复约束**：`parent_id` 先规范化为 UUID（非法 → `422 parent_id: invalid`）；父评论必须
  在同一租户、同一 issue 下，跨租户或别的 issue 的评论一律 `422 parent_id: unknown`；
  父评论自身已有 `parent_id` 时返回 `422 parent_id: nested`，因此只有一层回复。
- **删除**：先删除直接回复再删除评论，两个动作在同一个写事务里。删除父评论不会留下孤儿回复。
- **正文**：两端 trim，空正文 `422 body: required`，超过 20,000 字符 `422 body: too_long`；
  PATCH 显式 `null` 返回 `422 body: not_nullable`。迁移里的 `CHECK` 作为数据库兜底。
- **读取顺序**：评论与活动都按 `created_at ASC, id ASC`，同一时间戳也能稳定排序。
  父 issue 归档后评论与活动仍可读取（软归档不删子数据）。
- **活动写入**：全部在 issue 的写事务内完成，失败一起回滚：
  - `create` → `created`，payload `{ status, priority }`；
  - `PATCH` 有实际变化 → `updated`，payload `{ changes: [{ field, from?, to? }] }`。
    字段包括 `title`、`description`、`priority`、`due_date`、`parent_id`、`labels`；
    描述、标签只记字段名，避免把大段正文或 id 列表塞进审计日志。
  - `move` 仅当状态真正变化 → `moved`，payload `{ from, to }`；同列重排不写活动。
  - `archive` → `archived`，payload `{}`；重复归档直接返回，不重复记录。
  - 无实际变化的 PATCH 和 move 重放不写活动。
- **活动读取**：`payload` 以 JSON 文本存储，返回时解析为对象；损坏数据降级为 `{}` 并记录
  warn，不会让整个时间线 500。

### 前端

- 新增 `src/api/comments.ts`、`src/api/activity.ts`、`schemas` 中的评论/活动校验，以及
  `keys.issueComments` / `keys.issueActivity`（均带 tenant 与 issue）。
- `useBoard` 在详情面板打开时并行加载评论与活动；面板关闭不请求。
  `addComment`/`editComment`/`removeComment` 先更新评论缓存再后台失效，
  删除父评论时同步移除其回复。面板保存字段或变更状态后失效活动查询，
  让审计行立即出现。
- `CommentTimeline.vue` 合并顶层评论与活动，按 `created_at`、`id` 排序；回复挂在父评论下，
  默认展开，可“收起/展开回复”。活动文案由 `kind` 与 payload 渲染（状态名来自 meta，
  优先级复用 `priorityDisplay`），不在前端拼审计数据。
- `CommentCard.vue` 负责单条评论的编辑、删除确认与回复；回复卡片不再提供“回复”按钮，
  从 UI 上保证只有一层。正文用插值渲染并 `white-space: pre-wrap`，不使用 `v-html`。
- 新增/编辑/回复失败时就地报错并保留输入；只读状态下所有写控件禁用。

## 验收

- [x] 新增评论立即出现；刷新仍在。
- [x] 回复显示在父评论下，不能二级嵌套。
- [x] 状态/优先级/日期变更产生活动记录。
- [x] 删除评论后时间线更新。
- [x] 跨租户评论返回 404。
- [x] 跨租户的 `issue_id` / `parent_id` 写入被数据库或服务层拒绝。
- [x] V1.1 能复用本表写入 agent/system 评论，不需要新建表。

## 测试

后端（`modules/comments/api.rs` 新增 8 例，`modules/activity/api.rs` 新增 4 例，
`platform/db.rs` 新增 1 例）：

- 评论创建与列表：正文 trim、作者类型、根评论与回复顺序；
- 回复只能一层：对回复再回复返回 `422 parent_id: nested`；
- 父评论校验：非法 UUID、未知 id、同租户其他 issue、跨租户评论均为 `422`；
- 正文校验：空白、20,001 字符、PATCH 显式 `null`；
- 编辑与删除：正文 trim、更新时间、删除父评论级联删除回复、删除后 404；
- 跨租户：列表、编辑、删除评论均 `404`；
- 不存在的 issue 返回 `404`；
- 同一时间戳的评论按 id 排序；
- 活动生命周期：创建、属性变更（含 from/to）、状态移动、归档，顺序与 payload 正确；
- 无变化的 PATCH 不产生活动；
- 未知/跨租户 issue 的活动返回 `404`；
- 同一时间戳的活动按 id 排序；
- 复合外键：评论不能指向其他租户的 issue，回复不能指向其他租户的评论。

前端（`BoardPage.spec.ts` 新增 7 例）：

- 评论与活动合并展示，活动文案与回复嵌套正确；
- 面板新增评论（调用参数、输入清空、立即显示）；
- 回复写入 `parent_id`，回复卡片不再提供“回复”；
- 编辑与两次确认删除评论；
- 收起/展开回复；
- 面板变更状态后时间线出现对应活动；
- 新增失败保留输入并就地报错。

## 验证记录

- `cargo test`：后端 148 例通过（M4-01 时 135 例，本次新增 13 例）。
- `cargo clippy --all-targets --all-features -- -D warnings`：通过。
- `cargo fmt --check`：通过。
- `npm test`：8 个文件、145 个用例通过（M4-01 时 138 例，本次新增 7 例）。
- `npm run build`（`vue-tsc --noEmit && vite build`）：通过。
- 自动化测试使用真实 Axum router + 临时 SQLite 数据库，覆盖评论/活动路由、租户隔离与写事务；
  前端测试挂载完整看板与详情面板。未执行桌面窗口手动冒烟。

## 风险

- 活动日志不要在前端拼；后端在写事务内写入，保证审计与业务同生共死。
- 评论正文只做长度限制与 trim，渲染始终走文本插值，不渲染原始 HTML。
- 删除评论采用硬删除并级联直接回复；没有回收站，UI 需要二次确认。
- V1.1 写入 agent/system 评论时仍应复用同一张表和同一套租户校验，避免出现第二套评论来源。

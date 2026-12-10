# 前端实现

本文描述 `src/` 下 Vue 3 + TypeScript 客户端的实现结构、数据流与关键交互。产品行为见
[features.md](features.md)，接口契约见 [http-api.md](http-api.md)，整体分层见
[architecture.md](architecture.md) 与 [framework.md](framework.md)。文档导航见
[README.md](README.md)。

## 1. 目录与职责

```text
src/
  main.ts            应用装配：Pinia、Vue Query、全局样式
  App.vue            看板 / 设置两个顶层视图的切换
  app.css            设计 token、深色模式、基础排版
  api/               HTTP 访问层：客户端、zod schema、资源函数、query key、SSE
  features/          按界面区域划分的功能组件与组合式函数
    board/           看板、表格、筛选、拖拽、项目、搜索
    issue/           任务详情面板、字段、评论、子任务、标签
    runs/            运行徽标、面板、时间线、运行状态仓库
    settings/        智能体设置
  platform/tauri.ts  唯一允许调用 Tauri invoke 的位置
  shared/            与界面无关的纯逻辑：筛选、视图、表格、优先级
  stores/ui.ts       Pinia：仅 UI 状态与本地偏好
```

依赖方向：`features → api / shared / stores / platform`；`api → platform`。业务规则
（编号、位置、状态迁移、运行生命周期）全部在后端，前端只做展示、交互编排与
乐观更新。

## 2. 启动与装配

`index.html` 只挂载 `#app` 与 `/src/main.ts`。`main.ts` 的装配顺序：

1. 创建 `QueryClient`，默认 `retry: 1`、`retryDelay: 500ms`、`staleTime: 30s`、
   `refetchOnWindowFocus: false`。
2. `createApp(App).use(createPinia()).use(VueQueryPlugin, { queryClient }).mount("#app")`。
3. 仅在 Tauri 运行时注册窗口焦点监听：窗口从失焦恢复时
   `queryClient.invalidateQueries()` 全量刷新。WebView 在托盘期间可能挂起，
   事件可能延迟或丢失，一次全量刷新让所有视图回到最新状态。

`App.vue` 不使用 vue-router：本地 `ref<"board" | "settings">`，`BoardPage` 通过
`open-settings` 事件进入设置页，`SettingsPage` 通过 `close` 返回。单窗口桌面应用
无需路由层。

构建配置：

- `vite.config.ts`：端口固定 `1420`（`strictPort`），HMR 端口 `1421`；
  监听忽略 `src-tauri/**` 与 `target/**`，避免 Cargo 构建产物触发 EBUSY。
- `tsconfig.json`：`strict`、`noUnusedLocals`、`noUnusedParameters`、
  `moduleResolution: bundler`、`noEmit`；`vue-tsc --noEmit` 是类型检查入口。
- `vitest.config.ts`：`happy-dom` 环境、`pool: "vmThreads"`、
  `restoreMocks: true`，只收集 `src/**/*.spec.ts`。

## 3. 配置与凭据

`src/api/config.ts` 把两种运行形态统一为 `{ baseUrl, token, tenantId }`：

- Tauri：调用 `api_config` 命令（`src/platform/tauri.ts` 是 `src/` 中唯一使用
  `invoke` 的文件），由 Rust 宿主返回本地 API 地址、token 与租户。
- 浏览器调试：读取 `VITE_API_URL`、`VITE_API_TOKEN`、`VITE_TENANT_ID`；缺失时
  立即抛出可操作的中文错误，而不是得到不透明的 401/400。

结果按页面加载 memoize（`resolveApiConfig`），`resetApiConfig` 供测试与重试使用。
`isTauriRuntime()` 包装 `@tauri-apps/api/core` 的 `isTauri()`，其他模块不直接判断
宿主。

## 4. API 访问层

### 4.1 `apiFetch`

`src/api/client.ts` 是唯一的 HTTP 入口：

- 每次请求注入 `Authorization: Bearer <token>`、`X-Tenant-ID`、
  `X-Request-Id`（UUID，`api/requestId.ts` 用 `crypto.randomUUID` 并带回退）、
  `Accept: application/json`；有 body 时补 `Content-Type`。
- 非 2xx 交给 `toApiError`，抛出 `ApiError`（含 `status`、机器可读 `code`、
  `fields`、`requestId`）。
- 2xx 响应必须通过调用方传入的 zod schema；校验失败只 `console.warn` 并走
  `recover(raw)`（或原样返回），不抛错——后端字段演进不应让整个看板空白。

`api/errors.ts` 定义 `ApiError`、`isApiError`、`errorMessage`；解析错误体时容忍
非 JSON，`request_id` 依次取响应体、`x-request-id` 头、本地生成值。

### 4.2 Schema

`src/api/schemas.ts` 用 zod 覆盖全部响应实体：meta/status、label、project、
subtask_progress、issue（`parent_id / parent / subtask_progress` 带默认值，
兼容旧后端）、issue 列表、move 结果与 sibling updates、comment、activity、
search hit、batch 结果、agent/probe/test、run/run list（`queue_position` 可选）、
run event。文件末尾统一导出 `z.infer` 类型，组件只使用这些类型。

### 4.3 资源函数与 Query Key

每个资源一个文件：`issues.ts`、`labels.ts`、`projects.ts`、`comments.ts`、
`activity.ts`、`search.ts`、`agents.ts`、`runs.ts`、`meta.ts`。函数只负责拼路径、
参数与 schema，不做业务判断。`issues.ts` 还将筛选对象序列化为逗号分隔查询参数
（`toIssueQuery`），并集中定义 `IssueSortKey`、`IssueFilters`、`MoveIssueInput`、
`BatchPatch`。

`api/keys.ts` 的每个 key 都包含 tenantId，防止将来切换租户或多窗口时串缓存：

```ts
["meta", tenantId]
["issues", tenantId, filters]
["issue", tenantId, id]
["issue-children" | "issue-comments" | "issue-activity", tenantId, id]
["labels" | "projects" | "agents", tenantId]
["runs", tenantId, "active"]
["runs", tenantId, "issue", issueId]
["search", tenantId, q, limit]
```

前缀失效（如 `["issues", tenantId]`）用于写操作后的列表刷新。

### 4.4 SSE

`api/events.ts` 用 `fetch` 读取 `/api/events/stream`，因为浏览器 `EventSource`
无法附加 Bearer 头。实现要点：

- `response.body.getReader()` + `TextDecoder(stream: true)`，按 `\n\n` 切帧；
- `parseEventBlock` 解析 `event:` 与多行 `data:`，无效 JSON 保留原文；
- 本文件只负责一次连接；重连、退避与事件分发在 `useRuns.ts`。

## 5. 数据流与缓存

### 5.1 服务端状态

全部服务端状态由 `@tanstack/vue-query` 管理，Pinia 不保存 issue/meta 副本。查询
参数一致地进入 query key，避免「输入框已变、旧请求回填」的竞态：

- meta、labels、projects 的 `staleTime` 为 5 分钟；
- 看板列表每 60 秒兜底刷新，并允许窗口聚焦刷新；
- 健康检查每 15 秒轮询，任一查询失败即进入只读横幅状态；
- 运行与智能体每 15 秒轮询兜底 SSE。

### 5.2 失效策略

集中在 `useRuns.ts` 的 SSE 事件处理：

| 事件 | 处理 |
| --- | --- |
| `snapshot` | 失效 issues、labels、activeRuns，以及当前打开任务的详情/评论/活动/子任务 |
| `issue.updated` | 写入 `keys.issue`，失效 issues 前缀、评论、活动 |
| `comment.updated` | 失效评论与活动 |
| `run.updated` / `run.log` | 更新运行缓存；日志进入 `runStore` |
| `board.changed` | 按 snapshot 同样失效，覆盖另一进程写入 |
| `resync` | 重取活动运行，并对已跟踪运行按 `lastSeq` 重放 |

业务写操作（创建、编辑、归档、移动、批量、评论）采用「先乐观更新、再后台
`reconcile()` 重取」：失败时回滚，422 时保留用户输入并展示字段错误。

### 5.3 乐观更新与缓存工具

`features/board/issueCache.ts` 统一维护列表与单条缓存：

- `IssueListCache = { items, total }`；
- `patchCachedIssue` 同时写 `["issues", ...]` 与 `["issue", t, id]`；
- `mirrorIssues`、`removeFromCache`、`replacePlaceholder` 用于新建占位卡与归档；
- `issueFromList` 让详情面板可从列表派生单条，减少首屏等待。

## 6. Pinia 与本地持久化

### 6.1 `stores/ui.ts`

只保存 UI 状态与本地偏好：打开的创建器/编辑器/归档确认/详情面板、键盘选中、
拖拽悬停列、动作错误横幅、批量选中的 id 与 Shift 锚点，以及：

- `filter`：启动时从 URL 查询串解析（`parseFilter`），`useBoard` 变更后写回
  URL，刷新或分享链接可恢复同一视图；
- `hiddenColumns`：`localStorage["lighthouse-task-board.hiddenColumns"]`，至少
  保留 3 列可见；
- `savedViews`、`layout`、`tableColumns`、`tableSort`、`tableGrouping`：分别持久化
  在 `lighthouse-task-board.views / layout / tableColumns / tableSort /
  tableGrouping`。

所有 localStorage 读写都包 try/catch，解析失败回退默认值；服务端返回的元数据
变化时 `ensureVisibleColumns` 会清理已不存在的列。

### 6.2 共享纯逻辑

- `shared/boardFilters.ts`：`BoardFilter` 的规范化、URL 解析/序列化、筛选
  相等判断、与 API `IssueFilters` 的互转。
- `shared/boardViews.ts`：内置「全部/未完成/已完成」视图（按状态类别生成）、
  用户视图存取、列显隐的 sanitize/toggle、视图匹配。
- `shared/issueTable.ts`：表格列定义、排序循环、分组、Shift 范围选择、日期
  格式化、批量结果摘要。
- `shared/priority.ts`：优先级的中英文名与颜色映射。

这些模块不依赖 Vue，可直接单元测试。

## 7. 看板页面

### 7.1 页面组成

`features/board/BoardPage.vue` 组装：

- 工具栏：`SearchBar`、看板/表格切换、项目入口、设置入口、新建；
- `FilterBar`：状态/优先级/项目/标签多选、关键词、视图保存与应用、列显隐；
- 状态横幅：只读、动作错误、运行错误、批量结果；
- 主体：`BoardColumn` 列表或 `IssueTable`；骨架屏、空看板、无匹配三种空态；
- 覆盖层：`IssuePanel`、`ProjectManager`、归档确认；
- 快捷键（输入控件或面板打开时让位）：`Esc`、`/` 聚焦搜索、`J/K` 移动选中、
  `Enter` 打开、`C` 新建。

### 7.2 `useBoard.ts`

页面级编排器，负责：

- 查询：api-config、health、meta、issues（按筛选）、labels、projects、子任务、
  评论、活动；表格布局时附带排序参数；
- 派生：`columns`（`boardGroups.buildColumns`）、`filtered`、`tableRows`；
- 写操作：创建/编辑/归档/移动/批量/标签/项目/子任务/评论，包含乐观更新、
  回滚、422 字段错误与后台重取；
- 拖拽：`boardDrops` 计算落点，`moveChains` 保证同一卡片的移动串行，筛选状态
  下用未过滤的整列数据补齐锚点；
- 视图：保存/应用/删除本地视图，URL 同步；
- 只读判定：任一基础查询失败即 `readOnly`，页面禁用写入口并提示。

### 7.3 分组与拖拽

`boardGroups.ts`：

- 按 `meta.statuses` 顺序建列，空列保留；未知状态追加到末尾；meta 为空时由
  现有 issue 推导；
- `sortByPosition` 先按 `position`、再按 `id`，与后端排序一致；
- `isOverdue` 基于本地日期与 `due_date`。

`boardDrops.ts`：

- `PositionStep = 1024`，与后端位置算法对齐；
- `resolveDrop` 输入源列、目标列、目标 index，输出
  `move / noop / stale` 与 `before_id/after_id`（分别对应落点上方与下方卡片）；
- 目标 index 会钳制到合法范围；筛选隐藏邻居时用完整列数据求锚点；
- `applyDrop` 本地计算中点位置（或 ±1024）先渲染；`applyMoveResult` 用后端返回
  的 `status/position/revision` 与 `sibling_updates` 校正；`rollbackPlacement`
  在失败时恢复。

`BoardColumn.vue` 使用 `vue-draggable-plus`（SortableJS）的 `useDraggable`：

- `draggable: "article.card"`，`filter: "button,input,select,textarea,a"`，
  `forceFallback: true`，`group: { name: "board" }`；
- `onEnd` 从 `data-issue-id` 与 `newDraggableIndex` 生成 drop，并清理跨列拖动
  留下的源 DOM 残留；
- 250ms 内忽略拖拽尾随的 click，避免拖动结束误开详情。

`IssueCard.vue` 展示编号、运行徽标、优先级、项目色、逾期、标签（最多 3 个 +
计数）、运行/编辑/归档按钮，并支持标题内联编辑（200 字符、Esc 取消）。

### 7.4 搜索与批量

- `SearchBar.vue`：200ms 防抖调用 `keys.search`；`↑/↓/Enter/Esc` 导航；`/`
  聚焦；结果用 `v-html` 渲染后端已转义、仅含 `<mark>` 的摘要，前端不再转义。
- `IssueTable.vue`：列显隐/排序/分组，单选 + Shift 范围 + 全选；批量栏支持
  改状态、改优先级、替换标签、归档（二段确认）与清除选择；结果按
  `updated / unchanged / skipped` 汇总，被跳过的行保持选中。
- `ProjectManager.vue`：项目 CRUD 弹窗，颜色 `#RRGGBB` 校验，默认项目不可删，
  错误码映射为中文提示。

## 8. 任务详情面板

`IssuePanel.vue` 接收父级注入的 issue、标签、项目、子任务、评论、活动与运行数据，
不自行发查询。关键实现：

- 标题/描述/优先级/项目/截止日期/标签编辑走 `useIssueDraft` 的本地草稿；
  状态修改走独立的 `change-status` 回调（`PATCH` 不接受 `status`）。
- `useIssueDraft.ts`：
  - 500ms 防抖保存；`saveChain` 串行提交，避免旧请求覆盖新值；
  - 提交带 `expected_revision`；成功采纳服务端规范化副本，请求期间继续输入则
    再排一次；
  - 422 保留输入与字段错误并重新置脏；其他错误恢复上次保存值；
  - `dirty` 的标签比较按集合，顺序变化不算修改；
  - `flush()` 在移动状态、归档、关闭面板与组件卸载前调用；保存失败时拒绝移动。
- `IssueFields.vue`：字段级校验（标题 200、描述 20000）优先于服务端错误；项目
  列表未加载时保留当前项显示。
- `CommentTimeline.vue`：顶层评论与活动按 `created_at`、再按 id 合并；回复按
  `parent_id` 分组、只允许一层；活动按 `created/updated/moved/archived` 生成
  中文描述。
- `CommentCard.vue`：仅 `author_type === "user"` 的评论可编辑/删除；支持回复。
- `SubtaskSection.vue`：父任务引用（含已归档标记）、直接子任务进度条、子任务
  列表与单行新建。
- `LabelPicker.vue`：标签选择、新建、重命名、删除（二段确认）；删除后同步草稿。

面板内「通过」只在 `in_review` 时出现，把任务移到 `done`；这是人类验收入口，
运行成功只会把任务送回 `in_review`。

## 9. 运行面板与实时日志

### 9.1 `runStore.ts`

Pinia store `"runs"` 保存每个运行的事件缓冲：

- `MAX_RUN_EVENTS = 2000`，`MAX_TRACKED_RUNS = 20`，超出淘汰最旧；
- `merge` 按 `seq` 去重排序并截尾；`append` 忽略未跟踪运行与 `seq <= lastSeq`；
- `lastSeq` 用于断线后 `?after_seq=` 回放。

### 9.2 `useRuns.ts`

- 查询：agents（15s）、activeRuns（`queued/running`，15s 轮询兜底）、指定任务的
  运行历史；
- 派生：`activeRunByIssue`、`badgeRunByIssue`（含终态，按 `updated_at` 取最新）、
  `currentRun`、`eventsFor`、`loadEvents`；
- SSE：单连接循环 + `AbortController` + generation 计数防止旧连接回写；断线
  退避 `min(30s, 500ms × 2^n)`；重连后先取 snapshot，再按 `lastSeq` 回放；
- 事件处理与缓存失效见 §5.2；`acceptRun` 用 `updated_at` 拒绝过期响应；
- `start/cancel/followUp` 写后更新缓存，并把后端错误码映射为中文提示。

### 9.3 组件

- `RunPanel.vue`：运行列表与详情、取消（二段确认，仅当前活动运行）、重跑、
  续聊输入（`Ctrl/Cmd+Enter` 发送）、历史前 10 条、时长/费用/分支/错误码；
  `canFollowUp` 要求父运行终态、有 `session_id`、任务无活动运行且页面非只读。
- `RunTimeline.vue`：把事件展开为 assistant 文本/工具调用、tool_result、delta、
  result、init、stderr、raw、warning 等行；单行截断 500 字；固定行高 22px 的
  窗口化渲染（视口 240px、overscan 8），自动跟随底部并提供「回到底部」。
- `RunBadge.vue`：排队中显示 `第 N 位`，运行中、取消中、成功/失败/已取消
  各自状态；运行中带脉冲动画。
- `RunButton.vue`：无活动运行时弹出智能体选择（启用且 CLI 可用），展示风险
  提示；没有可用智能体时引导去设置。

## 10. 设置页

`SettingsPage.vue` 左侧智能体列表、右侧表单：名称、运行时（固定
`claude-code`）、仓库路径、模型、权限模式（`plan / acceptEdits / dontAsk`）、
最大轮次、超时、并发、预算、CLI 路径、启用。实现要点：

- 首次启用需风险确认；「测试连接」二段确认并提示可能产生费用；
- 「探测 CLI」展示已安装/版本/路径或错误码；
- 字段错误码映射为中文；保存时空字符串转 `null`；
- 删除二段确认；`useAgents.ts` 负责 `keys.agents` 查询与写后失效。

## 11. 样式组织

- 无 UI 组件库与 CSS Modules；`app.css` 定义 `:root` 设计 token
  （页面/表面/边框/文本/弱化/强调/危险等），`prefers-color-scheme: dark`
  覆盖为深色值；`:focus-visible` 统一描边，`prefers-reduced-motion` 关闭动画。
- 每个 SFC 使用 `<style scoped>`；仅 SortableJS 生成的类与跨组件卡片状态使用
  `:deep()`。实体颜色（状态、优先级、标签、项目）以内联 style 绑定。
- 响应式断点 700px / 760px；看板列固定宽度、横向滚动，列内纵向滚动且列头固定。

## 12. 测试

20 个 `*.spec.ts`，分三类：

1. **API 层**：`vi.stubEnv` 注入 `VITE_*` 并 `resetApiConfig()`，
   `vi.stubGlobal("fetch", mock)` 返回 `Response`，断言 URL、方法、头、body 与
   错误码；`events.spec.ts` 用假 reader 分块验证 SSE 解析。
2. **纯逻辑 / 组合式**：`boardDrops`、`boardGroups`、`boardFilters`、
   `boardViews`、`issueTable`；`useIssueDraft`（防抖、串行、回滚、422、flush、
   syncFrom、标签集合比较）；`useRuns`（重放起点、终态徽标、过期响应拒绝、
   续聊、失效、断线重连）。
3. **组件**：`mount` 时提供独立的 Pinia 与 `QueryClient`（`retry: false`），
   `vi.hoisted` + `vi.mock` 替换 API 模块；`BoardPage.spec.ts` 额外实现内存版
   `FakeBackend`，覆盖分组、创建/编辑/归档/422、跨列与同列拖拽、筛选锚点、
   键盘、面板自动保存、标签、快捷键、搜索、URL 恢复、视图、子任务、评论、
   表格批量与运行入口；另覆盖 IssueTable、ProjectManager、RunPanel、
   RunTimeline、RunButton、SettingsPage。

运行方式：`npm test`（Vitest run）。组件测试在 `afterEach` 卸载以避免
SortableJS 监听泄漏。

## 13. 扩展指南

- **新增接口**：先在 `api/schemas.ts` 加 zod schema 与推导类型，再在对应资源
  文件加函数，最后在 `api/keys.ts` 注册 query key；组件不直接 `fetch`。
- **新增服务端字段**：schema 给默认值以兼容旧后端；只读字段不需要 UI 改动。
- **新增界面区域**：放 `features/<area>/`，页面级编排放 `useXxx.ts`，纯逻辑
  放 `shared/` 并补单元测试。
- **写操作**：遵循「缓存快照 → 乐观更新 → 失败回滚 / 422 展示 → 后台
  `reconcile`」模式；会改变任务状态的写操作需考虑运行徽标与筛选缓存。
- **SSE 新事件**：在 `api/events.ts` 的类型注释与 `useRuns.handleEvent` 中同时
  登记，并明确要失效的 query key。
- **禁止**：在 Vue 中实现后端业务规则（编号、位置重排、状态机、运行回收）、
  在 `platform/tauri.ts` 之外调用 `invoke`、绕过 `apiFetch` 发请求。

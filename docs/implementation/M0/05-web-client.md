# M0-05 · Web 客户端骨架

| 项 | 内容 |
|---|---|
| 所属阶段 | M0 |
| 依赖 | M0-03、M0-04 |
| 预计 | 1.5 天 |
| 对应需求 | FR-01、FR-04、FR-08、NFR-10 |
| 对应设计 | [§6](../../task-board-design.md#6-前端设计) |
| 状态 | [x] 已完成 |

## 目标

- Vue Query + Pinia + `apiFetch` 打通后端。
- 列表页按状态分组显示任务。
- 新建 / 编辑 / 归档。
- 加载、空态、错误横幅。
- 硬性边界：除 `platform/tauri.ts` 外无 `invoke`。

## 涉及文件

```
src/platform/tauri.ts
src/api/{client,config,errors,schemas,keys,issues,meta}.ts
src/features/board/{BoardPage,BoardColumn,IssueCard,IssueCreator}.vue
src/features/board/{boardGroups,priority,useBoard}.ts
src/stores/ui.ts
src/app.css
src/main.ts
```

## 步骤

1. `platform/tauri.ts` 只封装 `invoke("api_config")`。
2. `apiFetch`：
   - 注入 `Authorization`、`X-Tenant-ID`、`X-Request-Id`；
   - 非 2xx 解析错误体抛 `ApiError`；
   - 2xx 用 zod `safeParse`，失败降级并记录。
3. `keys.ts` 包含 `tenantId`。
4. `BoardPage`：`useQuery(meta)` + `useQuery(issues)`；按状态分组渲染。
5. 新建：列头“+”与顶部按钮；创建后更新缓存。
6. 归档：二次确认；成功移除缓存。
7. 错误横幅：健康检查失败或查询连续失败时显示“重试”。

## 验收

- [x] 启动后能看到按状态分组的任务。
- [x] 新建任务立即出现在对应列。
- [x] 编辑标题/优先级/日期后列表同步。
- [x] 归档后卡片消失，重启仍不出现。
- [x] 后端不可用时显示横幅与重试，不白屏。
- [x] `rg "invoke\\(" src --glob '!src/platform/**'` 无结果。

## 测试

- Vitest + mock client：分组、空态、错误态、乐观更新。
- 手动：停掉后端 → 横幅；恢复 → 重试成功。

## 验证记录

- `npm run build`：`vue-tsc --noEmit` 与 `vite build` 通过（201 模块）。
- `npm test`（Vitest 5 + happy-dom）：25 个用例通过，覆盖 `apiFetch` 注入三枚请求头、非 2xx 转 `ApiError`（含 `fields` 与 `request_id`）、2xx schema 不匹配时降级、分组与去重列（含 meta 缺失时从 issues 推导列）、空态、错误横幅与重试、新建（乐观占位 → 后端结果 → 后台 `refetch` 对账）、422 保留输入、归档二次确认、归档失败回滚、行内编辑保存、编辑自动聚焦标题、Esc 取消不提交、422 保留用户输入。
- 真实后端联调（`server --port 17830`，一次性脚本，未入库）：`/api/health`、`/api/meta`、列表、创建、`PATCH`（`expected_revision`）、`GET` 详情、`DELETE` 归档均按 zod schema 校验通过；空白标题返回 422 `validation_failed` 且 `fields.title = required`。
- 真实 `BoardPage` + 真实后端：7 列渲染、任务落列正确、无横幅；停掉后端后 3 秒内出现“本地 API 不可用”横幅与“重试”，不白屏、不误显示空看板；重启后端并点“重试”后横幅消失、列恢复、只读标记消失。
- 错误凭证（401）单独提示为“API 凭证被拒绝”，与“后端不可用”区分。
- `rg "invoke\\(" src --glob '!src/platform/**'`：无结果。

## 说明

- 浏览器调试需要同时设置 `VITE_API_URL`、`VITE_API_TOKEN`、`VITE_TENANT_ID`；Tauri 内只走 `api_config`。独立 `server` 的 token 由 `API_TOKEN`/`--token` 或同目录 `api-token` 文件提供。
- 行内编辑卡片是 M0-05 的编辑入口；`M2-01` 的详情侧栏会替换它，`PATCH` 契约保持不变。
- 创建与归档的 `total` 以服务端返回的数据为准，写成功后后台 `refetch` 对账，避免乐观更新与真实计数漂移。
- 新建与编辑（除标题/优先级/日期外）不进入 Pinia；服务器状态只存于 Vue Query。

## 风险

- 开发模式不要依赖固定端口：Tauri 内用 `api_config`；浏览器调试用 `VITE_API_URL`。
- `tenantId` 必须进 Query key，否则未来切换租户会读到旧缓存。
- 加载态判定同时等待 config、meta、issues 三个查询；任一慢查询都会推迟首屏。健康检查单独轮询（15s），避免把后端故障拖到用户手动刷新才可见。

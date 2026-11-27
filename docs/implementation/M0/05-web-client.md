# M0-05 · Web 客户端骨架

| 项 | 内容 |
|---|---|
| 所属阶段 | M0 |
| 依赖 | M0-03、M0-04 |
| 预计 | 1.5 天 |
| 对应需求 | FR-01、FR-04、FR-08、NFR-10 |
| 对应设计 | [§6](../../task-board-design.md#6-前端设计) |
| 状态 | [ ] 未开始 |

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
src/features/board/{BoardPage.vue,IssueCard.vue}
src/stores/ui.ts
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

- [ ] 启动后能看到按状态分组的任务。
- [ ] 新建任务立即出现在对应列。
- [ ] 编辑标题/优先级/日期后列表同步。
- [ ] 归档后卡片消失，重启仍不出现。
- [ ] 后端不可用时显示横幅与重试，不白屏。
- [ ] `rg "invoke\\(" src --glob '!src/platform/**'` 无结果。

## 测试

- Vitest + mock client：分组、空态、错误态、乐观更新。
- 手动：停掉后端 → 横幅；恢复 → 重试成功。

## 风险

- 开发模式不要依赖固定端口：Tauri 内用 `api_config`；浏览器调试用 `VITE_API_URL`。
- `tenantId` 必须进 Query key，否则未来切换租户会读到旧缓存。

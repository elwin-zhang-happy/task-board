# 实施文档索引

本目录把 [实施任务清单](../task-board-plan.md) 拆成可独立执行的实现单元。**一个文档对应一个 PR**，按依赖顺序推进。

- 需求：[kanban-requirements.md](../kanban-requirements.md)
- 设计：[task-board-design.md](../task-board-design.md)
- 路线图：[task-board-plan.md](../task-board-plan.md)

## 通用完成定义（DoD）

每个文档完成时必须满足：

- [ ] 代码通过 `npm run build` / `cargo test` / `cargo clippy --all-targets --all-features -- -D warnings` / `cargo fmt --check`
- [ ] 新增或修改的接口有集成测试
- [ ] 租户隔离：所有查询带 `tenant_id`，有跨租户 404 与跨租户关联测试
- [ ] 业务只走 HTTP；`src/` 除 `platform/tauri.ts` 外无 `invoke(`
- [ ] `crates/backend` 不依赖 `tauri`
- [ ] 错误路径有可见反馈（前端不白屏）
- [ ] 相关文档同步更新

## 依赖顺序

```
M0-01 → M0-02 → M0-03 → M0-04 → M0-05
                                  └─→ M1-01 → M1-02 → M2-01
                                                        ├─→ M3-01 → M3-02 → M5-01
                                                        │                    └─→ M5-02
                                                        ├─→ M4-01
                                                        ├─→ M4-02
                                                        └─→ V1.1-01 → V1.1-02 → V1.1-03 → V1.1-04 → V1.1-05
```

M3 与 M4 在 M2 之后可并行；M5 依赖 M3-02；V1.1 排在 v0.3 之后，整体需要 M2 与 M4-02（评论表）。V1.1-01~03 可在 M4-02 前做，V1.1-04 起需要评论表；若提前 V1.1，必须先把 M4-02 的评论表迁移提前。

发布映射：M3 → v0.1；M5 → v0.2；M4（子任务/评论）+ 项目（另起文档）→ v0.3；M4/M5 的编号不代表发布顺序。

## 文档清单

### M0 基础

| 编号 | 文档 | 目标 | 依赖 |
|---|---|---|---|
| M0-01 | [Cargo workspace 与 backend 骨架](M0/01-workspace-and-backend.md) | 两个 crate、健康检查、可独立运行 | 无 |
| M0-02 | [数据库、租户与状态种子](M0/02-database-tenant.md) | SQLite、迁移、TenantId、中间件 | M0-01 |
| M0-03 | [httpd 插件与 api_config](M0/03-httpd-api-config.md) | 插件托管、端口、token、退出 | M0-02 |
| M0-04 | [Issue API](M0/04-issue-api.md) | CRUD、编号、校验、meta | M0-02 |
| M0-05 | [Web 客户端骨架](M0/05-web-client.md) | apiFetch、Query、列表页 | M0-03、M0-04 |

### M1 看板

| 编号 | 文档 | 目标 | 依赖 |
|---|---|---|---|
| M1-01 | [Move API 与 position](M1/01-move-api.md) | 跨列移动、排序、重平衡 | M0-04 |
| M1-02 | [看板 UI 与拖拽](M1/02-board-ui.md) | 列、卡片、拖拽、乐观更新 | M1-01、M0-05 |

### M2 详情

| 编号 | 文档 | 目标 | 依赖 |
|---|---|---|---|
| M2-01 | [任务详情侧栏](M2/01-issue-detail.md) | 字段编辑、自动保存、归档、C/Esc | M1-02 |

### M3 组织

| 编号 | 文档 | 目标 | 依赖 |
|---|---|---|---|
| M3-01 | [标签（项目延后）](M3/01-labels-projects.md) | 标签 CRUD；项目延后到 v0.3 | M2-01 |
| M3-02 | [筛选与本地视图](M3/02-filters-views.md) | 查询参数、URL/localStorage 视图 | M3-01 |

### M4 协作

| 编号 | 文档 | 目标 | 依赖 |
|---|---|---|---|
| M4-01 | [子任务与完成度](M4/01-subtasks.md) | 父子层级、递归查询 | M2-01 |
| M4-02 | [评论与活动](M4/02-comments-activity.md) | 评论线程、活动日志 | M2-01 |

### M5 效率

| 编号 | 文档 | 目标 | 依赖 |
|---|---|---|---|
| M5-01 | [搜索与快捷键](M5/01-search-shortcuts.md) | FTS5、键盘操作 | M3-02 |
| M5-02 | [表格视图与批量](M5/02-table-batch.md) | 表格、批量编辑 | M3-02 |

### V1.1 本地执行

| 编号 | 文档 | 目标 | 依赖 |
|---|---|---|---|
| V1.1 | [执行层总览](V1.1/README.md) | 范围、顺序、安全门 | M2-01 + M4-02 |
| V1.1-01 | [配置与探测](V1.1/01-config-probe.md) | agent 配置、CLI 探测 | M2-01 |
| V1.1-02 | [运行队列](V1.1/02-run-queue.md) | run 表、队列、并发、取消 | V1.1-01 |
| V1.1-03 | [worktree 与 CLI 运行时](V1.1/03-worktree-runtime.md) | 隔离、spawn、NDJSON | V1.1-02 |
| V1.1-04 | [事件流与状态回写](V1.1/04-events-status.md) | run_event、SSE、评论 | V1.1-03 + M4-02 |
| V1.1-05 | [运行面板](V1.1/05-run-ui.md) | 触发、日志、取消、历史 | V1.1-04 |

## 横切规则

1. **所有业务走 HTTP**：Tauri 只做壳；唯一允许的 invoke 是 `api_config`。
2. **租户从第一天开始**：表、索引、唯一约束、repo 签名、Query key 都带 `tenant_id`。
3. **服务器模式不以 `X-Tenant-ID` 授权**：租户来自认证声明。
4. **先写测试再接 UI**：每个后端接口先有 `oneshot` 测试。
5. **不引入第二套路由**：插件与独立 `axum::serve` 共用 `router(state)`。

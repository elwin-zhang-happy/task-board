# 任务看板 — 实施路线图

> 本文件只保留路线图与横切规则；具体实现已拆分到 [docs/implementation/](implementation/README.md)，一个文档对应一个 PR。
> 范围：**MVP 为单机本地看板**；V1.1 本地 Claude Code 执行。
> 架构：**Tauri 2 只是壳 + `tauri-plugin-httpd` 托管 Axum + SQLite；所有业务走 HTTP。**
> 租户：**所有业务表从第一版带 `tenant_id`**；MVP 单租户。
> 关联：[需求文档](kanban-requirements.md) · [技术设计](task-board-design.md) · [实现文档索引](implementation/README.md)。

## 变更记录

- 2026-11-27：架构改为 Axum 后端 + 前后端 HTTP 分离。
- 2026-11-27：新增 V1.1 本地 Claude Code 执行。
- 2026-11-27：确定 `tauri-plugin-httpd`、Tauri 仅壳、`tenant_id` 从第一天开始。
- 2026-11-27：实施清单拆分为 `docs/implementation/` 下的独立文档。

## 文档索引

| 阶段 | 文档 | 目标 |
|---|---|---|
| M0-01 | [Cargo workspace 与 backend 骨架](implementation/M0/01-workspace-and-backend.md) | 两个 crate、健康检查、可独立运行 |
| M0-02 | [数据库、租户与状态种子](implementation/M0/02-database-tenant.md) | SQLite、迁移、TenantId |
| M0-03 | [httpd 插件与 api_config](implementation/M0/03-httpd-api-config.md) | 插件托管、端口、token、退出 |
| M0-04 | [Issue API](implementation/M0/04-issue-api.md) | CRUD、编号、校验 |
| M0-05 | [Web 客户端骨架](implementation/M0/05-web-client.md) | apiFetch、Query、列表页 |
| M1-01 | [Move API 与 position](implementation/M1/01-move-api.md) | 跨列移动、排序、重平衡 |
| M1-02 | [看板 UI 与拖拽](implementation/M1/02-board-ui.md) | 列、卡片、拖拽、乐观更新 |
| M2-01 | [任务详情侧栏](implementation/M2/01-issue-detail.md) | 字段编辑、自动保存、归档、C/Esc |
| M3-01 | [标签（项目延后）](implementation/M3/01-labels-projects.md) | 标签 CRUD；项目延后到 v0.3 |
| M3-02 | [筛选与本地视图](implementation/M3/02-filters-views.md) | 查询参数、URL/localStorage 视图 |
| M4-01 | [子任务与完成度](implementation/M4/01-subtasks.md) | 父子层级、递归查询 |
| M4-02 | [评论与活动](implementation/M4/02-comments-activity.md) | 评论线程、活动日志 |
| M5-01 | [搜索与快捷键](implementation/M5/01-search-shortcuts.md) | FTS5、键盘操作 |
| M5-02 | [表格视图与批量](implementation/M5/02-table-batch.md) | 表格、批量编辑 |
| V1.1 | [执行层总览](implementation/V1.1/README.md) | 范围、顺序、安全门 |
| V1.1-01 | [配置与探测](implementation/V1.1/01-config-probe.md) | agent 配置、CLI 探测 |
| V1.1-02 | [运行队列](implementation/V1.1/02-run-queue.md) | run 表、队列、并发、取消 |
| V1.1-03 | [worktree 与 CLI 运行时](implementation/V1.1/03-worktree-runtime.md) | 隔离、spawn、NDJSON |
| V1.1-04 | [事件流与状态回写](implementation/V1.1/04-events-status.md) | run_event、SSE、评论 |
| V1.1-05 | [运行面板](implementation/V1.1/05-run-ui.md) | 触发、日志、取消、历史 |

## 推进顺序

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

发布映射：M0–M2 内部使用；M3 → v0.1；M5 → v0.2；M4（子任务/评论）+ 项目（另起文档）→ v0.3；V1.1 在 v0.3 后或按需提前。M4/M5 的编号不代表发布顺序。

## 横切规则

1. **Tauri 只是壳**：`src-tauri` 只做插件、端口、`api_config` 与窗口；业务一律 HTTP。
2. **唯一 invoke**：`src/platform/tauri.ts` 的 `api_config`；其他位置禁止 `invoke(`。
3. **backend 不依赖 tauri**：`cargo tree -p task-board-backend` 不得出现 tauri。
4. **租户从第一天开始**：表、索引、唯一约束、repo 签名、Query key 都带 `tenant_id`。
5. **租户不作授权依据**：服务器模式从认证声明取租户，`X-Tenant-ID` 只做一致性校验。
6. **同一 Router 两种托管**：插件与独立 `axum::serve` 共用 `router(state)`。
7. **SQLite 单写者**：WAL + `BEGIN IMMEDIATE`；写操作串行。
8. **业务只存在于后端**：前端不复制状态机、编号、排序规则。
9. **先测试后 UI**：后端接口先有集成测试。
10. **不照抄 Multica 代码**：仅参考行为与数据模型。

## 完成定义（DoD）

每个实现文档完成时必须满足：

- [ ] `npm run build` / `cargo test` / `cargo clippy --all-targets --all-features -- -D warnings` / `cargo fmt --check` 通过
- [ ] 新接口有集成测试
- [ ] 租户隔离：查询带 `tenant_id`，跨租户 404；关联表有跨租户测试
- [ ] 业务只走 HTTP；无业务 `invoke`
- [ ] 错误路径有可见反馈
- [ ] 相关文档同步

## V1.1 — 本地 Claude Code 执行

V1.1 的完整范围、安全门与文档顺序见 [implementation/V1.1/README.md](implementation/V1.1/README.md)。需求摘要见[需求文档 §13](kanban-requirements.md#13-后续版本-v11本地-claude-code-执行需求摘要)，设计见[设计文档 §8](task-board-design.md#8-智能体执行设计v11)。

## 明确不做

- 本期不做：Agent / Run / daemon / CLI 调度（V1.1 接入，见上节）
- GitHub、Slack、飞书等集成
- 计费、席位、企业权限
- 插件体系、技能包
- 多语言、多端、实时协同编辑

## 后续变更点（服务器/多租户）

- `member` / `user` / 角色表
- 认证：JWT/session；租户来自 claim
- 数据库换 Postgres；保留 `tenant_id`
- 桌面端切换 `base_url` 连远程；SQLite 退化为离线缓存
- SSE/WebSocket 全局同步
- 租户级配置与配额

# 文档索引

本目录是 Lighthouse Task Board 的工程文档。根目录 [README](../README.md) 面向首次
接触项目的人；本文件是工程文档的入口：先在这里确认该读哪一份，再进入具体文档。

## 1. 文档地图

| 文档 | 主要读者 | 回答的问题 | 权威内容 |
| --- | --- | --- | --- |
| [features.md](features.md) | 使用者、产品、测试 | 产品现在能做什么？交互与边界是什么？ | 产品行为、状态列、默认值与用户可见约束 |
| [http-api.md](http-api.md) | 前端、agent 集成、调试 | HTTP 契约是什么？ | 路径、请求/响应字段、状态码、错误码、SSE 事件 |
| [data-model.md](data-model.md) | 后端、数据 | 数据库里有什么？约束如何保证？ | 表、索引、触发器、迁移、数据生命周期 |
| [architecture.md](architecture.md) | 全体开发者、评审 | 系统如何组成？关键数据流和取舍是什么？ | 进程模型、分层、并发/一致性、安全、部署、设计决策 |
| [backend.md](backend.md) | 后端 | 后端如何实现？ | 模块、中间件、业务规则、运行子系统 |
| [frontend.md](frontend.md) | 前端 | 前端如何实现？ | 目录、API 层、缓存与 SSE、页面与测试 |
| [desktop-cli.md](desktop-cli.md) | 桌面端、agent 接入 | Tauri 宿主、`tb` CLI 与技能怎样工作？ | 启动/托盘/sidecar、CLI 契约、技能文件、平台差异 |
| [sync.md](sync.md) | 全栈、运维 | 多设备如何同步？同步服务器如何实现和部署？ | 同步拓扑、变更捕获、HLC/合并、密钥鉴权、同步协议、服务器数据模型、v1 状态与代码地图 |
| [sync-implementation-plan.md](sync-implementation-plan.md) | 实施者、评审 | 按什么顺序改哪些文件？每步如何验收？ | 里程碑、任务 ID、测试门禁、验收剧本、部署清单 |
| [deploy/sync-server/README.md](../deploy/sync-server/README.md) | 运维 | 怎样从零部署同步服务器？ | Docker Compose/Caddy/systemd、密钥、备份、升级与恢复 |
| [framework.md](framework.md) | 新成员、评审 | 用什么技术栈？约定和扩展落点在哪？ | 依赖版本、分层与编码约定、测试与构建 |

## 2. 推荐阅读路径

- 了解产品：根目录 [README](../README.md) → [features.md](features.md)
- 改后端：[architecture.md](architecture.md) §2–§6 → [backend.md](backend.md) →
  [data-model.md](data-model.md) → [http-api.md](http-api.md)
- 改前端：[architecture.md](architecture.md) §4–§5 → [frontend.md](frontend.md) →
  [http-api.md](http-api.md)
- 接 agent 或桌面：[desktop-cli.md](desktop-cli.md) →
  [SKILL.md](../skills/lighthouse-task-board/SKILL.md) → [http-api.md](http-api.md)
- 做多设备同步或部署同步服务器：[sync.md](sync.md) →
  [architecture.md](architecture.md) §8–§11
- 开始实施同步：[sync.md](sync.md) →
  [sync-implementation-plan.md](sync-implementation-plan.md)
- 做验收或联调：[features.md](features.md) → [http-api.md](http-api.md) →
  [framework.md](framework.md) §6
- 评审或排障：[architecture.md](architecture.md) §6–§9 → 对应实现文档 →
  [desktop-cli.md](desktop-cli.md) §11

## 3. 单一事实来源

同一事实只在一处详细描述，其他文档链接过去：

| 主题 | 权威文档 |
| --- | --- |
| 产品行为、状态列、用户可见默认值 | [features.md](features.md) |
| HTTP 路径、字段、错误码、SSE 事件 | [http-api.md](http-api.md) |
| 表结构、索引、触发器、迁移 | [data-model.md](data-model.md) |
| 进程模型、并发、一致性、安全、部署与设计决策 | [architecture.md](architecture.md) |
| 后端模块与业务实现细节 | [backend.md](backend.md) |
| 前端目录、缓存、交互实现细节 | [frontend.md](frontend.md) |
| 多设备同步拓扑、协议、服务器与部署 | [sync.md](sync.md) 与 [deploy/sync-server/README.md](../deploy/sync-server/README.md) |
| 同步实施顺序、任务拆分、测试门禁与部署清单 | [sync-implementation-plan.md](sync-implementation-plan.md) |
| Tauri 宿主、`tb` CLI、技能契约 | [desktop-cli.md](desktop-cli.md) 与 [skills/lighthouse-task-board/](../skills/lighthouse-task-board/SKILL.md) |
| 技术栈版本、目录与编码约定、扩展落点 | [framework.md](framework.md) |

代码是最终事实来源；文档与代码冲突时，以代码为准，并在同一个改动里修正文档。

## 4. 维护约定

- 改接口：先改 [http-api.md](http-api.md)，再同步 `src/api/schemas.ts` 与 `tb` 契约。
- 改 schema：先改迁移，再改 [data-model.md](data-model.md) 与 [http-api.md](http-api.md)
  的字段说明。
- 改产品行为：先改 [features.md](features.md)，再改实现并更新 [frontend.md](frontend.md)
  或 [backend.md](backend.md)。
- 改进程/安全/并发模型：更新 [architecture.md](architecture.md)；实现细节放对应实现文档。
- 文档之间用相对链接；Mermaid 图在 GitHub、GitLab 与支持的编辑器中渲染。
- 不在多份文档里复制同一段细节；需要时链接到权威文档。
- 文档-代码同步标记与待办见 [code-change-markers.md](code-change-markers.md)。

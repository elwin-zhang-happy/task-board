---
name: task-board-cards
description: 在本地 Task Board 上创建、读取和流转卡片：建卡必须写完整验收清单；开工移入进行中（in_progress），只做测试/验收移入待验收（in_review），验收全部通过移入已完成（done）；用评论记录证据。禁止归档——归档由人手动完成。Use when an agent is asked to file a task-board card, read a card's requirements and acceptance criteria, move cards between 进行中/待验收/已完成, or record results. Do not use for archiving or deleting cards.
---

# Task Board 卡片工作流

给 Claude Code、Codex 等命令行 agent 用。所有操作走本地回环 HTTP API
（Axum + SQLite），通过随附的 `scripts/tbcard` 完成。脚本是单文件 Python 3，
只用标准库，无第三方依赖。

卡片引用 `<card>` 支持三种写法：UUID、`#12`、`12`（卡片编号）。

下文的 `scripts/tbcard` 路径相对于本 skill 目录。从仓库根目录执行时用
`skills/task-board-cards/scripts/tbcard`；`.claude/skills` 和 `.agents/skills`
都是指向 `skills/` 的符号链接，几种路径等价。装到全局 skill 目录时用其绝对路径。

## 配置

`tbcard` 按顺序解析连接信息：

| 项 | 环境变量 | 默认 |
| --- | --- | --- |
| 地址 | `TASK_BOARD_API_URL`，其次 `TASK_BOARD_PORT` | 探测 `127.0.0.1:17820–17839` |
| token | `TASK_BOARD_API_TOKEN`，其次 `TASK_BOARD_TOKEN_FILE`，其次向上查找 `api-token` | — |
| 租户 | `TASK_BOARD_TENANT_ID` | `00000000-0000-0000-0000-000000000001` |
| 硬超时 | `TASK_BOARD_TIMEOUT` | `60s`（1–600） |
| 输出上限 | `TASK_BOARD_MAX_OUTPUT_BYTES` | `1 MiB` |
| 审计日志 | `TASK_BOARD_AUDIT_LOG` | 关闭 |
| 远程地址 | `TASK_BOARD_ALLOW_REMOTE` | 禁止；只允许回环 |
| 任意读路径 | `TASK_BOARD_ALLOW_ANY_PATH` | 禁止；只读 cwd/skill/TMPDIR |

鉴权是每个请求两个头：

```http
Authorization: Bearer <api-token>
X-Tenant-ID: <tenant-uuid>
```

只接受回环地址（`127.0.0.1` / `localhost` / `::1`），并拒绝 HTTP 重定向，
避免 token 离开本机。完整的输入输出、退出码和幂等语义见 [contract.md](contract.md)。

### 启动可被 agent 访问的服务

桌面应用的 token 在进程内生成，外部 agent 读不到。要用**独立服务器**：它把 token
写到数据库同目录的 `api-token`（默认仓库根目录），`tbcard` 会自动读到。

```sh
# 仓库根目录执行；默认端口 17820，默认数据库 ./task-board.db
cargo run -p task-board-backend --bin server -- --port 17820

# 或使用已构建的二进制
./target/debug/server --port 17820
```

独立服务器可以和桌面应用打开同一个数据库（WAL 模式），但两者事件总线独立，
桌面窗口需要刷新才能看到 agent 的改动。

### 先自检

```sh
python3 scripts/tbcard doctor
```

输出地址、租户、token（打码）、健康检查和全部状态列。`token: (缺失)` 时先解决上面的服务问题。

## 建卡规范（强制）

一个卡片 = 一个可独立验收的功能。描述必须包含**这个功能的完整验收**，而不是一句话
标题。`tbcard add` 会检查描述里有「验收标准」标题和至少一个 `- [ ]` 条目，缺失就拒绝创建。

模板（`tbcard template` 可直接打印）：

```markdown
## 背景
（为什么要做；现状和问题）

## 目标
（完成后用户/系统能做什么；范围与不做什么）

## 验收标准
- [ ] （可观察行为 1：给定…当…则…）
- [ ] （正常路径）
- [ ] （失败/边界路径）
- [ ] （数据或权限约束）

## 验证方式
（具体命令、测试文件或手动步骤；期望结果）
```

验收条目要求：

- 每条都**可观察、可判定**，不要写“代码质量好”“功能正常”这类无法验证的话。
- 覆盖正常路径、失败路径、边界条件；涉及数据时写清约束。
- 把用户需求里提到的所有验收点都写进去，不要只挑一条。
- 描述上限 20,000 字符；标题 1–200 字符。

建卡：

```sh
python3 scripts/tbcard add \
  --title "登录失败后保留原页面并提示错误" \
  --desc-file - \
  --priority high \
  --status todo <<'EOF'
## 背景
现在登录失败会整页刷新，用户输入丢失。

## 目标
失败时停留当前页，显示服务端错误信息；成功仍跳转首页。

## 验收标准
- [ ] 输入错误密码提交后，页面不刷新，URL 不变
- [ ] 邮箱和密码输入框保留用户已填内容
- [ ] 错误提示显示服务端返回的 message
- [ ] 连续失败 3 次后按钮禁用 30 秒

## 验证方式
npm run build && npm run test；手动用错误密码登录两次。
EOF
```

`--status` 默认 `todo`（待开始）。需要先放待办池用 `--status backlog`。
`--label` 可重复，接受标签名或 UUID。`--parent` 建子任务。

已有同标题的未归档卡片时，`add` 默认拒绝创建并提示已有编号（best-effort 去重）；
确需重复时加 `--allow-duplicate`。

## 读取卡片

```sh
python3 scripts/tbcard show 12                 # 标题、状态、标签、完整描述
python3 scripts/tbcard show 12 --comments      # 连同评论（实现记录、讨论）
python3 scripts/tbcard show 12 --json          # 原始 JSON，便于程序处理
python3 scripts/tbcard ls                      # 全部未归档，按看板顺序
python3 scripts/tbcard ls in_progress          # 只看进行中
python3 scripts/tbcard find "登录"             # 全文搜索标题+描述
```

**动卡之前先 `show`。** 不要凭标题猜需求；验收标准和评论里常有实现约束。
需要历史时读活动：`tbcard raw GET /api/issues/12/activity`。

## 状态流转

用户说的“执行中”对应 `in_progress`（进行中），“测试中”对应 `in_review`（待验收，
列名是「待验收」但就是测试/验收阶段）。

| 场景 | 状态 | 命令 |
| --- | --- | --- |
| 开始实现 | `in_progress` | `tbcard start 12` |
| 只做测试/验收，不改实现 | `in_review` | `tbcard test 12` |
| 全部验收项通过 | `done` | `tbcard done 12` |
| 被外部问题卡住 | `blocked` | `tbcard move 12 blocked` |
| 显式指定 | 任意 | `tbcard move 12 测试中` |

```sh
python3 scripts/tbcard start 12
python3 scripts/tbcard test 12
python3 scripts/tbcard done 12
```

状态只能通过这些移动命令改。`PATCH /api/issues/{id}` 拒绝 `status` 字段；
`tbcard edit` 也不接受状态。

`tbcard move` 内部用 `POST /api/issues/batch` 单卡改状态，卡片会落到**目标列列首**，
不需要计算 `before_id`/`after_id`。只有需要精确排序时才直接调用
`POST /api/issues/{id}/move`（锚点语义见 `reference.md`）。

## 评论与收尾

```sh
python3 scripts/tbcard comment 12 "已实现，commit abc123；npm run test 全绿"
python3 scripts/tbcard comment 12 --file notes.md
```

评论不是幂等操作：每次调用都会新增一条。重试前先 `show 12 --comments` 检查，
避免重复刷评论。

移到 `done` 之前：

1. 逐条核对验收标准，全部满足；
2. 评论里写清验证证据（命令、测试结果、commit、截图路径）；
3. 再 `tbcard done <card>`。

如果只跑了测试、没有完成实现，移到 `in_review` 并评论测试结果，不要移到 `done`。

## 硬规则

1. **禁止归档。** 不要调用 `DELETE /api/issues/{id}`，不要在 batch 里传
   `archive: true`。`tbcard` 没有归档命令，`raw DELETE` 也会被拒绝。归档由人手动完成。
2. **建卡必须带完整验收。** 描述里没有验收清单的卡片不要创建；缺内容就先问清楚。
3. **先读后动。** 修改或移动前先 `show`；不要覆盖别人的描述、评论和标签。
4. **状态只走移动接口。** 不要用 PATCH 改状态，服务端会拒绝。
5. **一卡一功能。** 多个不相关的功能拆成多张卡；需要拆分时用 `--parent` 建子任务。
6. **不删除任何东西。** 不要删评论、标签或卡片；需要撤销就评论说明。
7. **只在被要求时改优先级/标题。** 不要把卡片改成与需求无关的内容。

## 错误处理

响应格式统一：

```json
{"error":{"code":"validation_failed","message":"...","fields":{"title":"required"},"request_id":"..."}}
```

| HTTP | code | 处理 |
| --- | --- | --- |
| 401 | `unauthorized` | token 不对；检查 `TASK_BOARD_API_TOKEN` / `api-token` |
| 404 | `not_found` | 卡片编号/ID 不存在，或卡片已归档 |
| 409 | `revision_conflict` | 别人先改了；重新 `show` 再操作 |
| 409 | `position_conflict` | 只有显式 `/move` 才会遇到；改用 `tbcard move` |
| 422 | `validation_failed` | 看 `fields`，按字段修正后重试 |
| 500 | `internal` | 把 `request_id` 一并报告 |

## 调用契约与安全边界

- 单请求 20s、整体硬超时 60s（`TASK_BOARD_TIMEOUT`）；输出上限 1 MiB。
- 只连回环地址，拒绝 HTTP 重定向，token 不会发给远端或跟随跳转。
- `--desc-file` / `--file` 只允许读当前目录、skill 目录、`TMPDIR`、`/tmp`。
- `raw` 只读：只允许 GET health/meta/issues/labels/search；写操作只能走
  add/move/comment/edit，禁止 agents/runs/events，归档/删除永远禁止。
- 不调用 shell，不派生子进程，不写临时文件，不驻留；执行完即退出。
- 归档永远由人手动完成。

完整命令输入/输出、退出码和幂等语义见 [contract.md](contract.md)。

## 接口速查

- 本 skill 的 `contract.md`：命令契约、退出码、超时、权限与幂等。
- 本 skill 的 `reference.md`：卡片相关的重要接口、字段、锚点语义。
- 仓库 `docs/http-api.md`：全部接口的完整定义。

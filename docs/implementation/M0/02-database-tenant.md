# M0-02 · 数据库、租户与状态种子

| 项 | 内容 |
|---|---|
| 所属阶段 | M0 |
| 依赖 | M0-01 |
| 预计 | 1 天 |
| 对应需求 | FR-09、NFR-02、NFR-09 |
| 对应设计 | [§5.5](../../task-board-design.md#55-数据库连接)、[§5.10](../../task-board-design.md#510-租户隔离从第一天开始)、[§9](../../task-board-design.md#9-数据模型mvp) |
| 状态 | [x] 已完成 |

## 目标

- SQLite 连接池、迁移、PRAGMA 配置。
- 第一版迁移就包含 `tenant_id`，禁止后续 backfill。
- `TenantId` newtype、租户中间件、本地租户种子。
- `status_def` 种子与 7 个固定状态。

## 涉及文件

```
crates/backend/migrations/0001_init.sql
crates/backend/src/platform/db.rs
crates/backend/src/platform/tenant.rs
crates/backend/src/platform/error.rs
crates/backend/src/modules/meta/{api,repo}.rs
```

## 迁移内容

```sql
CREATE TABLE tenant (id TEXT PRIMARY KEY, name TEXT NOT NULL, created_at TEXT NOT NULL);
INSERT INTO tenant VALUES ('00000000-0000-0000-0000-000000000001', 'Local', '2026-11-27T00:00:00Z');

CREATE TABLE status_def (
  key TEXT PRIMARY KEY, name TEXT NOT NULL, color TEXT NOT NULL,
  category TEXT NOT NULL CHECK (category IN ('unstarted','started','done','closed')),
  position INTEGER NOT NULL UNIQUE, is_system INTEGER NOT NULL DEFAULT 1
);

CREATE TABLE issue (
  id TEXT PRIMARY KEY,
  tenant_id TEXT NOT NULL REFERENCES tenant(id),
  number INTEGER NOT NULL,
  title TEXT NOT NULL CHECK (length(trim(title)) BETWEEN 1 AND 200),
  description TEXT NOT NULL DEFAULT '',
  status TEXT NOT NULL REFERENCES status_def(key),
  priority TEXT NOT NULL DEFAULT 'none'
    CHECK (priority IN ('urgent','high','medium','low','none')),
  due_date TEXT CHECK (due_date IS NULL OR due_date GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
  position REAL NOT NULL,
  revision INTEGER NOT NULL DEFAULT 0,
  archived_at TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  UNIQUE (tenant_id, number),
  UNIQUE (tenant_id, id)
);
CREATE INDEX issue_board_idx ON issue (tenant_id, status, position)
  WHERE archived_at IS NULL;
CREATE INDEX issue_due_idx ON issue (tenant_id, due_date)
  WHERE archived_at IS NULL;
```

`label`、`issue_label`、`issue_number_counter` 同样带 `tenant_id`；`label` 加 `UNIQUE (tenant_id, id)`，`issue_label` 使用 `(tenant_id, issue_id)`、`(tenant_id, label_id)` 复合外键。

## 步骤

1. `db.rs`：`SqliteConnectOptions` 开启 WAL、FK、`busy_timeout(5s)`；`max_connections(5)`。
2. 启动时 `sqlx::migrate!("./migrations")`；仅当检测到待执行迁移时，才在迁移前用 `VACUUM INTO` 生成 `backups/task-board-<timestamp>.db` 并执行 `PRAGMA integrity_check`；不要直接 `cp` 主库文件。全新数据库不备份；已有数据库无待执行迁移时也不备份。
3. 种子：本地租户 + 7 个 `status_def` 由首个迁移 `0001_init.sql` 写入；运行时不再重复播种，且已应用的迁移文件不可修改（sqlx 校验和）。
4. `TenantId(Uuid)` newtype；中间件解析 `X-Tenant-ID` 并写入 request extensions。
5. 缺租户 → `400 tenant_required`；不存在 → `404 tenant_not_found`。
6. 所有 repo 方法签名带 `TenantId`，不允许无租户查询。

## 验收

- [x] 空数据库首次启动自动建表并写入种子。
- [x] 种子写入后 `tenant` 有 1 行、`status_def` 有 7 行；`/api/meta` 的接口验收归 M0-04。
- [x] 缺少 `X-Tenant-ID` 的业务请求返回 400。
- [x] 不存在的租户返回 404。
- [x] 重启后数据与种子保持。
- [x] 迁移前备份可打开，`PRAGMA integrity_check` 返回 `ok`。

## 测试

- [x] 迁移从空库执行成功；重复启动幂等。
- [x] 跨租户访问已有资源返回 404。
- [x] 每个 repo 方法有租户参数（代码审查 + 编译期签名检查）。

## 风险

- SQLite 的 `BEGIN IMMEDIATE` 需要显式语句；封装 `with_write_tx`，避免各模块各写一套。
- WAL 模式下直接复制主库会漏掉 `-wal`；备份必须走 SQLite Backup API 或 `VACUUM INTO`，并保留多份。
- 种子 UUID 固定为 `...0001`，便于恢复；不要用随机值。

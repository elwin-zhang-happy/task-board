# Lighthouse Task Board 同步服务器部署

本目录包含 `sync-server` 的 v1 部署产物：多阶段 Dockerfile、Caddy TLS 反向代理、
compose 编排和 systemd 单元。服务器只中继一个工作区，设备使用一次性创建的密钥
接入；没有账号体系，数据在服务器上是明文，请放在受控主机并加密备份。

目录：

| 文件 | 用途 |
| --- | --- |
| `Dockerfile` | 从仓库根构建 `sync-server`，运行用户 UID 10001（非 root），数据卷 `/data` |
| `compose.yaml` | `sync-server` + Caddy；只发布 80/443，17830 仅在内部网络 |
| `Caddyfile` | 自动 HTTPS（域名或公网 IP）；`/api/sync/events` 关闭缓冲、不压缩 |
| `sync-server.service` | 裸机 systemd 单元（回环监听 + 加固项） |
| `README.md` | 本文件 |

## 1. 前置条件

- 一台 Linux 主机，带**公网可路由 IP**（IPv4 或 IPv6），或一个解析到它的域名；
- 防火墙放行 80/443：Caddy 通过 Let's Encrypt 自动申请并续期证书。纯 IP 使用
  Let's Encrypt 的 IP 证书（约 6 天有效，只支持 http-01/tls-alpn-01），因此
  80/443 必须从公网可达；
- Docker Engine 24+ 与 Compose v2（compose 方案），或 Rust 工具链（systemd 方案）。

> 私网/回环地址无法申请公共证书。只能内网访问时，请在受信网络内使用明文
> HTTP（见 §4），或后续改用域名。

## 2. Docker Compose（推荐）

在仓库根目录，把 `SYNC_HOST` 设为客户端要访问的公网 IP 或域名：

```sh
export SYNC_HOST=203.0.113.10        # 公网 IPv4；IPv6 写成 [2001:db8::1]
# export SYNC_HOST=sync.example.com  # 有域名时也可以
docker compose -f deploy/sync-server/compose.yaml up -d --build
```

首次启动会向 Let's Encrypt 申请证书；IP 证书约 6 天有效，由 Caddy 自动续期，
无需手动操作。80/443 未放通时签发会失败，日志见下方运维命令。

服务器会在 `/data` 创建 `sync-server.db`、迁移和备份目录。初始化工作区和
设备密钥（完整密钥只显示一次）：

```sh
docker compose -f deploy/sync-server/compose.yaml run --rm sync-server \
  init --data-dir /data --name "My Board"
docker compose -f deploy/sync-server/compose.yaml run --rm sync-server \
  key create --data-dir /data --name "laptop"
docker compose -f deploy/sync-server/compose.yaml run --rm sync-server \
  key create --data-dir /data --name "desktop"
```

把每个 `key:` 输出分别保存到对应设备。设备名用于 `key list/rotate/revoke`。

验证（`$KEY` 为任一设备密钥）：

```sh
curl -fsS https://$SYNC_HOST/api/health
curl -fsS -H "Authorization: Bearer $KEY" -H "X-Sync-Protocol: 1" \
  https://$SYNC_HOST/api/sync/info
```

`/api/health` 返回 `status` 和 `storage`；`storage=low` 表示数据卷剩余空间低于
`SYNC_MIN_FREE_BYTES`（默认 1 GiB）。

然后在桌面应用 **设置 → 数据同步** 填写 `https://$SYNC_HOST` 和设备密钥，
保存后测试连接。第一台设备执行一次 bootstrap，其它设备执行 restore，之后由
SSE + 轮询自动同步。

常见运维：

```sh
# 日志（不含密钥、Authorization 或 payload）
docker compose -f deploy/sync-server/compose.yaml logs -f sync-server

# 按设备名轮换/吊销；轮换保留设备 id、游标和号码段
docker compose -f deploy/sync-server/compose.yaml run --rm sync-server \
  key rotate --data-dir /data laptop
docker compose -f deploy/sync-server/compose.yaml run --rm sync-server \
  key revoke --data-dir /data desktop

# 立即备份（VACUUM INTO，保留最近 10 份）；cron 示例：每天 03:15
docker compose -f deploy/sync-server/compose.yaml run --rm sync-server \
  backup --data-dir /data
```

```cron
15 3 * * * cd /opt/lighthouse-task-board && /usr/bin/docker compose -f deploy/sync-server/compose.yaml run --rm sync-server backup --data-dir /data >> /var/log/lighthouse-sync-backup.log 2>&1
```

服务器运行时每小时自动清理过期变更（至少保留 7 天、按最慢活跃设备的 ack
游标）和 180 天前的墓碑，每 7 天执行一次 `VACUUM`。也可以手动跑一次：

```sh
docker compose -f deploy/sync-server/compose.yaml run --rm sync-server \
  maintain --data-dir /data
```

### 升级

```sh
git pull
docker compose -f deploy/sync-server/compose.yaml up -d --build
```

迁移前会自动 `VACUUM INTO` 备份；迁移失败会尝试从备份恢复。

### 从备份恢复

```sh
docker compose -f deploy/sync-server/compose.yaml stop sync-server
# 备份位于 compose 卷 sync-data 的 /data/backups/ 下
docker compose -f deploy/sync-server/compose.yaml run --rm --entrypoint sh sync-server -c \
  'cp /data/backups/sync-server-<timestamp>.db /data/sync-server.db && rm -f /data/sync-server.db-wal /data/sync-server.db-shm'
docker compose -f deploy/sync-server/compose.yaml start sync-server
```

## 3. systemd（裸机，不使用 Docker）

### 3.1 构建并安装二进制

以 Debian/Ubuntu 为例（RHEL 系把 `apt-get install` 换成
`dnf groupinstall "Development Tools"` 并安装 `curl git`）：

```sh
sudo apt-get update
sudo apt-get install -y curl git build-essential

# Rust（已安装可跳过）
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
source "$HOME/.cargo/env"

# 在仓库根目录构建。SQLite 为 bundled、rustls 使用 ring，需要 C 编译器；
# 小型 VPS 首次构建可能需要几分钟到十几分钟。
cargo build --release --locked -p lighthouse-task-board-sync-server --bin sync-server
sudo install -m 0755 target/release/sync-server /usr/local/bin/sync-server
```

### 3.2 安装 systemd 服务并初始化

```sh
sudo useradd --system --home-dir /var/lib/lighthouse-sync --shell /usr/sbin/nologin lighthouse
sudo install -d -o lighthouse -g lighthouse -m 0750 /var/lib/lighthouse-sync
sudo install -m 0644 deploy/sync-server/sync-server.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now sync-server

# 初始化工作区与设备密钥（完整密钥只显示一次）
sudo -u lighthouse sync-server --data-dir /var/lib/lighthouse-sync init --name "My Board"
sudo -u lighthouse sync-server --data-dir /var/lib/lighthouse-sync key create --name "laptop"
sudo -u lighthouse sync-server --data-dir /var/lib/lighthouse-sync key create --name "desktop"
```

服务只监听 `127.0.0.1:17830`，由同机 Caddy 终止 TLS，不要把 17830 暴露到公网。

### 3.3 安装 Caddy 并配置 IP 证书

需要 Caddy ≥ 2.10.2 才能申请 Let's Encrypt IP 证书。Debian/Ubuntu 官方源：

```sh
sudo apt-get install -y debian-keyring debian-archive-keyring apt-transport-https
curl -1sLf https://dl.cloudsmith.io/public/caddy/stable/gpg.key \
  | sudo gpg --dearmor -o /usr/share/keyrings/caddy-stable-archive-keyring.gpg
curl -1sLf https://dl.cloudsmith.io/public/caddy/stable/debian.deb.txt \
  | sudo tee /etc/apt/sources.list.d/caddy-stable.list
sudo chmod o+r /usr/share/keyrings/caddy-stable-archive-keyring.gpg
sudo chmod o+r /etc/apt/sources.list.d/caddy-stable.list
sudo apt-get update
sudo apt-get install -y caddy
caddy version   # 需要 >= 2.10.2
```

没有合适 apt 源时，可下载官方静态二进制，用
`caddy run --config /etc/caddy/Caddyfile` 作为 systemd 服务运行，并给二进制授予
`CAP_NET_BIND_SERVICE`（绑定 80/443）。

先放行 80/443（以 ufw 为例；firewalld 用
`firewall-cmd --permanent --add-service=http --add-service=https`）：

```sh
sudo ufw allow 80/tcp
sudo ufw allow 443/tcp
```

写入 `/etc/caddy/Caddyfile`，把 `203.0.113.10` 换成公网 IP（有域名则填域名）：

```caddyfile
203.0.113.10 {
	tls {
		issuer acme {
			profile shortlived
		}
	}

	@events path /api/sync/events
	@notEvents not path /api/sync/events
	encode @notEvents gzip

	reverse_proxy @events 127.0.0.1:17830 {
		flush_interval -1
	}
	reverse_proxy 127.0.0.1:17830
}
```

```sh
sudo systemctl enable --now caddy
sudo systemctl reload caddy
sudo systemctl status caddy --no-pager
```

Caddy 会自动申请并续期 IP 证书（约 6 天有效）。首次签发失败时，先确认 80/443
能从公网访问、17830 没有暴露；日志见 `journalctl -u caddy -f`。之后按 §2 的
`curl` 命令验证。

若必须在受信局域网内明文访问，可不装 Caddy，改为
`--bind 0.0.0.0:17830 --allow-insecure-http` 并自行承担密钥泄露风险。

## 4. 安全与运维要点

- **密钥**：每设备一个，创建时只显示一次；服务端只保存 SHA-256。失败认证按 IP
  限速（20 次/分钟）。反向代理后运行时加 `--trust-proxy`（compose 已带），否则
  限速会把所有请求算在代理 IP 上。
- **TLS**：由 Caddy 自动申请和续期，支持域名与公网 IP；客户端默认要求 HTTPS，
  不提供跳过校验开关。IP 证书由 Let's Encrypt 签发，约 6 天有效，需要 80/443
  公网可达；IP 变更后证书会针对新地址重新签发，客户端的 `server_url` 也要同步
  修改。私网地址无法签发公共证书，只能在受信网络内用明文 HTTP：客户端填
  `http://<ip>:17830`，服务端加 `--allow-insecure-http`（compose 默认不发布
  17830，需要自行调整端口映射）。
- **SSE**：`/api/sync/events` 必须禁用代理缓冲和压缩（Caddyfile 已配置
  `flush_interval -1`）；否则另一设备的修改不会在 1–2 秒内出现。
- **日志**：只记录设备 id、条数、耗时和游标；不记录 Authorization、完整密钥或
  payload。日志输出到 stderr，由 journald/Docker 收集。
- **备份**：迁移前自动备份；`sync-server backup` 可加入 cron。备份和数据库都是
  明文，使用磁盘加密或受控存储。
- **磁盘水位**：低于 `SYNC_MIN_FREE_BYTES` 时健康检查返回 `degraded` 并在日志
  警告；不会自动删除数据。
- **隐私范围**：只同步看板数据（项目、标签、卡片、评论、活动），不同步智能体
  配置、运行日志或本地文件。

## 5. 本机联调（不开 Docker）

```powershell
cargo run -p lighthouse-task-board-sync-server -- init --data-dir .sync-data --name "验收"
cargo run -p lighthouse-task-board-sync-server -- key create --data-dir .sync-data --name "device-a"
cargo run -p lighthouse-task-board-sync-server -- serve --data-dir .sync-data --bind 127.0.0.1:17830
```

或一条命令跑完两台设备 + 服务器的冒烟：

```powershell
powershell -ExecutionPolicy Bypass -File scripts/sync-smoke.ps1
```

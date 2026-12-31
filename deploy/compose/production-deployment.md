# LiteLLM 网关生产部署手册（Docker Compose，单机）

本文描述在一台 Ubuntu 26.04 LTS 主机上用 Docker Compose 部署 LiteLLM Rust 网关的完整过程。所有组件都在同一个 compose 项目里：两个网关实例、PostgreSQL 19 主库与同步备库、Redis、Prometheus。TLS 由项目之外的负载均衡器（下称 LB）终止，LB 以明文 HTTP 直连两个网关实例。主机系统与每一个容器镜像的基础层都是 Ubuntu 26.04。

本文对应的全部文件在仓库的 `deploy/compose/production/` 下，一条命令 `./bootstrap.sh` 完成构建与启动（第 7 节）。同目录的 `compose.yaml` 与 `README.md` 是本地试用栈（单节点 PostgreSQL，`durability = "single_node_dev"`），不能用于生产，与本文无关。

## 1. 范围与前提

| 项 | 取值 | 依据 |
|---|---|---|
| 主机系统 | Ubuntu 26.04 LTS（代号 resolute），x86_64 或 arm64 | Docker 官方 apt 源已提供 `resolute` 套件 |
| 容器运行时 | Docker Engine（官方源）与 Compose v2 插件 | 第 4.2 节 |
| PostgreSQL | 19（自建镜像 `litellm-postgres:19-ubuntu26.04`，软件包来自 PGDG 的 `resolute-pgdg`） | 第 5.3 节 |
| Redis | 8.10.4（自建镜像 `litellm-redis:8.10.4-ubuntu26.04`，源码编译） | 第 5.3 节；本仓库测试所用的本机 Redis 为 8.10.3，同一小版本线 |
| 入口 LB | 自备，七层，终止 TLS | 第 8.3 节 |
| Prometheus | 3.16.0（自建镜像 `litellm-prometheus:3.16.0-ubuntu26.04`，官方二进制包） | 第 5.3 节 |
| 网关 | `litellm-server:0.1.0`，由 `deploy/docker/Dockerfile` 构建，运行时基础镜像 `ubuntu:26.04`，内含 `/litellm-server` 与 PDF 解析子进程 `/litellm-pdf-worker` | workspace 版本；设计 §8.27.4 |

网关对部署环境的硬性要求来自 `docs/adrs/adr_013_runtime_environment_assumptions.md`，本文逐条满足：

- PostgreSQL 必须同步复制。`postgres.durability = "sync_replicated"` 要求 `synchronous_standby_names` 非空、`synchronous_commit` 为 `on`、`remote_write` 或 `remote_apply`，并且 `pg_stat_replication` 里有 `sync` 或 `quorum` 的备库，否则 `/health/ready` 报 `sync_replication_unavailable`，实例不接流量。
- 网关的数据库角色必须是 `pg_monitor` 成员，否则它看不到 `sync_state`，就绪检查同样失败。
- `LISTEN/NOTIFY` 与任务锁会话必须直连数据库（`postgres.listen_url`）。本文不部署 PgBouncer，两个 URL 相同。
- Redis 只保存可重建的状态，不可达时不阻断启动，就绪检查为 `degraded`。
- 密钥不经环境变量传递。每个密钥是一个文件，由 Docker 挂载到 `/run/secrets/<名字>`，引导配置用 `secret://file/run/secrets/<名字>` 引用。

### 1.1 验证状态

没有任何一台机器跑过整套栈。本地验证用的是 Apple `container` 1.5.0（arm64，没有 Docker 与 Compose），只能逐个构建镜像、逐个启动容器。

**已在本地验证（2026-12-06）：**

- PostgreSQL、Redis、Prometheus 三个镜像构建成功，`/etc/os-release` 的 `VERSION_ID` 都是 `26.04`；版本为 `PostgreSQL 19.0 (Ubuntu 19.0-2.pgdg26.04+1)`、`Redis 8.10.4`（`malloc=jemalloc-5.3.0`）、Prometheus 3.16.0；运行用户为 postgres 999、redis 999、prometheus 65534。
- Redis 用仓库的 `redis/redis.conf` 启动：带密码 `PING` 成功，不带密码被拒绝，`activedefrag` 为 `yes`，`maxmemory-policy` 为 `noeviction`。
- `promtool check config` 通过并载入 53 条规则。
- PostgreSQL 主库入口脚本：首次启动建出 `gateway`（属于 `pg_monitor`）、`replicator`、数据库 `litellm`（属主 `gateway`，`en_US.UTF-8`）与 `pg_stat_statements`；仓库的 `postgresql.conf` 被 19.0 接受（本地把 `shared_buffers` 改成 256MB，其余不变）。
- PostgreSQL 备库入口脚本：建槽、`pg_basebackup`、进入流复制，主库上 `pg_stat_replication` 为 `pg_standby | streaming | sync`；`gateway` 用密码经 TCP 连主库，在 `synchronous_commit = on` 下建表与写入正常返回。两个容器停止后再启动，不重新初始化，复制恢复为 `sync`。本地没有容器间 DNS，备库脚本用的是把 `pg-primary` 换成主库 IP 的副本，其余内容相同。

**尚未验证，上线前必须在目标主机上按第 7 节验收：**

1. **网关镜像没有构建过。** `deploy/docker/Dockerfile` 的运行阶段改成了 `ubuntu:26.04`，对应的测试 `tests/test_suite/suite/deploy/docker.rs` 改了但没有编译和运行。
2. **PostgreSQL 19 与网关的兼容性。** 仓库的测试、`scripts/schema.sql` 与 `.sqlx/` 离线元数据都是在 PostgreSQL 16 上生成和运行的。`schema.sql` 不使用任何扩展，但没有在 19 上跑过。第 7 节的 `db-init` 与就绪检查是最低限度的验证，正式上线前应在 PostgreSQL 19 上跑一遍 `cargo test --release --test test_suite`。
3. **`bootstrap.sh` 与 `compose.yaml` 没有运行过。** 只做过静态检查（YAML 结构、`bash -n`、shellcheck）。compose 特有的部分都没有经过实际运行：网络与固定 IP、服务名解析、密钥挂载、健康检查与启动顺序、资源上限、绑定挂载的数据卷，以及 amd64 架构上的构建。
4. **生产规格的内存参数。** `shared_buffers = 6GB` 等取值没有在 32 GB 主机上跑过。
5. **主库故障后的恢复步骤（第 9.5 节）。** 必须先在演练环境走一遍。
6. **PDF 解析子进程的沙箱。** `litellm-pdf-worker` 在容器里用 landlock 限制自己，它能否在 Docker 默认的 seccomp 配置下生效没有在真实主机上验证过（live 欠账 `deploy::docker::real_image_build_and_run_is_skipped_without_docker`）。`bootstrap.sh` 在启动前检查一次，见第 6.3 节。
7. **LB 直连网关的链路。** 第 8.3 节的要求来自网关的代码与配置约束，没有接真实的 LB 跑过：流式响应、WebSocket、客户端地址还原与空闲连接复用都要在目标环境确认。

### 1.2 本文不包含的组件

- **sandbox-runner。** stdio MCP server、code interpreter 与 skills 需要它。按 `adr_048`，生产只允许 `docker` 或 `kubernetes` 后端，这两个后端目前只交付了清单生成，不能创建真实容器（live 欠账 G18、G19），仓库里也没有 runner 的镜像定义。不配置 `[sandbox_client]` 时，stdio MCP server 的调用返回 503，其他功能不受影响。
- **时间点恢复（PITR）。** 本文只做每日逻辑备份。WAL 归档与 PITR 的流程见 `docs/release/dr-drills.md` 的 "Backup, restore and PITR"。
- **Alertmanager。** Prometheus 加载告警规则并计算告警，通知渠道需要自行接入。

## 2. 架构

```
                 Internet
                    │ 443
              ┌─────▼─────┐
              │  外部 LB  │ 终止 TLS，不在本项目内
              └──┬─────┬──┘
                 │     │ HTTP，主机端口 4000 / 4001
        ┌────────▼┐   ┌▼────────┐          网络 edge（172.30.0.0/24，可出网）
        │gateway-1│   │gateway-2│ 172.30.0.11 / .12，端口 4000（业务）、9464（指标）
        └──┬───┬──┘   └──┬───┬──┘   ◄── prometheus（127.0.0.1:9090）
           │   └────┬────┘   │
     ┌─────▼────┐   │   ┌────▼─────┐          网络 data（172.30.1.0/24，internal，不可出网）
     │pg-primary├───┼──►│pg-standby│ 同步流复制
     └──────────┘   │   └──────────┘
                ┌───▼───┐
                │ redis │
                └───────┘
```

| 服务 | 作用 | 网络 | 对主机发布的端口 |
|---|---|---|---|
| `gateway-1`、`gateway-2` | 网关，`--role all` | edge、data | 4000、4001（容器内都是 4000） |
| `db-init` | 一次性任务：在空库上安装 schema，已安装时不执行任何语句并退出 0 | data | 无 |
| `pg-primary` | PostgreSQL 19 主库 | data | 无 |
| `pg-standby` | PostgreSQL 19 同步备库（热备，只读） | data | 无 |
| `redis` | 限流计数、冷却、缓存 L2、会话 | data | 无 |
| `prometheus` | 抓取两个网关的 `/metrics`，计算 SLO 告警 | edge | 127.0.0.1:9090 |

设计上的几个取舍：

- **两个网关实例。** 单实例重启时入口会中断。两个实例可以逐个排空、重启，一个实例崩溃时另一个继续服务。后台任务用 advisory lock 选主，多实例是受支持的形态（Helm chart 默认 `replicaCount: 2`）。
- **入口在项目之外。** LB 终止 TLS，并在两个实例之间分配请求。两个实例各占一个主机端口，LB 才能分别做健康检查、逐个摘除。网关只相信来自 `server.trusted_proxies` 所列地址的 `X-Forwarded-For`，默认是全部内网网段。
- **网关用固定 IP。** Prometheus 的抓取目标（`prometheus/prometheus.yml`）写的是这两个地址，固定之后重建网关不需要改它。
- **数据网络是 internal。** PostgreSQL 与 Redis 既不发布端口，也不能主动出网。网关通过 edge 网络出网访问模型供应商。
- **同机的主备只防单盘故障。** 主库和备库在同一台主机上，能满足同步复制的就绪检查，并且在两个数据目录位于不同物理盘时防住单盘损坏。它防不住整机丢失：整机丢失时的恢复点是最近一次异地备份。需要防整机故障时，把 `pg-standby` 移到第二台主机（同一份脚本，`primary_conninfo` 指向主库地址），这不在本文范围内。
- **同步备库不可用时提交会阻塞。** 这是设计要求的 fail closed：备库停止后，主库上的写事务等待，网关的持久化探针超时，实例变为未就绪。恢复备库后自动恢复。不要通过清空 `synchronous_standby_names` 来"先恢复服务"，那会让已确认的计费提交失去保证。

## 3. 主机规格与容量基线

本文的参数按下面的基线主机计算，其他规格按第 8.6 节的表换算。

| 资源 | 基线 |
|---|---|
| CPU | 8 vCPU |
| 内存 | 32 GB |
| 磁盘 | NVMe SSD。系统盘 100 GB，数据盘两块各 200 GB 以上（主库、备库各一块），备份目录放在第三块盘或异地 |
| 网络 | LB 能访问主机的 4000、4001；出网访问模型供应商 |

内存分配（合计 27 GB，其余留给系统与页缓存）：

| 服务 | 内存上限 | 关键参数 |
|---|---|---|
| pg-primary | 12 GB | `shared_buffers = 6GB` |
| pg-standby | 4 GB | `shared_buffers = 2GB` |
| redis | 4 GB | `maxmemory 3gb` |
| gateway-1、gateway-2 | 各 3 GB | L1 缓存 256 MiB（默认） |
| prometheus | 1 GB | 保留 30 天 |

连接数预算：每个网关实例的连接池上限是 auth 8 + admission 32 + admin 8 + jobs 4 + analytics 4 + logging 4 = 60，另有 LISTEN 会话与任务锁会话各 1 条，共 62 条。两个实例 124 条，加上复制与运维连接，`max_connections = 300` 留有一个实例的余量。

## 4. 主机准备

以下命令以具有 sudo 权限的用户在 Ubuntu 26.04 上执行。

### 4.1 系统更新与基础工具

```sh
sudo apt-get update
sudo apt-get --yes full-upgrade
sudo apt-get --yes install ca-certificates curl openssl
timedatectl show --property=NTPSynchronized
```

最后一条应输出 `NTPSynchronized=yes`。令牌有效期、租约与预算周期都依赖正确的时钟。

### 4.2 安装 Docker Engine 与 Compose 插件

使用 Docker 官方 apt 源，不使用发行版自带的 `docker.io` 包：

```sh
sudo install -m 0755 -d /etc/apt/keyrings
sudo curl -fsSL https://download.docker.com/linux/ubuntu/gpg -o /etc/apt/keyrings/docker.asc
sudo chmod a+r /etc/apt/keyrings/docker.asc
sudo tee /etc/apt/sources.list.d/docker.sources >/dev/null <<EOF
Types: deb
URIs: https://download.docker.com/linux/ubuntu
Suites: $(. /etc/os-release && echo "${UBUNTU_CODENAME:-$VERSION_CODENAME}")
Components: stable
Signed-By: /etc/apt/keyrings/docker.asc
EOF
sudo apt-get update
sudo apt-get --yes install docker-ce docker-ce-cli containerd.io docker-buildx-plugin docker-compose-plugin
docker --version
docker compose version
```

### 4.3 Docker 守护进程配置

文件 `/etc/docker/daemon.json`：

```json
{
  "log-driver": "local",
  "log-opts": { "max-size": "100m", "max-file": "5" },
  "live-restore": true,
  "userland-proxy": false,
  "default-ulimits": {
    "nofile": { "Name": "nofile", "Soft": 65536, "Hard": 65536 }
  }
}
```

| 键 | 作用 |
|---|---|
| `log-driver: local` | 压缩并轮转容器日志，每个容器最多 500 MB，避免日志写满系统盘 |
| `live-restore` | 升级或重启 dockerd 时容器继续运行 |
| `userland-proxy: false` | 发布端口只走 iptables，不为每个端口起一个 `docker-proxy` 进程转发流量 |
| `default-ulimits` | 每个容器 65536 个文件描述符，一条连接占一个 |

```sh
sudo systemctl restart docker
sudo systemctl enable docker
docker info --format '{{.LoggingDriver}} {{.LiveRestoreEnabled}}'
```

应输出 `local true`。

### 4.4 内核参数

文件 `/etc/sysctl.d/90-litellm.conf`：

```
vm.overcommit_memory = 1
vm.swappiness = 1
vm.dirty_background_bytes = 67108864
vm.dirty_bytes = 536870912
net.core.somaxconn = 4096
net.ipv4.tcp_max_syn_backlog = 8192
```

| 参数 | 取值理由 |
|---|---|
| `vm.overcommit_memory = 1` | Redis 重写 AOF 时要 fork，取 0 时 fork 可能因内存记账失败。PostgreSQL 官方建议专用主机取 2，两者同机时取 1，并用 compose 里每个容器的内存上限把 OOM 限制在单个容器内 |
| `vm.swappiness = 1` | 数据库与 Redis 的内存页不应被换出 |
| `vm.dirty_background_bytes`、`vm.dirty_bytes` | 64 MB 起后台回写，512 MB 强制回写。32 GB 内存下按比例的默认值会攒出数 GB 脏页，检查点时一次性回写造成延迟尖峰 |
| `net.core.somaxconn`、`tcp_max_syn_backlog` | 入口的监听队列。容器有自己的网络命名空间，Redis 的 `somaxconn` 另在 compose 里设置 |

```sh
sudo sysctl --system
cat /sys/kernel/mm/transparent_hugepage/enabled
```

第二条命令的方括号应落在 `madvise` 或 `never` 上。如果是 `[always]`（Redis 在这种设置下 fork 后延迟升高），写入 `/etc/tmpfiles.d/thp.conf`：

```
w /sys/kernel/mm/transparent_hugepage/enabled - - - - madvise
```

然后执行 `sudo systemd-tmpfiles --create /etc/tmpfiles.d/thp.conf`。

### 4.5 防火墙

Docker 发布的端口由它自己的 iptables 规则放行，不经过 ufw 的规则。本文只发布 4000、4001 与回环上的 9090。4000 与 4001 是明文 HTTP，**必须只对 LB 开放**：云主机用安全组限制入站为 22（仅运维来源）与 4000、4001（仅 LB 的地址）；没有安全组的主机在 iptables 的 `DOCKER-USER` 链里做同样的限制（到这条链时目标端口已被转换成容器的 4000，规则要按 4000 或 `--ctorigdstport` 匹配）。主机有内网网卡且 LB 从内网访问时，再把 `compose.yaml` 里的两个端口改成只绑定内网地址（`"<内网 IP>:4000:4000"`、`"<内网 IP>:4001:4000"`），公网网卡上就没有这两个端口。LB 到主机要经过不可信的网络时，这一段须走 VPN 或专线：API key 与会话 cookie 在其中是明文。

### 4.6 获取仓库与准备数据盘

部署直接使用仓库里的 `deploy/compose/production` 目录，网关镜像也从这份源码构建。把仓库检出到 `/opt/litellm`（要部署的版本的 tag 或提交）：

```sh
sudo apt-get --yes install git
sudo git clone <仓库地址> /opt/litellm
sudo git -C /opt/litellm checkout <版本>
```

下文把 `/opt/litellm/deploy/compose/production` 称为**部署目录**，命令都在其中以 root 执行，文件路径都相对于它：

```
deploy/compose/production/
├── bootstrap.sh                 一键构建并启动（第 7 节）
├── backup.sh                    每日备份（第 9.6 节）
├── compose.yaml
├── config/litellm.toml          网关引导配置
├── images/
│   ├── postgres/{Dockerfile,primary-entrypoint.sh,standby-entrypoint.sh}
│   ├── redis/Dockerfile
│   └── prometheus/Dockerfile
├── postgres/conf/{postgresql.conf,pg_hba.conf}
├── redis/redis.conf
├── prometheus/prometheus.yml
├── digests.yaml                 由 bootstrap.sh 生成，不入库
└── secrets/                     由 bootstrap.sh 生成，0700，不入库，必须备份
```

数据放在 `/srv/litellm` 下：`pg-primary`、`pg-standby`、`redis`、`prometheus`、`backup`。`/srv/litellm/pg-primary` 与 `/srv/litellm/pg-standby` 应是两块不同物理盘的挂载点，在运行 `bootstrap.sh` 之前挂载好；目录本身与属主由脚本创建（999 是 PostgreSQL 与 Redis 镜像里服务用户的 uid，65534 是 Prometheus 的运行用户）。

配置都以**目录**方式挂载进容器，不挂载单个文件。编辑器保存文件时通常会替换 inode，单文件挂载的容器会继续看到旧内容，网关对 `log.level` 的热加载会因此失效。

按环境修改过的配置（域名、容量参数）会让检出目录相对仓库有本地改动。升级时先 `git stash` 或把这些改动维护在你们自己的部署分支上。

## 5. 镜像

四个镜像都由 `bootstrap.sh` 在主机上构建（`docker compose build`），基础层都是同一个摘要的 `ubuntu:26.04`。构建需要主机能访问 Docker Hub、Ubuntu 软件源、`static.rust-lang.org`、crates.io、`nodejs.org`、`registry.npmjs.org`、`apt.postgresql.org`、`download.redis.io` 与 `github.com`。

### 5.1 基础镜像摘要

Dockerfile 都要求以摘要钉住基础镜像，摘要通过构建参数传入，不写在 Dockerfile 里。`bootstrap.sh` 第一次运行时解析 `ubuntu:26.04` 的当前摘要（四个镜像的构建阶段与运行阶段都用它），写入 `digests.yaml`（一个只含构建参数的 compose 覆盖文件），之后的构建都用这份文件，所以重复构建得到相同的基础层。删除 `digests.yaml` 再构建，就会换到当时最新的基础层。把 `digests.yaml` 的内容记入发布记录。

### 5.2 网关镜像

`litellm-server:0.1.0` 由仓库根目录的源码按 `deploy/docker/Dockerfile` 构建（构建上下文是仓库根，compose 里挂在 `db-init` 服务上，两个网关实例用同一个镜像）。首次构建要完整编译整个 workspace，耗时长、占用内存大；内存不足的主机应在构建机上构建后传输镜像（见本节末尾）。之后的构建复用 BuildKit 缓存里的依赖与编译结果，只重编改动过的 crate 以及依赖它们的 crate。`docker builder prune --all` 会清掉这份缓存，下一次构建重新完整编译。

- 运行时镜像基于 `ubuntu:26.04`，在其上只安装 `ca-certificates` 与 `tzdata`，再放入 `/litellm-server` 与 `/litellm-pdf-worker`（PDF 解析子进程，第 6.3 节），以 65532 用户运行。构建阶段用同一个 `ubuntu:26.04`，所以编译与运行时的 glibc 一致。
- 构建阶段不使用官方的 Rust 镜像，而是用 `rustup` 直接安装 `rust-toolchain.toml` 钉住的版本；`rustup` 的版本号与每个架构的 SHA-256 写在 Dockerfile 里。升级 Rust 时改 `rust-toolchain.toml` 与根 `Cargo.toml` 的 `rust-version`，不需要删除 `digests.yaml`。
- 基础镜像带有 shell 与 apt，容器的防护靠 compose 里的只读根文件系统、非 root、丢弃全部 capability 与禁止提权；探针仍然只执行 `/litellm-server healthcheck`，不依赖 shell。
- 控制台是编译时嵌入二进制的。构建阶段先下载官方的 Node（版本号与每个架构的 SHA-256 写在 Dockerfile 里），按 `console/package-lock.json` 构建出 `console/dist`，再编译网关。主机上不需要安装 Node，也不需要事先构建控制台；Node 只在构建阶段使用，不进入运行时镜像。升级 Node 时同时改 Dockerfile 里的版本号与 SHA-256，以及 `console/.node-version`。
- `secrets/` 目录在构建上下文之内，已在 `deploy/docker/Dockerfile.dockerignore` 里排除，不会进入任何镜像层。

### 5.3 构建基础组件镜像

PostgreSQL、Redis 与 Prometheus 都不使用上游的官方镜像（它们基于 Debian 或 busybox），而是在 `ubuntu:26.04` 上自建。三个镜像与网关镜像用同一个基础镜像摘要。

| 镜像 | 软件来源 | 版本如何固定 |
|---|---|---|
| `litellm-postgres:19-ubuntu26.04` | PostgreSQL 官方 apt 源 `apt.postgresql.org` 的 `resolute-pgdg` 套件，包 `postgresql-19` | 主版本固定为 19，小版本取构建时源里的最新版（写本文时是 `19.0-2.pgdg26.04+1`）。PGDG 不保留旧的小版本，所以不钉到具体包版本 |
| `litellm-redis:8.10.4-ubuntu26.04` | `download.redis.io` 的源码包，在镜像内编译 | 版本号与 SHA-256（取自 `redis/redis-hashes`） |
| `litellm-prometheus:3.16.0-ubuntu26.04` | GitHub 发布页的官方二进制包 | 版本号与每个架构的 SHA-256（取自该版本的 `sha256sums.txt`） |

Redis 从源码编译而不用 apt 包，是因为 `activedefrag` 需要 Redis 自带的那份打过补丁的 jemalloc，发行版的包链接系统 jemalloc 时不支持它。这里只编译 Redis 核心，不含查询引擎等模块：Redis 8 源码包顶层的 `make` 默认连同模块一起编译，在这个镜像的工具链上会失败，所以 Dockerfile 用 `make build core`；网关的 Redis 用法（包括语义缓存的 Redis 后端）只用核心命令与 Lua 脚本。

文件 `images/postgres/Dockerfile`。

- `postgres` 用户先于软件包创建，uid 与 gid 固定为 999，与主机上数据目录的属主一致。基础镜像里 999 已被占用时构建会在这一步失败，不会悄悄换成别的 uid。
- `create_main_cluster = false`：Ubuntu 的 `postgresql-19` 包默认在安装时创建一个集群，这里关掉，集群由入口脚本在数据卷上创建。
- 区域设置是 `en_US.UTF-8`（libc），与仓库测试所用数据库的排序规则一致。
- 整个容器以 `postgres` 用户运行，没有 root 阶段，也不需要 `gosu`。
- `STOPSIGNAL SIGINT` 让 `docker stop` 触发 PostgreSQL 的快速关闭（断开连接后正常关库），而不是等所有会话自行结束。

文件 `images/postgres/primary-entrypoint.sh`。

- 初始化在 `19/docker.seed` 里完成，全部成功后才改名为数据目录。中途失败时下次启动丢弃半成品重来。
- 初始化期间的临时实例用 `initdb` 生成的默认配置，只监听 unix socket，没有同步备库的要求，所以建角色与建库的提交不会等待备库（此时备库还不存在）。正式启动才加载 `/etc/postgresql/postgresql.conf`。
- 口令由 psql 在容器内从密钥文件读入变量，不出现在命令行参数里。
- 角色名用 `gateway`：`schema.sql` 里对 `sandbox` schema 的授权按这个角色名判断。它是 `pg_monitor` 成员（就绪检查要读 `pg_stat_replication.sync_state`），是 `litellm` 库的属主而不是超级用户。它需要属主权限，因为网关在运行时创建和删除 `spend_events` 的月分区。
- `pg_stat_statements` 建在 `postgres` 库里，不建在 `litellm` 库里：`db init` 只在空库上安装 schema，库里有别的对象时会拒绝。

文件 `images/postgres/standby-entrypoint.sh`。

- 基础备份先写到 `19/docker.seed`，完成后才改名为数据目录。中途被打断时下次启动会丢弃半成品重来，不会把不完整的目录当成集群启动。
- 复制槽 `pg_standby` 用 `--if-not-exists` 创建，重建备库时不会因槽已存在而失败。`max_slot_wal_keep_size = 16GB` 限制了备库长期离线时主库为它保留的 WAL。
- `application_name=pg_standby` 必须与 `synchronous_standby_names` 里的名字一致，主库据此把它认作同步备库。
- `.pgpass` 在每次启动时由密钥文件重新生成（权限 0600，libpq 拒绝更宽的权限），轮换复制口令后重启备库即可。

文件 `images/redis/Dockerfile`。

文件 `images/prometheus/Dockerfile`。

只构建、不启动（升级或打补丁时用）：

```sh
cd /opt/litellm/deploy/compose/production
./bootstrap.sh build
docker image ls 'litellm-*'
for image in litellm-postgres:19-ubuntu26.04 litellm-redis:8.10.4-ubuntu26.04 litellm-prometheus:3.16.0-ubuntu26.04 litellm-server:0.1.0; do
  docker run --rm --entrypoint /bin/sh "$image" -c '. /etc/os-release && echo "$VERSION_ID"'
done
docker run --rm --entrypoint postgres litellm-postgres:19-ubuntu26.04 --version
docker run --rm --entrypoint redis-server litellm-redis:8.10.4-ubuntu26.04 --version
```

循环应输出四行 `26.04`。`redis-server --version` 的输出里应有 `malloc=jemalloc`。把 `postgres --version` 输出的小版本记入发布记录。`pg-standby` 与 `pg-primary` 用同一个镜像。

生产主机不能出网或内存不足以编译时，在构建机上检出同一版本并执行 `./bootstrap.sh build`，然后传输镜像：

```sh
docker save litellm-server:0.1.0 litellm-postgres:19-ubuntu26.04 litellm-redis:8.10.4-ubuntu26.04 \
  litellm-prometheus:3.16.0-ubuntu26.04 | gzip > litellm-images.tar.gz
scp litellm-images.tar.gz <主机>:/tmp/
ssh <主机> 'gunzip -c /tmp/litellm-images.tar.gz | sudo docker load'
```

这种主机上用 `./bootstrap.sh start` 代替 `./bootstrap.sh`：它跳过摘要解析与构建，直接用本地已有的镜像完成其余步骤。

**安全更新由你们自己负责。** 上游官方镜像会随基础层的补丁重建，自建镜像不会。至少每月、以及 Ubuntu 或这三个软件发布安全公告时：删除 `digests.yaml`（升级软件版本时同时改对应 Dockerfile 里的版本号与 SHA-256），执行 `./bootstrap.sh build`，然后按第 9.3 节逐个服务更换。

## 6. 配置文件

本节说明部署目录里每个配置文件的内容与取值理由，文件本身在仓库里。不改任何配置就能启动。按环境可能要改的是按第 8.6 节换算的容量参数，以及 `config/litellm.toml` 里的两个可选项 `public_base_url` 与 `trusted_proxies`（第 6.3 节）。

### 6.1 密钥

`bootstrap.sh` 在 `secrets/` 下生成所有随机密钥及其派生文件。已存在的文件不会被覆盖，所以重复运行不会换掉密钥。TLS 证书与私钥放在 LB 上，不进这个目录。

| 文件 | 内容 | 读取方 |
|---|---|---|
| `postgres_superuser_password` | 超级用户 `postgres` 的口令，只用于初始化；之后超级用户只能经容器内的本地 socket 登录 | pg-primary |
| `postgres_gateway_password` | 网关角色 `gateway` 的口令 | pg-primary（初始化脚本） |
| `postgres_replication_password` | 复制角色 `replicator` 的口令 | pg-primary、pg-standby |
| `litellm_pg_url` | 网关的连接 URL，内含 `gateway` 的口令 | gateway、db-init |
| `redis_password`、`redis_auth.conf` | Redis 口令及其 `requirepass` 配置片段 | redis |
| `litellm_redis_url` | 网关的 Redis URL，内含口令 | gateway |
| `litellm_kek_k1` | 密钥加密密钥，32 字节的 base64 | gateway、db-init |
| `litellm_master_key` | 一次性引导首个平台管理员（至少 32 个字符） | gateway、db-init |
| `litellm_drain_token` | `/health/drain` 的令牌（至少 16 个字符） | gateway |
| `litellm_metrics_token` | `/metrics` 的 bearer 令牌（至少 16 个字符） | gateway、prometheus |

注意：

- 口令用十六进制，因为它们出现在连接 URL 里，不能含需要转义的字符。
- 文件权限是 0444，目录是 0700 且属主为 root：容器内的非 root 用户（网关 65532、PostgreSQL 与 Redis 999、Prometheus 65534）要能读到挂载进去的文件，主机上的其他用户进不了目录。
- **`litellm_kek_k1` 丢失后，它加密的所有凭证都无法解密。** 生成后立即把整个 `secrets/` 目录备份到密钥管理系统，备份不要和数据库备份放在一起。
- 派生文件必须和源文件一起改：改 `postgres_gateway_password` 要同时改 `litellm_pg_url`，改 `redis_password` 要同时改另外两个文件（见第 9.7 节）。

### 6.2 compose.yaml

文件 `compose.yaml`。

说明：

- `compose.yaml` 里没有基础镜像摘要。构建时由 `bootstrap.sh` 叠加 `digests.yaml` 传入；直接执行 `docker compose build` 会因缺少必需的构建参数而失败。启动、停止、查看等其他命令只用 `compose.yaml`。
- Prometheus 的告警规则直接挂载仓库里的 `deploy/prometheus/rules`，不复制。
- `stop_grace_period: 150s`：网关最坏停机时间约为 2 × `shutdown_grace` + 5 s + `close_timeout` + 5 s，默认值下是 100 s，带排空是 130 s。Docker 默认的 10 s 会在优雅停机中途杀掉进程。
- 网关容器只读根文件系统、非 root、丢弃全部 capability、禁止提权，与 Helm chart 的安全上下文一致。PostgreSQL、Redis 与 Prometheus 的镜像本身以非 root 用户运行，compose 里再禁止提权。
- 数据卷挂在 `/var/lib/postgresql`，数据目录是其下的 `19/docker`（镜像里的 `PGDATA`）。
- `shm_size: 1g`：并行查询用 `/dev/shm` 分配动态共享内存，Docker 默认的 64 MB 会让并行查询报错。
- `pg-standby` 的 `start_period: 600s` 覆盖首次基础备份的时间。库很大时首次引导可能超过它，容器会显示 unhealthy，但引导仍会继续。
- PostgreSQL 的入口脚本不读任何环境变量：超级用户口令、网关口令与复制口令都从 `/run/secrets` 下的文件读取。

### 6.3 网关引导配置

文件 `config/litellm.toml`。

这里只写与默认值不同或必须显式给出的键。其余键的含义与默认值见 `config/litellm.example.toml`。未知的键会被拒绝（退出码 2）。

- `public_base_url` 默认不设：API 与控制台的密码登录都不需要它，启动时会有一条 `public_base_url_unset` 警告。使用 SSO、邀请链接、OAuth 授权服务器或 A2A 之前要设成 `https://<域名>`；不设时 SSO 回调与邀请链接指向 `127.0.0.1`，OAuth 端点返回 503，A2A 路由不挂载。
- `trusted_proxies.cidrs` 默认是全部内网网段，LB 从内网连接主机时不用改；LB 从公网地址连接时把它的地址加进来。内网里能直连 4000、4001 的机器可以伪造客户端地址，所以这两个端口只对 LB 开放（第 4.5 节）。网关从 `X-Forwarded-For` 最右一项取客户端地址（`xff_hops = 1`），这一项由 LB 写入，客户端自己带来的值在它左边，不会被采信。漏配时所有请求都算在 LB 的地址上，而认证失败按客户端地址限流（`auth.fail_threshold`，默认每分钟 20 次），一个人反复失败就会挡住所有人。LB 前面还有 CDN 时，把 CDN 的回源地址也列进来，并把 `xff_hops` 改为 2。
- `header_read_timeout = "5m"`（允许的最大值，默认 10 s）：它也是 HTTP/1.1 空闲长连接的关闭时间。取默认值时网关会先于 LB 关闭空闲连接，LB 复用到刚关闭的连接就返回 502。放宽它的代价是慢速请求头能占住连接更久，所以 4000 与 4001 只能对 LB 开放（第 4.5 节）。
- `telemetry.metrics`：监听地址不是回环时，配置要求 bearer 令牌，并且要么提供 TLS，要么显式 `allow_plaintext = true`（启动时记一条警告）。指标端口只在 compose 的内部网络上可达，不对主机发布，所以这里用明文加令牌。
- 连接池、并发上限、缓存容量等保持默认值。默认值是测试所用的值，调大之前先按第 8.4 节看指标。
- `[rag] pdf_worker_path = "/litellm-pdf-worker"`：RAG 摄取的 PDF 在子进程里解析，超时或调用方放弃时子进程被杀掉并回收；子进程经 `ulimit` 限制地址空间（`pdf_worker_memory_mib`，默认 1024 MiB）与 CPU 时间（`pdf_worker_cpu_seconds`，默认 30 秒）。不设置这个键时网关拒绝启动，除非显式写 `pdf_in_process = true` 接受在网关线程内解析（该线程无法中断，生产不应这样做）。
- PDF 子进程在读取文档之前用 landlock 限制自己：不能打开任何文件，内核支持时也不能建立 TCP 连接。内核或容器的 seccomp 配置不允许 landlock 时，`pdf_worker_require_sandbox`（默认 `true`）让子进程拒绝解析，摄取返回错误而不是在无沙箱的情况下解析。`bootstrap.sh` 启动前执行 `docker compose run --rm --no-deps --entrypoint /litellm-pdf-worker db-init --check-sandbox`，输出一行 JSON（`enforcement` 为 `full` 或 `partial`，`read_denied`、`write_denied` 为 `true`），拒绝时脚本停止。不要为了通过这一步把 `pdf_worker_require_sandbox` 改成 `false`，应先查明主机内核（`/sys/kernel/security/lsm` 应含 `landlock`）与 Docker 的 seccomp 配置。
- PDF 子进程与网关共用容器的 `mem_limit`：最坏情况下同时有 `pdf_max_concurrent`（默认 2）个子进程，各自最多 `pdf_worker_memory_mib` 的地址空间。网关 `mem_limit` 至少为网关基线 1024 MiB 加 `pdf_max_concurrent × pdf_worker_memory_mib`，默认值下为 3 GiB，即本文的 `mem_limit: 3g`（设计 §8.27.4，ruling 168）。调大这两个值时同时调大第 8.6 节的网关 `mem_limit`。
- 只有 `log.level` 在运行中生效（每 5 秒重读文件）。其他改动会记一条 `config_change_requires_restart`，按第 9.2 节滚动重启后生效。

### 6.4 PostgreSQL

文件 `postgres/conf/postgresql.conf`（主库与备库共用。备库要求 `max_connections`、`max_worker_processes`、`max_wal_senders` 不小于主库，共用一份文件可以保证这一点）。

文件 `postgres/conf/pg_hba.conf`。

超级用户只能经容器内的 unix socket 以操作系统用户 `postgres` 登录（`docker compose exec -u postgres ...`），网络上只接受 `gateway` 连 `litellm` 库与 `replicator` 的复制连接。`samenet` 匹配容器直连的子网，也就是 data 网络。

主库的初始化（建集群、建角色、建库）与备库的引导由镜像里的两个入口脚本完成，见第 5.3 节。

### 6.5 Redis

文件 `redis/redis.conf`。

### 6.6 入口 LB

LB 不在本项目内，部署目录里没有它的配置文件。对它的要求见第 8.3 节。

### 6.7 Prometheus

文件 `prometheus/prometheus.yml`。

告警规则是仓库里的 `deploy/prometheus/rules/litellm-slo.yaml`，以只读方式挂载到容器的 `/etc/prometheus-rules`。阈值集中在该文件第一组规则里，基线说明见 `docs/release/alert-baseline.md`。

## 7. 一键部署与验收

所有命令在部署目录下以 root 执行。

**第 1 步：准备。** 完成第 4 节的主机准备；按第 8.3 节配置 LB；数据盘已挂载。

**第 2 步：构建并启动。**

```sh
cd /opt/litellm/deploy/compose/production
./bootstrap.sh
```

脚本依次做下面的事，任何一步失败都会停下并说明原因。它可以重复运行：已有的摘要、密钥与数据都保留。

| 步骤 | 内容 |
|---|---|
| 前置检查 | root 身份；Docker Compose、buildx 与 openssl 可用 |
| 解析摘要 | `digests.yaml` 不存在时解析基础镜像的摘要并写入 |
| 构建 | `docker compose --file compose.yaml --file digests.yaml build`，四个镜像 |
| 生成密钥 | `secrets/` 下缺少的密钥与派生文件，权限 0444 |
| 数据目录 | 创建 `/srv/litellm` 下的目录并设置属主 |
| 校验配置 | `check-config`：不建立任何连接，校验引导配置的键、类型与跨字段规则 |
| 检查 PDF 沙箱 | 在网关镜像里执行 `/litellm-pdf-worker --check-sandbox`，landlock 不生效时停止（第 6.3 节） |
| 启动数据库 | 启动主库与备库，等到两者健康（备库健康即已进入流复制） |
| 启动其余服务 | `db-init` 安装 schema，随后是 Redis、两个网关与 Prometheus |
| 等待就绪 | 对每个网关执行 `healthcheck --ready`，最多等 5 分钟 |

一次性命令（`check-config`、`--check-sandbox`、`schema-hash`）都借用 `db-init` 服务来运行：它和网关用同一个镜像、同样的配置与密钥，但没有固定 IP，不会和运行中的网关实例冲突。

脚本成功结束后，**立即把 `secrets/` 目录备份到密钥管理系统**，然后做下面的验收。

**第 3 步：确认同步复制。**

```sh
docker compose ps --all
docker compose exec -u postgres pg-primary psql --no-psqlrc --command \
  "SELECT application_name, state, sync_state FROM pg_stat_replication"
```

`db-init` 应为 `Exited (0)`，其余服务为 `running`，带健康检查的都是 `healthy`。查询应返回一行 `pg_standby | streaming | sync`。

**第 4 步：就绪检查。**

```sh
docker compose exec gateway-1 /litellm-server --config /etc/litellm/litellm.toml healthcheck --ready
docker compose exec gateway-2 /litellm-server --config /etc/litellm/litellm.toml healthcheck --ready
curl --fail --silent --show-error https://gateway.example.com/health/ready
```

前两条退出码为 0；第三条经过 LB，返回 200，响应体里每项检查都是 ready。启动日志里不应出现 `single_node_dev` 的警告，`checks.postgres` 不应是 `sync_replication_unavailable` 或 `probe_stale`。

**第 5 步：确认 schema。**

```sh
docker compose run --rm --no-deps db-init schema-hash
docker compose exec -u postgres pg-primary psql --no-psqlrc --dbname=litellm --command '\dt' | tail -n 3
```

把第一条的输出记入发布记录（它是这个二进制对应的 schema 哈希，升级时用来判断 schema 是否变化），第二条应列出表（行数非零）。

**第 6 步：确认指标与告警规则。**

```sh
curl --silent 'http://127.0.0.1:9090/api/v1/targets?state=active' | grep -o '"health":"[a-z]*"'
curl --silent http://127.0.0.1:9090/api/v1/rules | grep -o '"name"' | wc -l
```

应看到两个 `"health":"up"`，规则数非零。

**第 7 步：引导首个平台管理员。**

浏览器打开 `https://gateway.example.com/ui`。数据库未初始化管理面时登录页进入引导向导，用 `secrets/litellm_master_key` 的内容创建首个 `platform_admin`（对应 `POST /admin/v1/bootstrap`，请求格式见 `https://gateway.example.com/swagger`）。引导完成后 master key 自动降级为 break-glass，`auth.break_glass` 默认是 `false`，即不可用。之后的组织、团队、模型、凭证与许可证都通过控制台或管理 API 创建，步骤见 `docs/release/cutover-runbook.md` 的 "Setting up the new system"。

**第 8 步：验证同步复制确实在保护提交（只在上线前做一次）。**

```sh
docker compose stop pg-standby
sleep 20
docker compose exec gateway-1 /litellm-server --config /etc/litellm/litellm.toml healthcheck --ready; echo "exit=$?"
docker compose start pg-standby
sleep 20
docker compose exec gateway-1 /litellm-server --config /etc/litellm/litellm.toml healthcheck --ready; echo "exit=$?"
```

备库停止期间应输出 `exit=1`（实例未就绪），恢复后回到 `exit=0`。

## 8. 参数说明与调优

### 8.1 PostgreSQL

| 参数 | 值 | 理由 |
|---|---|---|
| `shared_buffers` | 6GB | 主库容器上限 12 GB 的一半。常规建议是内存的 25%，这里主机还要承载备库、Redis 与网关，所以按容器上限而不是整机内存计算 |
| `effective_cache_size` | 9GB | 只影响规划器的估算：shared_buffers 加上容器内可用的页缓存 |
| `work_mem` | 16MB | 每个排序或哈希节点的上限。124 条业务连接同时各用一份约 2 GB，在容器上限内 |
| `maintenance_work_mem`、`autovacuum_work_mem` | 1GB、512MB | 建索引与 vacuum。4 个 autovacuum worker 同时运行最多 2 GB |
| `huge_pages` | try | 主机预留了大页时使用，否则退回普通页。预留方法：`vm.nr_hugepages` 设为（6 GB + 2 GB）÷ 2 MB 再加 5%，约 4300。预留的内存不能挪作他用，内存紧张的主机不要预留 |
| `io_method` | worker | PostgreSQL 18 起的异步 I/O，`worker` 是默认方式。`io_uring` 需要容器的 seccomp 配置放行相应系统调用，这里不使用 |
| `io_min_workers`、`io_max_workers` | 2、8 | PostgreSQL 19 把 18 的 `io_workers` 拆成了这两个参数，worker 数量按负载伸缩。沿用旧参数名会让服务器拒绝启动 |
| `effective_io_concurrency`、`random_page_cost` | 200、1.1 | NVMe SSD。机械盘或网络盘保持默认值 |
| `jit` | off | 网关的查询都是短事务，JIT 的编译开销大于收益 |
| `synchronous_commit` | on | 提交等待同步备库把 WAL 刷盘。这是财务保证的前提，网关的就绪检查会核对它 |
| `synchronous_standby_names` | FIRST 1 (pg_standby) | 一个具名同步备库 |
| `wal_compression` | lz4 | 压缩整页镜像，减少 WAL 量与复制流量，CPU 开销低于 zstd |
| `checkpoint_timeout`、`max_wal_size` | 15min、8GB | 拉长检查点间隔，减少整页镜像。代价是崩溃恢复要回放的 WAL 更多，恢复时间变长 |
| `wal_keep_size`、`max_slot_wal_keep_size` | 2GB、16GB | 备库短暂断开后能追上；长期离线时最多保留 16 GB，之后槽失效，按第 9.4 节重建备库 |
| `autovacuum_*` | 见文件 | 账本、预算账户与请求日志表写入密集。把触发比例从 20% 降到 5%，把成本上限从 200 提到 2000，让 vacuum 更早开始、在 SSD 上更快结束 |
| `log_min_duration_statement` | 500ms | 准入池的 `statement_timeout` 是 2 s，超过 500 ms 的语句值得看 |

不要在服务器端设置全局的 `statement_timeout`、`idle_in_transaction_session_timeout` 或 `lock_timeout`。网关按连接池在连接启动参数里设置自己的超时，全局值会改变没有在测试里覆盖过的行为。

### 8.2 Redis

| 参数 | 值 | 理由 |
|---|---|---|
| `maxmemory` | 3gb | 容器上限 4 GB，留 1 GB 给 AOF 重写时的写时复制与碎片 |
| `maxmemory-policy` | noeviction | 见下 |
| `appendonly`、`appendfsync` | yes、everysec | 重启后保留限流窗口、冷却状态与会话，最多丢 1 秒。Redis 里没有唯一的计费事实，丢失不影响账本 |
| `save ""` | 关闭 RDB 快照 | AOF 已带 RDB 前导，不需要第二套持久化 |
| `io-threads` | 2 | 网络读写分给 2 个线程，命令仍单线程执行。8 核主机上再多会和 PostgreSQL 抢 CPU |
| `activedefrag` | yes | 长期运行后回收碎片。需要 Redis 自带的 jemalloc，第 5.3 节的镜像按此编译 |
| `lazyfree-*` | yes | 大键的释放放到后台线程，不阻塞命令执行 |

`noeviction` 是本文的判断，设计文档没有规定淘汰策略。理由：Redis 里除了缓存，还有限流计数、并发许可、MCP 会话记录等状态，淘汰策略分不清它们。`allkeys-*` 会淘汰会话记录与许可，`volatile-*` 会淘汰带过期时间的限流计数，两者都是静默地改变行为。`noeviction` 在内存写满时让写命令报错，网关把它当作 Redis 故障处理（按 `ratelimit.fail_open` 的设置降级），并且有指标和日志可见。代价是必须监控内存：`used_memory` 超过 `maxmemory` 的 80% 时扩容，或缩短缓存的 TTL。

### 8.3 入口 LB

LB 由你们自己提供，需要满足：

| 项 | 要求 | 理由 |
|---|---|---|
| 类型 | 七层 HTTP，在 LB 上终止 TLS | 网关靠 `X-Forwarded-For` 得到客户端地址，没有实现 PROXY protocol |
| 后端目标 | `<主机>:4000` 与 `<主机>:4001`，HTTP/1.1，不需要会话保持；能选算法时用最少连接 | 两个实例共享 Redis 与 PostgreSQL 里的状态。流式请求的时长相差很大，按连接数分配比轮询均匀 |
| 健康检查 | 对每个目标 `GET /health/ready`，只把 200 视为健康 | 未就绪的实例返回 503，不应接流量 |
| `X-Forwarded-For` | 把直连客户端的地址写在最右一项（追加或覆盖都可以） | 网关只读最右一项（第 6.3 节） |
| WebSocket | 允许升级 | realtime 与 Responses 的 WebSocket |
| 响应缓冲 | 关闭 | SSE 流式响应必须逐块转发，缓冲会让客户端收不到增量 |
| 请求体上限 | 不小于网关自己的上限（`server.inbound.max_body_bytes` 与各上传路由的限制） | 由网关返回它自己的 413 |
| 读超时 | 3700 秒 | realtime 会话最长 60 分钟，Responses WebSocket 最长 3600 秒，再加余量。更短的值会从中间掐断长会话 |
| 到后端的空闲长连接 | 短于 5 分钟 | 网关在 `header_read_timeout`（第 6.3 节）后关闭空闲连接，LB 必须先关 |
| 重试 | 只在连不上后端时换另一个实例，已发出的 POST 不重试 | 重试会让同一个调用被执行和计费两次 |
| `/health/drain` | 不转发，返回 404 | 排空只从容器内部触发。它有令牌保护，但没有必要暴露到公网 |

有的 LB 只有一个空闲超时，同时管读超时与后端空闲连接（例如 AWS ALB）。这时设为 240 秒：代价是超过 4 分钟没有任何数据的请求与 WebSocket 会话会被 LB 断开；设得比 5 分钟长则会偶发 502。

管理面（`/admin`、`/ui`）需要限制来源时，在 LB 上按路径前缀设置来源白名单。

### 8.4 网关

引导配置保持默认值，按指标决定是否调整：

| 现象 | 调整 |
|---|---|
| 响应 503 `overloaded` | 并发达到 `server.inbound.max_concurrency`（默认 4096）。先确认不是上游变慢导致请求堆积，再调大 |
| 日志里连接池获取超时（`acquire_timeout` 5 s） | 调大对应的 `postgres.pools.*`，同时核对 `max_connections` 的预算（第 3 节） |
| 请求日志被丢弃的告警 | 调大 `request_log.queue_capacity` 或 `postgres.pools.logging` |
| L1 缓存命中率低且内存有余 | 调大 `cache.l1_capacity_bytes`，同时调大容器的 `mem_limit` |

容器的 `sysctls` 针对出站连接：`ip_local_port_range` 把临时端口扩大到约 5.5 万个；`tcp_slow_start_after_idle = 0` 让到供应商的长连接在空闲后不退回慢启动。

### 8.5 资源上限

`mem_limit` 把内存超用限制在单个容器内：某个服务超限时只有它被 OOM 杀掉，并由 `restart: unless-stopped` 拉起。CPU 只限制了网关（每个实例 3 核），两个实例满载时仍给数据库与 Redis 留下 2 核；数据库与 Redis 不设 CPU 上限。

### 8.6 其他主机规格的换算

| 主机 | pg-primary `mem_limit` / `shared_buffers` / `effective_cache_size` | pg-standby `mem_limit` / `shared_buffers` | redis `mem_limit` / `maxmemory` | 每个网关 `mem_limit` / `cpus` | `max_wal_size` |
|---|---|---|---|---|---|
| 4 vCPU / 16 GB | 6g / 3GB / 4GB | 2g / 1GB | 2g / 1500mb | 2g / 1.5（同时在 `[rag]` 设 `pdf_max_concurrent = 1`，使 1024 + 1 × 1024 MiB 不超过 2g） | 4GB |
| 8 vCPU / 32 GB（基线） | 12g / 6GB / 9GB | 4g / 2GB | 4g / 3gb | 3g / 3.0 | 8GB |
| 16 vCPU / 64 GB | 28g / 14GB / 22GB | 8g / 4GB | 8g / 6gb | 4g / 6.0 | 16GB |

备库的 `shared_buffers` 与 `effective_cache_size` 在 `standby-entrypoint.sh` 的最后两个 `-c` 参数里。16 vCPU 的主机把 `max_parallel_workers` 调到 12、`max_worker_processes` 调到 24、`io_max_workers` 调到 16、Redis 的 `io-threads` 调到 4。

## 9. 日常运维

### 9.1 查看状态与日志

```sh
cd /opt/litellm/deploy/compose/production
docker compose ps --all
docker compose logs --since 10m gateway-1 gateway-2
docker compose logs --since 10m pg-primary | grep -E 'ERROR|FATAL|PANIC'
docker stats --no-stream
```

### 9.2 滚动重启与配置变更

改了 `litellm.toml` 之后先校验，再逐个实例重启。对每个实例依次执行（以 `gateway-1`、主机端口 4000 为例）：

1. 校验：`docker compose run --rm --no-deps db-init check-config /etc/litellm/litellm.toml`
2. 在 LB 上摘除目标 `<主机>:4000`，等 LB 不再向它转发新请求。必须先摘除再排空：排空中的实例拒绝新的推理请求，但 `/health/ready` 仍返回 200，LB 不会自己停止转发。
3. 排空：

   ```sh
   docker compose exec gateway-1 /litellm-server --config /etc/litellm/litellm.toml drain
   ```

   退出码 0 表示在途请求已结束。非 0 时（超时）看 `docker compose logs gateway-1`，等在途的长流结束后再继续。
4. 重启：`docker compose up -d --no-deps --force-recreate gateway-1`
5. 等它就绪：`docker compose exec gateway-1 /litellm-server --config /etc/litellm/litellm.toml healthcheck --ready` 退出码为 0。
6. 在 LB 上恢复目标 `<主机>:4000`，等它的健康检查通过。
7. 对另一个实例重复。

不要用 `docker compose up -d` 一次重建两个实例，那会让入口中断。

PostgreSQL 的参数改动：标注为可 reload 的参数执行 `docker compose exec -u postgres pg-primary psql --no-psqlrc --command 'SELECT pg_reload_conf()'`（备库同样执行一次）；需要重启的参数（`shared_buffers`、`max_connections`、`io_method` 等）先重启备库，再重启主库。主库重启期间网关未就绪，属于维护窗口操作。

### 9.3 升级网关

1. 给当前镜像留一个回滚用的标签，然后切到新版本的源码并构建：

   ```sh
   docker image tag litellm-server:0.1.0 litellm-server:rollback
   git -C /opt/litellm fetch --tags
   git -C /opt/litellm checkout <新版本>
   cd /opt/litellm/deploy/compose/production
   ./bootstrap.sh build
   ```

   本地改过的配置文件与新版本冲突时，先按第 4.6 节的说明处理。新版本改了 workspace 版本号时，`compose.yaml` 里的镜像 tag 随之变化，下面命令里的 tag 以新的 `compose.yaml` 为准。

2. 判断 schema 是否变化：

   ```sh
   docker compose run --rm db-init; echo "exit=$?"
   ```

   `db init` 在库里的 schema 哈希与新二进制相同时不执行任何语句并退出 0；不同时拒绝并以非 0 退出，不会修改数据库。
3. 退出码为 0：按第 9.2 节逐个实例滚动（第 4 步的命令会用新镜像重建容器）。回滚是把 `litellm-server:rollback` 重新标回原 tag 后再滚动一遍。
4. 退出码非 0：新版本改了 schema。本项目不做在线迁移，schema 变更走"备份、重建、恢复"的维护流程（`docs/release/cutover-runbook.md` 的 "Rollback inside the Rust system" 与设计文档第 9 节），是单独的维护事件，不能滚动完成。先给新镜像留一个标签，再把运行用的标签指回旧镜像，另行安排窗口：

   ```sh
   docker image tag litellm-server:0.1.0 litellm-server:next
   docker image tag litellm-server:rollback litellm-server:0.1.0
   ```

   从这里到窗口里启动新网关之前，`litellm-server:0.1.0` 与 `litellm-server:rollback` 是旧版本，`litellm-server:next` 是新版本。`db-init` 固定用 `litellm-server:0.1.0`，所以 `docker compose run … db-init` 执行的是旧程序；要用新程序执行的命令按下文写成 `docker run … litellm-server:next`。下面两次例外的升级，在窗口里脚本执行成功并核对完之后，才把新版本标回并启动（手册 "Schema upgrade that removes the license tables" 第 10 项，"Schema upgrade that adds the credential address" 第 11 项；两个脚本连跑时只在后者执行一次）。逐个实例启动，等它就绪之后再做下一个：`healthcheck --ready` 每次只查一遍，实例还在启动时输出非 0，隔 5 秒再执行同一条，直到输出 `exit=0`；最多等 5 分钟（与 `bootstrap.sh` 相同），仍未就绪就停下来看 `docker compose logs <实例>`，不要做下一个：

   ```sh
   docker image tag litellm-server:next litellm-server:0.1.0
   docker compose up -d --no-deps --force-recreate gateway-1
   docker compose exec gateway-1 /litellm-server --config /etc/litellm/litellm.toml healthcheck --ready; echo "exit=$?"
   docker compose up -d --no-deps --force-recreate gateway-2
   docker compose exec gateway-2 /litellm-server --config /etc/litellm/litellm.toml healthcheck --ready; echo "exit=$?"
   ```

   手册里退回时“启动原来的程序”，先执行 `docker image tag litellm-server:rollback litellm-server:0.1.0`，再执行上面从 `up` 开始的四条命令。

   例外：取消许可证系统的那次升级在原库上执行一个脚本，不重建。步骤以 `docs/release/cutover-runbook.md` 的 "Schema upgrade that removes the license tables" 为准，其中执行脚本的命令在本部署里写成：

   ```sh
   docker compose exec -T -u postgres pg-primary psql --no-psqlrc --dbname=litellm \
     < /opt/litellm/scripts/upgrades/2026-12-28-remove-license.sql; echo "exit=$?"
   ```

   增加凭据地址（`credentials.base_url`）的那次升级同样在原库上执行一个脚本，不重建。步骤以 `docs/release/cutover-runbook.md` 的 "Schema upgrade that adds the credential address" 为准，其中执行脚本的命令在本部署里写成：

   ```sh
   docker compose exec -T -u postgres pg-primary psql --no-psqlrc --dbname=litellm \
     < /opt/litellm/scripts/upgrades/2026-12-30-credential-address.sql; echo "exit=$?"
   ```

   该节第 2 项（新程序的 `schema-hash`）在本部署里写成：

   ```sh
   docker run --rm --network none --read-only --tmpfs /tmp --user 65532:65532 \
     --cap-drop ALL --security-opt no-new-privileges:true \
     litellm-server:next schema-hash; echo "exit=$?"
   ```

   第 3 项和第 10 项（新程序的 `check-config`）写成下面的命令。`check-config` 不连接任何服务，也不读取 secret，所以不挂 secret、不接网络：

   ```sh
   docker run --rm --network none --read-only --tmpfs /tmp --user 65532:65532 \
     --cap-drop ALL --security-opt no-new-privileges:true \
     -v /opt/litellm/deploy/compose/production/config:/etc/litellm:ro \
     litellm-server:next check-config /etc/litellm/litellm.toml \
     --seed /etc/litellm/<seed 文件名>; echo "exit=$?"
   ```

   本部署默认的 `config/litellm.toml` 没有 `[seed]`，没有时去掉 `--seed` 一行的参数。配置了的：第 3 项改好的副本放在 `config/` 下另一个文件名，`--seed` 指向副本；第 10 项换过文件之后，`--seed` 指向 `[seed] path` 的那个文件（路径是容器内路径，`config/` 挂载在 `/etc/litellm`）。取消许可证那次的第 3、4 项用同样的两条命令。

   库还停在取消许可证之前的，在同一个窗口里按该节 "A database that still has the license tables" 的顺序执行这两个脚本。

升级 PostgreSQL、Redis、Prometheus 的小版本或打基础层补丁：改对应 Dockerfile 里的版本号与 SHA-256（只打基础层补丁时删除 `digests.yaml`），执行 `./bootstrap.sh build`，然后对该服务执行 `docker compose up -d --no-deps --force-recreate <服务>`。删除 `digests.yaml` 后四个镜像都会基于新的基础层重建，包括网关，网关按第 9.2 节滚动。PostgreSQL 先换备库再换主库，主库重启期间网关未就绪，属于维护窗口操作；Redis 重启期间网关的 Redis 检查为 `degraded`。PostgreSQL 的大版本升级需要 `pg_upgrade` 或导出导入，不在本文范围内。

### 9.4 重建备库

备库数据损坏、复制槽失效（主库日志出现 `invalidating slot "pg_standby"`）或备库落后太多时：

```sh
cd /opt/litellm/deploy/compose/production
docker compose stop pg-standby
docker compose rm --force pg-standby
find /srv/litellm/pg-standby -mindepth 1 -delete
docker compose exec -u postgres pg-primary psql --no-psqlrc --command \
  "SELECT pg_drop_replication_slot(slot_name) FROM pg_replication_slots WHERE slot_name = 'pg_standby' AND NOT active"
docker compose up -d pg-standby
docker compose logs --follow pg-standby
```

第三条命令清空**备库**的数据目录，执行前确认路径是 `pg-standby`。备库停止期间主库的提交阻塞、网关未就绪，这是预期行为；基础备份完成、备库进入 `streaming` 后自动恢复。

### 9.5 主库故障

适用于主库数据目录损坏或所在磁盘故障，而备库完好的情况。同步复制保证备库拥有每一个已确认的提交。**此流程未经演练验证，先在演练环境走一遍。**

1. 停止写入方与主库：

   ```sh
   docker compose stop gateway-1 gateway-2 pg-primary
   ```

2. 提升备库，并确认它已退出恢复模式（应返回 `f`）：

   ```sh
   docker compose exec pg-standby pg_ctl promote --wait
   docker compose exec pg-standby psql --no-psqlrc --tuples-only --username=postgres --dbname=postgres --command 'SELECT pg_is_in_recovery()'
   ```

3. 用提升后的节点重新播种主库的数据目录。先修复或更换主库的磁盘，保证 `/srv/litellm/pg-primary` 可用。原目录需要留证时先整体移走，不要直接删除：

   ```sh
   mv /srv/litellm/pg-primary /srv/litellm/pg-primary.failed
   install -d -m 0700 -o 999 -g 999 /srv/litellm/pg-primary
   docker compose run --rm --no-deps --user postgres --entrypoint bash pg-primary -c '
     set -Eeuo pipefail
     umask 077
     printf "pg-standby:5432:*:replicator:%s\n" "$(cat /run/secrets/postgres_replication_password)" > /tmp/pgpass
     pg_basebackup --dbname="host=pg-standby port=5432 user=replicator passfile=/tmp/pgpass" --no-password \
       --pgdata="$PGDATA" --wal-method=stream --checkpoint=fast --progress
   '
   ```

4. 停掉旧备库并清空它，启动主库，再让备库从主库重新引导：

   ```sh
   docker compose stop pg-standby
   docker compose rm --force pg-standby
   find /srv/litellm/pg-standby -mindepth 1 -delete
   docker compose up -d pg-primary pg-standby
   docker compose exec -u postgres pg-primary psql --no-psqlrc --command \
     "SELECT application_name, state, sync_state FROM pg_stat_replication"
   ```

   第 3 步的基础备份里没有 `standby.signal`，主库以读写方式启动；数据目录非空，入口脚本不会再初始化。旧的复制槽不在基础备份里，备库的引导脚本会重新创建。

5. 看到 `pg_standby | streaming | sync` 后启动网关：`docker compose up -d gateway-1 gateway-2`，再按第 7 节第 4 步检查就绪。

备库和主库同时丢失（整机故障）时，从第 9.6 节的备份恢复，恢复点是最近一次备份。备份点之后的计费记录要按 `docs/release/dr-drills.md` 的 PITR 流程用 `billing.maintenance = true`、`billing-import` 与 `restore-gate` 处理，不能直接恢复后开放流量。

### 9.6 备份与恢复

每日对主库做一次自定义格式的逻辑备份，脚本是部署目录里的 `backup.sh`：导出到 `/srv/litellm/backup`，删除 14 天前的备份。

文件 `/etc/systemd/system/litellm-backup.service`：

```ini
[Unit]
Description=LiteLLM database backup
Requires=docker.service
After=docker.service

[Service]
Type=oneshot
ExecStart=/opt/litellm/deploy/compose/production/backup.sh
```

文件 `/etc/systemd/system/litellm-backup.timer`：

```ini
[Unit]
Description=Daily LiteLLM database backup

[Timer]
OnCalendar=*-*-* 18:30:00 UTC
Persistent=true

[Install]
WantedBy=timers.target
```

```sh
sudo systemctl daemon-reload
sudo systemctl enable --now litellm-backup.timer
sudo systemctl start litellm-backup.service
ls -l /srv/litellm/backup
```

- 备份文件含全部业务数据（凭证是 KEK 加密后的密文），按生产数据的级别保护，并复制到异地。`secrets/` 目录单独备份，两者缺一都无法恢复。
- 备份期间主库上有一个长事务，会推迟 vacuum 回收，安排在低峰时段（上面是 UTC 18:30）。
- 保留期 14 天是本文的默认值，按合规要求调整。

恢复到一个新库并验证（仓库的演练用例 `e2e::drills::dump_restore_into_a_fresh_database_preserves_the_ledger` 覆盖了这条路径）：

```sh
cd /opt/litellm/deploy/compose/production
docker compose stop gateway-1 gateway-2
docker compose exec -u postgres pg-primary psql --no-psqlrc --command 'ALTER DATABASE litellm RENAME TO litellm_before_restore'
docker compose exec -u postgres pg-primary psql --no-psqlrc --command 'CREATE DATABASE litellm OWNER gateway'
docker compose exec -T -u postgres pg-primary pg_restore --dbname=litellm --role=gateway --no-owner --exit-on-error < /srv/litellm/backup/<备份文件>
docker compose run --rm db-init; echo "exit=$?"
docker compose up -d gateway-1 gateway-2
```

`db-init` 退出 0 说明恢复出的 schema 哈希与二进制一致。旧库 `litellm_before_restore` 在确认恢复结果之前保留，之后由操作人显式删除。每季度至少做一次恢复演练。

### 9.7 密钥轮换

| 密钥 | 步骤 |
|---|---|
| TLS 证书 | 在 LB 上更换，本项目不涉及 |
| `gateway` 的数据库口令 | 生成新口令，`ALTER ROLE gateway PASSWORD '...'`，同时更新 `postgres_gateway_password` 与 `litellm_pg_url`，按第 9.2 节滚动重启网关。已建立的连接不受影响，滚动期间新旧实例都能工作 |
| `replicator` 的口令 | `ALTER ROLE replicator PASSWORD '...'`，更新 `postgres_replication_password`，重建 `pg-standby` 容器（`docker compose up -d --no-deps --force-recreate pg-standby`，数据目录保留，不会重新引导） |
| Redis 口令 | 更新 `redis_password`、`redis_auth.conf`、`litellm_redis_url` 三个文件，重建 `redis` 容器后立即滚动重启网关。其间网关的 Redis 检查为 `degraded`，限流按 `ratelimit.fail_open` 的设置处理 |
| KEK | 不是替换文件。先在每个实例的 `litellm.toml` 里追加新的 `[[kek]]`（新的密钥文件）并滚动重启，之后的步骤按 `docs/release/oncall-handbook.md` 的 "KEK rotation"。缺少当前 KEK 或仍在包裹数据密钥的 KEK 的实例会拒绝启动（退出码 4），所以旧 KEK 的文件与配置项不能提前删除 |
| master key | 引导后已降级为 break-glass。启用过 break-glass 之后必须轮换：替换文件并滚动重启 |
| 排空令牌、指标令牌 | 替换文件，滚动重启网关；指标令牌还要重建 `prometheus` 容器 |

用 `ALTER ROLE ... PASSWORD` 时在 psql 里用 `\password gateway` 交互输入，口令不会进入 shell 历史与服务器日志。

### 9.8 停止与启动

只停两个网关，PostgreSQL、Redis 与 Prometheus 继续运行：

```sh
cd /opt/litellm/deploy/compose/production
./bootstrap.sh stop
```

先在 LB 上摘除两个目标再执行；每个网关最多有 150 秒优雅停机。重新启动用 `./bootstrap.sh start`，它等两个网关都就绪才返回。

停止整套栈时，网关停下之后再停其余服务，数据层最后停：

```sh
docker compose stop prometheus
docker compose stop redis pg-standby pg-primary
```

启动同样用 `./bootstrap.sh start`。主机重启后 Docker 会按 `restart: unless-stopped` 拉起重启前在运行的服务，手动停掉的服务不会自动启动；备库比主库晚就绪的那段时间里网关未就绪，属正常。

不要执行 `docker compose down --volumes`。数据卷绑定到 `/srv/litellm` 下的目录，该命令删除卷定义但不删目录内容，容易让人误判数据状态。

## 10. 监控

- **指标。** Prometheus 在 `127.0.0.1:9090`，通过 SSH 端口转发访问（`ssh -L 9090:127.0.0.1:9090 <主机>`）。告警规则与阈值的说明见 `docs/release/alert-baseline.md`，每条告警的 `runbook` 注解指向 `docs/release/oncall-handbook.md` 的对应小节。
- **就绪。** 对 `https://gateway.example.com/health/ready` 做外部拨测。响应体的 `checks` 列出 PostgreSQL、KEK、配置同步与 Redis 各项的状态。
- **复制。** 定期查看 `SELECT application_name, state, sync_state, replay_lag FROM pg_stat_replication`。
- **Redis 内存。** `docker compose exec redis sh -c 'redis-cli --no-auth-warning -a "$(cat /run/secrets/redis_password)" info memory' | grep -E 'used_memory_human|maxmemory_human|mem_fragmentation_ratio'`。超过 `maxmemory` 的 80% 时处理（第 8.2 节）。
- **慢查询。** `docker compose exec -u postgres pg-primary psql --no-psqlrc --command "SELECT calls, round(mean_exec_time::numeric, 2) AS mean_ms, left(query, 80) FROM pg_stat_statements ORDER BY total_exec_time DESC LIMIT 10"`。
- **磁盘。** `/srv/litellm` 下各盘的使用率超过 80% 时告警。请求日志与 `spend_events` 的保留期见 `[retention]`、`[request_log]`、`[billing.retention]`。
- **trace。** 需要 OTLP trace 时，在 `litellm.toml` 里设置 `[telemetry.otlp] endpoint` 指向已有的采集器（只支持 `http/protobuf` 与 `http/json`）。

## 11. 故障排查

网关进程的退出码（`docker compose ps --all` 或 `docker inspect --format '{{.State.ExitCode}}'`），失败的步骤在日志的 `startup_failed { step, error_kind }` 里：

| 退出码 | 含义 | 处理 |
|---|---|---|
| 0 | 正常停止 | |
| 1 | 其他错误 | 看日志 |
| 2 | 用法或配置无效（未知键、类型错误、URL 语法、跨字段规则） | `check-config`。错误只给键路径与类别，不回显取值 |
| 3 | 数据库的 schema 哈希与二进制不一致，或 schema 不存在 | 镜像版本与数据库不匹配，见第 9.3 节 |
| 4 | 启动依赖失败：PostgreSQL 不可达、密钥文件读不到、KEK 加载失败或缺失 | 检查 `pg-primary` 状态、`secrets/` 下文件是否存在且为 0444 |

常见现象：

| 现象 | 原因与处理 |
|---|---|
| 网关 `unhealthy`，`checks.postgres = sync_replication_unavailable` | 备库不在 `streaming | sync`。看 `pg_stat_replication` 与备库日志；备库的 `application_name` 必须是 `pg_standby`；`gateway` 必须是 `pg_monitor` 成员（`\du gateway`） |
| `checks.postgres = probe_stale` | 写事务提交不了：备库停了（提交在等同步确认），或主库磁盘满 |
| `db-init` 一直不结束 | 它的提交在等同步备库。确认 `pg-standby` 为 `healthy` |
| `pg-primary` 首次启动后反复重启，日志停在建角色的 SQL | 密钥文件缺失或不可读（0444），或 `postgres_superuser_password` 为空。修正后直接重启，半成品目录会被丢弃重来 |
| `pg-primary` 启动即退出，日志里是 `unrecognized configuration parameter` | `postgresql.conf` 里有 PostgreSQL 19 不认识的参数（例如 18 的 `io_workers`） |
| 构建镜像时 `groupadd` 报 GID 999 已存在 | 新的 `ubuntu:26.04` 基础层占用了 999。不要改成别的 uid 了事：主机上数据目录的属主（`bootstrap.sh` 的 `create_data_directories`）必须同步改成新 uid |
| `pg-standby` 反复重启，日志里是 `password authentication failed` | `postgres_replication_password` 与主库里 `replicator` 的口令不一致（主库初始化之后改过文件）。按第 9.7 节用 `ALTER ROLE` 对齐 |
| 客户端持续收到 502 或 503 | LB 没有健康的目标：两个网关都未就绪或都被摘除，或安全组没有对 LB 放行 4000、4001 |
| 客户端偶发 502，网关日志里没有对应请求 | LB 复用了网关已关闭的空闲连接。LB 到后端的空闲超时必须短于 `header_read_timeout`（第 8.3 节） |
| 流式响应一次性到达 | LB 或它前面的 CDN 在缓冲响应（第 8.3 节） |
| 网关日志里客户端地址都是 LB 的地址 | `server.trusted_proxies.cidrs` 没有包含 LB 的地址，或 LB 没有发送 `X-Forwarded-For` |
| `/ui` 返回 503 `console_not_built` | 镜像由旧源码构建，程序里没有嵌入控制台。更新源码后执行 `./bootstrap.sh build`，再按第 9.2 节逐个更新网关 |
| Redis 写命令报 `OOM command not allowed` | 达到 `maxmemory`（第 8.2 节） |
| 改了配置文件但容器里还是旧内容 | 挂载的是单个文件。本文的配置都按目录挂载，确认没有改成文件挂载 |

值班时的业务侧处理（不确定的计费操作、配置传播、出站投递等）见 `docs/release/oncall-handbook.md`。

## 12. 上线检查清单

- [ ] 第 1.1 节尚未验证的各项已在目标环境验证，PostgreSQL 19 上的 `test_suite` 结果已记录
- [ ] `secrets/` 已备份到密钥管理系统，KEK 的备份与数据库备份分开存放
- [ ] 四个镜像都基于同一个 `ubuntu:26.04` 摘要构建，摘要、各软件的版本与 `schema-hash` 已记录；镜像重建（安全更新）有负责人和周期
- [ ] `pg_stat_replication` 显示 `pg_standby | streaming | sync`，第 7 节第 8 步的停备库验证通过
- [ ] 两个网关 `/health/ready` 为 200，启动日志无 `single_node_dev` 警告
- [ ] 4000、4001 只对 LB 开放；网关日志里的客户端地址是真实来源，不是 LB 的地址
- [ ] 首个 `platform_admin` 已引导，`auth.break_glass` 为 `false`
- [ ] 备份定时器已启用，做过一次恢复演练
- [ ] Prometheus 两个 target 为 up，告警已接到通知渠道
- [ ] 主库与备库的数据目录在不同物理盘上
- [ ] 滚动重启（第 9.2 节）与主库故障恢复（第 9.5 节）各演练过一次
- [ ] 项目级的上线门禁见 `docs/release/go-live-checklist.md`

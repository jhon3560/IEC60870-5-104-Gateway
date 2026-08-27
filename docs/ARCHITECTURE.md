# SCADA 数据采集网关 — 程序设计与架构

> 版本 v2.0.0 · 基于 Rust + Tauri 2 + Vue 3 · 代码库: 见文末模块地图

## 1. 定位

本仓库交付一个**生产级 IEC 60870-5-104 数据采集网关**：

- 协议引擎（iec104sim-core）双端（主站采集 / 从站模拟）复用；
- 采集、工程、存储、高可用全部收敛到无头守护进程 `scada_gatewayd`；
- 浏览器控制台（REST + WebSocket）与 Tauri 桌面壳共用同一套服务层。

> 上游说明：协议模拟器与桌面壳部分基于开源项目 [Karl-Dai/IEC60870-5-104-Simulator](https://github.com/Karl-Dai/IEC60870-5-104-Simulator)（MIT）扩展。

## 2. 系统组成

```mermaid
flowchart TB
    subgraph UI["控制台"]
        WEB["浏览器控制台<br/>master-frontend · Vue 3 + TS"]
        SHELL["Tauri 桌面壳<br/>iec104master-app"]
    end

    subgraph GW["scada_gatewayd 守护进程 (iec104master-app/bin)"]
        HTTP["axum REST(52 路由) + WS 广播<br/>鉴权中间件 · CORS 白名单 · 静态托管"]
        subgraph SVC["scada_* 服务层(与桌面壳共用)"]
            DB[("scada_db<br/>SQLite v6")]
            AUTH["scada_auth<br/>Argon2id 会话"]
            CLU["scada_cluster<br/>高可用"]
            INF["scada_influx<br/>时序 sink"]
            SRV["scada_service<br/>业务层"]
            CMD["scada_cmd<br/>Tauri 命令"]
        end
        RT["scada_runtime 运行时引擎<br/>链路/仲裁/分发/集群门控"]
    end

    CORE["iec104sim-core 协议引擎<br/>帧重组/ASDU 编解码/布局参数化/TLS/流控"]
    RTU[("RTU / 子站设备<br/>同一站可配主备双链路")]
    TS[("时序库<br/>InfluxDB 1.x / VictoriaMetrics")]

    WEB -->|"REST /api/* + WebSocket /api/ws<br/>Cookie 会话 / Bearer 票据"| HTTP
    SHELL --> CMD
    CMD --> SRV
    HTTP --> SRV
    HTTP --> RT
    SRV --> DB
    SRV --> AUTH
    SRV --> CLU
    SRV --> INF
    INF --> TS
    RT --> CORE
    CORE <-->|"IEC 60870-5-104<br/>TCP / TLS(出站)"| RTU
```

三个 Cargo crate（workspace）：

| crate | 内容 |
|-------|------|
| `iec104sim-core` | 纯协议引擎，无 UI 依赖。master（主站客户端）/ slave（从站服务端）/ 帧与 ASDU 编解码 / AsduLayout（地址长度参数化）/ TLS 双向认证 / k-w 流控 |
| `iec104master-app` | 主站应用。lib = scada_* 模块 + Tauri 命令层；bin = `scada_gatewayd`（守护进程）、`scada_demo`（演示/模拟器）、桌面壳 |
| `iec104sim-app` | 从站模拟器 Tauri 桌面应用（复用 core 的 slave 引擎） |

前端：`master-frontend`（Vue 3 + TypeScript，REST/WS 传输）；`frontend`/`shared-frontend` 为上游模拟器 UI。

### 2.1 高可用拓扑（三节点）

```mermaid
flowchart TB
    subgraph NA["节点 A · scada_gatewayd"]
        A1["站1 链路(主)"] --- A2["站2 链路(备)"]
    end
    subgraph NB["节点 B · scada_gatewayd"]
        B1["站1 链路(备)"] --- B2["站2 链路(主)"]
    end
    subgraph NC["节点 C · scada_gatewayd"]
        C1["参与仲裁 / 负载均衡"]
    end
    RTU1[("站 1 RTU")] --> A1
    RTU1 --> B1
    RTU2[("站 2 RTU")] --> A2
    RTU2 --> B2
    NA <-->|"心跳 2s · 配置同步 AES-256-GCM · 多数派仲裁"| NB
    NB <--> NC
    NA <--> NC
```

### 2.2 部署视图

```mermaid
flowchart TB
    USER["运维浏览器 / 桌面壳"] -->|"http://&lt;网关IP&gt;:9090<br/>访问令牌"| GW
    subgraph PROD["生产服务器"]
        GW["scada-gatewayd<br/>systemd 托管 · 无头守护进程"]
        DB[("SQLite<br/>配置 + SOE 归档")]
    end
    GW --- DB
    GW -->|"行协议 HTTP"| INFLUX["InfluxDB 1.x :8086"]
    GW -->|"行协议 HTTP"| VM["VictoriaMetrics<br/>单机 :8428<br/>集群 vminsert :8480 / vmselect :8481"]
    GW -->|"IEC 60870-5-104<br/>TCP / TLS 出站"| RTU[("RTU / 子站")]
```

## 3. 模块地图（iec104master-app/src）

| 模块 | 职责 | 关键点 |
|------|------|--------|
| `scada_db.rs` | SQLite 配置库与归档 | 建表/迁移（SCHEMA_VERSION=6，逐版本补列）、CRUD、参数 upsert、config dump/import |
| `scada_runtime.rs` | 运行时引擎 | `RuntimeManager`→`StationRuntime`→`LinkRuntime` 三级生命周期；链路主备仲裁（优先级+稳定期抢占）；dispatcher 数据分发（变换→快照/SOE）；SOE 归档写通道（独立线程批量事务）；事件总线 broadcast |
| `scada_service.rs` | 纯服务层 | 配置/运行/查询操作，守护进程与 Tauri 命令共用；趋势查询（注入防护见 §7.3）；密码脱敏读写 |
| `scada_auth.rs` | 认证与会话 | Argon2id 哈希；服务端会话表（7 天滑动）；登录限速 5 次/60 秒；改密；GC（见 §6.2） |
| `scada_cluster.rs` | 高可用 | 主备/负载均衡、多数派仲裁、所有权哈希、配置同步（AES-256-GCM）、心跳/评估循环、事件环 |
| `scada_influx.rs` | 时序存储 sink | 三层架构：行协议编码（转义/整型后缀/NaN 拒写）→ `StorageBackend` trait → 具体后端（`Influx1xBackend`/`VictoriaBackend`，`make_backend` 按 storage_type 热切换）；批量写线程、有界缓冲。详见 `docs/STORAGE_BACKEND_GUIDE.md` |
| `scada_cmd.rs` / `commands.rs` | Tauri 命令层 | 桌面壳 IPC；104 协议调试模式命令（`create_connection` 等）；路径白名单（H10） |
| `bin/scada_gatewayd.rs` | 守护进程 | axum 路由表、鉴权中间件、WS 广播、静态前端、日志初始化、集群空令牌保护 |
| `bin/scada_demo.rs` | 演示工具 | `slave` 无头从站模拟器（变位/爬坡演示数据）；`seed` 写入演示配置 |

## 4. 数据流

```mermaid
flowchart LR
    RTU[("RTU")] -->|"TCP/TLS 帧"| LINK["LinkRuntime<br/>帧重组/解析/确认/流控"]
    LINK --> DEDUP{"链路去重<br/>(CA, IOA, 类型)"}
    DEDUP --> ARB["活跃链路仲裁<br/>health: 心跳/丢包/RTT"]
    ARB --> DISP["dispatcher 分发"]
    DISP --> TX["工程变换<br/>scale/offset/invert/限幅"] --> SNAP[("实时快照")]
    DISP --> CHG["变位检测"] --> SOE["SOE 环形缓冲<br/>2000 条/站"]
    SOE --> SQL[("SQLite soe_archive<br/>独立线程批量事务")]
    SOE --> TS1[("时序库 scada_soe<br/>行协议")]
    DISP --> PER["周期快照"] --> TS2[("时序库 scada_yx/yc/kwh<br/>间隔可配")]
    DISP --> SB["StorageBackend trait<br/>kind/write/test"] --> INFLUX["Influx1xBackend<br/>/write"]
    SB --> VICT["VictoriaBackend<br/>/write | /insert/0/influx/write"]
    DISP --> BC["事件广播 broadcast"] --> WS["WS 推送<br/>data / soe / link_state / …"]
```

链路接收侧有界队列（4MB），时序 sink 有界缓冲（2 万行），全链路内存有上界；Influx/VM 宕机时丢弃计数而非阻塞采集。

## 5. 协议引擎（iec104sim-core）

- **帧层**：`extract_frames` 垃圾前缀一次性 drain（O(n) 定位帧头，防高速垃圾流 CPU DoS）；截断帧长度校验；`t0` 为唯一超时源。
- **ASDU**：全标准类型解析/编码（遥信/遥测/累计量/SOE 含 CP24/CP56 时标、打包 SQ=1、遥控/设点/步位/归一化等）。
- **布局参数化（AsduLayout）**：CA 1/2 字节、COT 1/2 字节、IOA 1/2/3 字节，主站收发与从站全链路参数化（`validate()` 运行时校验，非法布局回退默认 2/2/3）。
- **流控**：k 发送窗口 + w 确认窗口，等待有 1 秒超时防死锁；spontaneous 突发独立任务，防读环死锁。
- **TLS**：双向认证（主站 client / 从站 acceptor）；主站默认严格校验主机名（`accept_invalid_hostnames` 显式开关，默认 false）；从站 `require_client_cert` 因 native-tls 限制 fail-fast（启动即报错，绝不"以为有认证"）。

## 6. 鉴权与安全设计

### 6.1 双通道鉴权（中间件 `auth_check` 统一判定）

| 通道 | 凭据 | 用途 | 校验 |
|------|------|------|------|
| 机器通道 | `SCADA_GATEWAY_TOKEN` | 节点互信（心跳/配置同步）、运维脚本 | Bearer 头比对；WS 与 `/api/cluster/*` 允许 `?token=` 查询参数，其余路径只认 Header（防 URL 进日志） |
| 用户通道 | 登录会话 | 控制台人工操作 | ① Cookie（浏览器同源）② Bearer 会话票据（桌面壳跨源，SameSite=Lax Cookie 不会被携带）——同一 session_id，同一滑动/登出语义 |

要点：
- 密码 Argon2id 加盐哈希存 SQLite（`users` 表），**不存明文**；
- 会话 7 天滑动续期，登出服务端即删（WS 每 30 秒校验会话，失效由服务端主动断开）；
- 登录限速：同 (IP, 用户名) 连续 5 次失败锁 60 秒；
- **默认密码保护**：会话带 `default_pwd` 标记，未改密前拒绝一切非 GET、非 `/auth/*` 写操作（403 提示改密）；改密成功后该用户全部既有会话即时解锁；
- GC：过期会话 + 超 1 小时未活动的限速记录，每 10 分钟清理；
- CORS：AllowOrigin 白名单谓词 + `allow_credentials`，非白名单跨源一律拒绝。

### 6.2 集群安全

- 节点互信完全依赖机器令牌；**令牌为空时集群启用即自动禁用**（启动 ERROR 告警并持久化），避免节点互相 401 判死；
- 配置同步（含存储凭据）经 **AES-256-GCM 加密**（密钥由令牌 SHA-256 派生），默认 `syncStorage=false`（凭据不进同步流）；
- 同步开关、心跳、评估均记入集群事件环，UI 可查。

## 7. 存储设计

### 7.1 SQLite（配置 + 归档）

Schema v12（`soe_archive` 含 `category`/`protocol` 列）：

```
groups(id, name, parent_id, sort_order)
stations(id, station_id TEXT UNIQUE, group_id, name, enabled, created_at)
links(id, station_id, link_id, name, ip, port, common_addr, role, priority, enabled,
      use_tls, ca_file, cert_file, key_file, accept_invalid_certs,
      accept_invalid_hostnames, tls_version)
points(id, station_id, point_id, target_name, category YX/YC/SOE/KWH, asdu_type_id,
       unit, scale, offset, invert, range_lo, range_hi)
station_params(station_id UNIQUE, asdu_addr_len, cot_len, ioa_len, t0..t3, k, w,
       gi_ioa, gi_interval, counter_interval, clock_sync_interval)
soe_archive(id, station_id, ts, point_id, target_name, category, old_value, new_value,
       quality, source_link, protocol)
app_settings(key, value)          -- influx_config / cluster_config 等
users(id, username UNIQUE, password_hash, created_at)
```

迁移策略：`PRAGMA user_version` 逐版本推进，已有库补列用 `PRAGMA table_info` 检测后 ALTER（v6 增补 links.accept_invalid_hostnames 即为实例）。

### 7.2 时序库（InfluxDB 1.x / VictoriaMetrics 双后端，三层架构）

- 三层：行协议编码层（`point_line`/`soe_line`）→ `StorageBackend` trait（`kind`/`write`/`test`）→ 具体后端（`Influx1xBackend`/`VictoriaBackend`）；`make_backend` 按 `storageType` 选择，运行时热切换。详见 `docs/STORAGE_BACKEND_GUIDE.md`；
- `storageType: "influx" | "victoria"`，VM 支持集群模式（`vmCluster`：写入 vminsert:8480 的 `/insert/0/influx/write` / 查询 vmselect:8481）；
- 行协议三序列：测点变位（`scada_yx`/`scada_yc`/`scada_kwh`）、SOE `scada_soe`、周期快照（间隔可配）；
- tag 已含 `station_id`/`point_id`/`protocol`/`link_id`/`name`/`unit`（SOE 另含 `source_link`），`category` 由 measurement 隐含；
- 部署模板：InfluxDB 强制 HTTP 认证 + TSI 索引（tsi1）+ 默认保留 1 年；VM 全部组件 `-httpAuth`；凭据由 `db-manage.sh` 首次启动随机生成写入 `.env`（0600）；
- 网关侧密码脱敏：配置读取返回空密码，保存时空值保留旧值。

## 8. 并发模型

| 任务 | 载体 | 说明 |
|------|------|------|
| 每链路接收循环 | tokio task | 读→帧重组→解析→分发；有界队列缓冲 |
| 主备仲裁/督导 | StationRuntime 内周期任务 | 健康评估、切换、GI 周期召唤 |
| SOE 归档 | 独立线程 + mpsc | 批量事务，不阻塞采集 |
| 时序写入 | 独立线程 | 1s/2000 行一冲，5s 超时，有界缓冲 |
| 事件广播 | tokio broadcast | WS 循环转发（lagged 时上报丢弃计数） |
| 集群 | ClusterManager 任务 | 2s 心跳 / 评估 / 配置同步 / 事件环 |
| 会话 GC | tokio interval | 每 10 分钟 |

## 9. 关键上限与常量

| 项 | 值 |
|----|-----|
| IOA 上限（3 字节） | 0xFFFFFF |
| 批量加点 | ≤ 100,000/次（限量反序列化，超限即报错） |
| k / w 窗口 | ≤ 16,383 |
| SOE 环形缓冲 | 2,000 条/站 |
| 链路接收队列 | 4 MB 有界 |
| 时序缓冲 | 20,000 行有界 |
| 登录限速 | 5 次/60 秒/来源 |
| 会话有效期 | 7 天滑动 |
| 默认账号 | admin / hxzn@8888（首登强制改密后才能写操作） |

## 10. 测试体系

- **Rust**：workspace 36 套件——单元（DB CRUD/迁移/行协议/鉴权/会话/改密解锁/限速）+ 集成（headless 主从互操作、TLS 互认与重连、布局互操作 layout_interop、大 GI 吞吐、有界队列防死锁）。
- **前端**：36 用例（vitest，6 文件）——API 封装、格式化、状态管理。
- **手工演练**：HA 主备切换/负载均衡/三节点多数派（记录见 HA_PLAN.md）；端到端鉴权（票据/403/401/登出失效）用 curl 全流程验证。

## 11. 二次开发指引

- **加一个 REST 接口**：`scada_service.rs` 加函数 → `scada_gatewayd.rs` `router()` 挂路由（自动过鉴权中间件）；
- **加一个协议类型**：core 的 `asdu_decode/asdu_encode` 按 type_id 分发处扩展，注意布局参数化路径；
- **改 DB schema**：升 `SCHEMA_VERSION` + 新迁移块（先 PRAGMA 检测再 ALTER），保持旧库可升级；
- **改鉴权语义**：只动 `scada_auth.rs` 与中间件，`session_from_request` 是双通道汇聚点；
- 提交前必跑：`cargo test --workspace`、`cd master-frontend && npx vue-tsc -b && npm test && npm run build`。

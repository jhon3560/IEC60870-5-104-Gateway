# SCADA 数据采集网关 — 程序设计与架构

> 最后更新 2026-12-15（§2026-12 审计后）。能力清单见 [FEATURES.md](FEATURES.md)，
> 没做的/打折扣的见 [KNOWN_LIMITATIONS.md](KNOWN_LIMITATIONS.md)。

## 1. 定位

面向发电/能源企业的**数据采集网关**：南向对接 RTU/子站/电表/PLC/OPC UA 服务器，
北向落 SQLite + 时序库（InfluxDB 1.x / VictoriaMetrics）并推送 MQTT，配套浏览器控制台与
Tauri 桌面壳；同时提供 IEC104 / IEC102(FT1.2) 从站**模拟器**用于联调。

## 2. 系统组成

| 组件 | 产物 | 职责 |
|---|---|---|
| `iec104sim-core` | lib | 纯协议引擎：IEC104 主/从、IEC102（私有 APCI 方言 + **标准 FT1.2**）、FT1.2 帧编解码、标准 102 ASDU、ASDU 编解码、地址布局、时序约束、日志/去重等 |
| `iec104master-app` | lib + `scada_gatewayd` + `scada_demo` | 网关主体：运行时（站/链路/仲裁/分发）、配置库、服务层、鉴权、集群、南向驱动（104/102/Modbus/OPC UA）、北向（时序库/MQTT）、REST/WS 守护进程、Tauri 命令层 |
| `iec104sim-app` | Tauri app | 从站模拟器（104 从站：全 ASDU、k/w、SBO、分组召唤、TLS/mTLS、周期变位） |
| `master-frontend` | Vue 3 | 浏览器控制台（也供桌面壳内嵌） |

```mermaid
flowchart LR
  subgraph Southbound[南向采集]
    RTU["RTU / 子站<br/>IEC104"] --> L104["104 主站驱动<br/>(core MasterConnection)"]
    METER["电表 / ERTU<br/>IEC102 FT1.2"] --> L102["102 FT1.2 主站<br/>(串口或 TCP)"]
    PLC["PLC / 仪表<br/>Modbus"] --> LMB["Modbus 主站<br/>TCP / UDP / RTU 共享总线"]
    OUAS["OPC UA 服务器"] --> LU["OPC UA 主站<br/>(独立线程轮询)"]
  end
  L104 --> ARB
  L102 --> ARB
  LMB --> ARB
  LU --> ARB
  ARB["StationRuntime<br/>链路仲裁 / 活跃链路"] --> DISP["dispatch<br/>CA 过滤 → 点表匹配 → 工程变换"]
  DISP --> SNAP["实时快照"]
  DISP --> SOE["SOE 环形 2000/站"]
  SOE --> SQL["SQLite soe_archive<br/>独立线程批量事务(重试3次)"]
  SOE --> TS["时序库 sink<br/>InfluxDB 1.x / VictoriaMetrics"]
  DISP --> TS
  DISP --> MQ["MQTT sink"]
  TS -.失败落盘.-> SP1[("influx_spool<br/>128MB")]
  MQ -.满/失败落盘.-> SP2[("mqtt_spool<br/>64MB")]
  SNAP --> WS["REST / WS (gatewayd)<br/>或 Tauri 事件"]
```

### 2.1 高可用拓扑

- 节点级：`active_standby`（按 priority 选主，次节点热备）或 `sharded`（按子站哈希分布）；
- 仲裁：3 节点严格多数派；2 节点需 `witness_url`；仲裁失败 → `fenced`（停采，防脑裂）；
- 配置同步：在线广播 + 启动追赶；负载 **AES-256-GCM 加密**（密钥 = 令牌 SHA-256），`syncStorage`
  决定凭据是否随同步走；拥有者切换后非拥有节点的趋势查询自动代理。

## 3. 模块地图（`iec104master-app/src`）

| 模块 | 职责 | 关键点 |
|---|---|---|
| `scada_db.rs` | SQLite 配置库 + 归档 | **SCHEMA_VERSION=14**（逐版本幂等迁移：先 `PRAGMA table_info` 再 ALTER）；CRUD、参数 upsert、config dump/import |
| `scada_runtime.rs` | 运行时引擎 | `RuntimeManager → StationRuntime → LinkRuntime` 三级；**活跃链路仲裁**（评分>优先级>id，稳定期 `PREEMPT_DELAY_SECS=3s` 才抢占）；`dispatch`（按链路 CA 过滤→点表→工程变换→快照/SOE）；数据拉取走 `data_handle`（不抢 `conn` 锁，2026-12 A3）；SOE 归档线程（批量事务，失败重试 3 次）；事件 broadcast |
| `scada_service.rs` | 纯服务层（Tauri 与守护进程共用） | 配置/运行/查询；链路参数校验（协议/地址/端口/Modbus 串口参数）；IOA 越界拒绝；趋势查询注入防护；密码脱敏 |
| `scada_auth.rs` | 认证会话 | Argon2id；会话 7 天滑动；限速 **5 次/60s/(ip,user) + 30 次/60s/IP**（锁内预占，2026-12 审计修并发绕过）；Argon2 走 `spawn_blocking` + 信号量 2..4；未知用户也跑 argon2；默认密码判断按哈希缓存；失败表封顶 4096 |
| `scada_cluster.rs` | 节点高可用 | 主备/分片、多数派/见证者仲裁、所有权哈希、AES-256-GCM 配置同步、心跳 2s；配置追赶用 `import_config_if_newer`（同锁事务版本比较）+ revision 严格单调 + evaluate 互斥 |
| `scada_influx.rs` + `influx_spool.rs` | 时序 sink | 行协议编码 → `StorageBackend` trait（Influx1x / Victoria）→ 冲批线程；**失败即落盘**（`LineSpool`，段 8MB / 总 128MB），恢复后按序补发；cfg+backend 同一把锁（热切换原子） |
| `scada_mqtt.rs` | MQTT 北向 | rumqttc；QoS 可配（默认 1）；队列满/断连/发布失败**落盘**（同 `LineSpool`，段 4MB / 总 64MB），重连先补发 |
| `modbus/` | Modbus 主站 | `master.rs`（点表映射/批量分块/轮询/写；按区容错/失败点 IV）、`rtu.rs`（**进程级共享串口总线** + 自实现 RTU 成帧/CRC/回显/迟到帧排空）、`tcp.rs`（**自实现 MBAP + 2s 响应超时 + 非标 tx/UnitID/分片容忍 + 写回显严格**）、`udp.rs`（校验 MBAP） |
| `opcua/mod.rs` | OPC UA 主站 | 同步 opcua 0.12 放独立线程 + tokio mpsc 桥接；轮询（分块 ≤500 节点/请求，遇 MaxNodesPerRead 小自适应减半）；Bad 状态不伪造值/旧值标 IV；安全策略可配（默认 None；`use_tls` → Basic256Sha256 + SignAndEncrypt，PKI 目录）；写控制按节点当前类型适配 |
| `iec102/mod.rs`、`iec102/master.rs`、`iec102/ft12_master.rs` | IEC102 主站 | 旧 APCI 方言 + **标准 FT1.2**（复位链路、1/2 级数据、FCB 交替、ACD→1 级、DFC 退避、终止/拒绝识别）；2026-12 审计修 TESTFR/S 帧/t1、重试 FCB 保持、数据帧应答消费 |
| `commands.rs` | Tauri 命令（桌面壳/调试工具） | 独立连接管理（非网关运行时）；SbO 帧按链路布局组装；IOA 越界拒绝；路径白名单（H10/P0-10） |
| `bin/scada_gatewayd.rs` | 守护进程 | axum 路由、鉴权中间件、WS（≤128 连接、8MB 消息、64KB 帧、1MB 写缓冲）、静态页守卫、同步 DB 调用包 `spawn_blocking` |
| `reconnect.rs` | 桌面壳连接状态督导 | 掉线按 t0 自动重连，状态转发前端 |

`iec104sim-core`：`slave.rs`（从站，**TLS 走异步**；`require_client_cert` 用 **rustls** 校验客户端证书）、
`master.rs`（主站，序号/流控/K 窗口/遥控串行化）、`layout.rs`（CA/COT/IOA 宽度 + 归一化分母）、
`ft12.rs` + `iec102_std.rs` + `iec102_ft12_slave.rs`（标准 102）、`iec102.rs`/`iec102_slave.rs`（旧方言）、
`decode.rs`/`asdu_encode.rs`、`timing.rs`（t2<t1<t3、w≤⌊2k/3⌋ 归一化）、`ca_debouncer.rs`、`log_collector.rs`。

## 4. 协议引擎要点（iec104sim-core）

- **帧层**：主/从共用 `frame::extract_apdu_frames`（垃圾前缀 O(n) 清排；长度字段 <4 时只跳过 0x68 重同步，不再吞掉下一合法帧）；FT1.2 流式解码器（坏可变帧整帧丢弃、出错后抑制单字符 `E5`）。
- **ASDU**：全标准类型（含 CP24/CP56、打包 SQ=1、遥控/设点/步位/位串、累计量 BCR）；**分组召唤**（`C_IC_NA_1` QOI 21..36 = 组 1..16，数据 COT=QOI；站点 `DataPoint.group`）；未知 QOI → 否定确认。
- **标准/非标兼容**：默认总召/计量召唤携带 IOA=0（标准，`gi_ioa=1`）；省略 IOA 方言需站点参数 `giIoa=0`；不响应 STARTDT 的 RTU 需 `startdtCompat=1`（跳过 CON 等待，仍发 STARTDT ACT）；主站容忍无 ACT_CON/ACT_TERM、先数据后确认、COT 7/10/44、SQ 混用、跳号/重复等；从站未 STARTDT/STOPDT 后 I 帧仅回 S 确认、不执行业务；未知 CA 的 GI/CI/对时/控制统一 COT=46N。
- **归一化值**：分母取自 `AsduLayout.normalized_divisor`（**默认 32768 标准**，可配 32767 兼容部分厂商）。
- **地址布局**：CA 1/2、COT 1/2、IOA 1/2/3 全链路参数化；IOA 超界在三处（core 7 个 send_*、Tauri 命令、服务层）**报错而非截断**。
- **流控**：k/w 窗口 + t1/t2/t3；I 帧序号分配与入队在同一临界区；重复 N(S) 不入库只补 S 帧；同 (CA,IOA,类型) 遥控串行化。
- **TLS**：主站 client（native-tls，支持客户端证书/主机名校验可关）；**2026-12 审计后主站 TCP 连接改 tokio 异步 + timeout、TLS 握手放 `spawn_blocking`（连接阶段可被 stop 取消）；TLS 发送仍为 std Mutex 阻塞写（见 KNOWN §八）**；从站单向 native-tls，**双向 `require_client_cert` 走 rustls**（PEM 证书/私钥 + CA 校验客户端证书，min TLS1.2）；**从站 TLS 握手/初始化移入每连接独立任务，accept 循环不再被慢握手阻塞**。
- **从站**：k/w 流控、t2 兜底确认、STOPDT 取消在途总召、SBO 超时、周期/突发上送去重（`last_sent`）、组召唤；STARTDT 门控（未激活不执行 I 帧）、未知 CA 46N、无 IOA 方言 GI/CI、C_TS_TA_1(107)；stop 快速响应（实测 80 点 501ms）。

## 5. 鉴权与安全（详见 [security.md](security.md)）

- 双通道：**机器令牌**（Bearer；WS 与 `/api/cluster/*` 允许 `?token=`）+ **用户会话**（Cookie 或 Bearer 票据）；
- 密码 Argon2id；会话 7 天滑动（无绝对上限，见 KNOWN_LIMITATIONS）；登录限速两级；默认密码未改前拒绝写操作（`SCADA_GATEWAY_REQUIRE_PWD_CHANGE` 默认开启）；
- CORS 白名单、静态文件白名单（拒绝 dotfile/非前端后缀）、全局 8MB 请求体上限、安全响应头、WS 上限；
- 集群：令牌为空时集群自动禁用；配置同步 AES-256-GCM（每次随机 12 字节 nonce）；解密失败 fail-closed。

## 6. 存储

- **SQLite v15**（`station_params` 含 `norm_divisor` / `iec102_record` / `iec102_link_addr_size` / `iec102_read_type` / `gi_ioa`（默认 1=标准）/ `startdt_compat`）；
  表：groups / stations / links / points / station_params / soe_archive / app_settings / users。
  迁移策略：`user_version` 逐版本推进，`PRAGMA table_info` 探测后 ALTER（幂等）。
- **时序库**：三序列（变位、SOE、周期快照）；行协议；`StorageBackend` 双后端热切换；**失败落盘 + 补发**（`influx_spool`，见上）；趋势查询白名单+转义，单查询 ≤16 测点、每序列 ≤2000 点（>3000s 自动下采样）。
- **MQTT**：主题 `{prefix}/{station_id}/{point_id}`；QoS 0/1/2（默认 1）；落盘补发。

## 7. 并发模型

| 任务 | 载体 | 说明 |
|---|---|---|
| 每链路督导 `link_supervisor` | tokio task | 建连 → 500ms 数据 tick（读 `data_handle`，不抢 `conn` 锁）→ 陈旧判定(≥max(3·t3,15s) 记 Degraded) → 拆链重连(t0) |
| 站仲裁任务 | tokio task | 1s tick：`reevaluate_active` + 首次/周期 GI（等 M_EI 或 3s）/电度/对时 + 周期快照 |
| 协议驱动 | 各协议内部 | 104 收包循环(spawn_blocking 读 + tokio 写)；主站 TCP 异步连接 + TLS 握手 spawn_blocking；Modbus TCP 自实现 MBAP（2s 超时）；OPC UA 自有线程；102 FT1.2 轮询任务 |
| SOE 归档 | 独立 std 线程 + mpsc(2 万) | 批量事务，失败重试 3 次 |
| 时序/ MQTT sink | 独立线程 | 有界通道 2 万 + 落盘 |
| 事件广播 | tokio broadcast(2048) | WS 转发，lagged 上报 |
| 集群 | 独立任务 | 2s 心跳 / 评估（互斥）/ 同步（同锁事务版本比较 + revision 单调） |
| 会话 GC | tokio interval | 10 分钟 |

## 8. 关键上限与常量

| 项 | 值 |
|---|---|
| IOA 上限 | 由布局 `ioa_len` 决定（1/2/3 字节 → 255 / 65535 / 16777215） |
| 批量加点 | ≤ 100,000/次 |
| k / w | ≤ 16,383（`w ≤ ⌊2k/3⌋`） |
| SOE 环形缓冲 | 2,000/站；归档通道 20,000 |
| 链路接收队列 | 4 MB 有界 |
| 时序通道 | 20,000 行；失败落盘 128MB（段 8MB） |
| MQTT 通道 | 20,000 条；落盘 64MB（段 4MB） |
| 日志采集 | 10,000 条（单链路） |
| 未匹配 IOA 记录 | 10,000 |
| 登录限速 | 5/60s/(ip,user) + 30/60s/IP；失败表 4096 |
| 会话 | 7 天滑动 |
| WS | 128 连接 / 8MB 消息 / 64KB 帧 / 1MB 写缓冲 |
| HTTP 请求体 | 8 MB |
| OPC UA 读 | 每请求 ≤500 节点 |
| 趋势 | ≤16 测点，每序列 ≤2000 点 |
| 门槛 | 仲裁切换稳定期 3s；数据陈旧 15s；首发总召等 M_EI 或 3s |

## 9. 测试体系

- Rust：`cargo test --workspace --lib`（core 248 / master-app 132 / sim-app 18）+ 集成（2026-12-17 审计后；新增 4 个 `audit_*` 测试文件与并发/协议回归）
  （core 23 套件：主从互操作、状态机、STARTDT 门控、布局互操作、TLS/mTLS/重连/版本协商、
  分组召唤 `gi_group_interrogation`、遥控同键串行 `control_e2e`、command_deactivation 等；
  master-app 6 套件：`iec102_ft12` 6 例、运行时 e2e 等）。
- 前端：vitest（master-frontend 15 文件 81 测试 + frontend 12 文件 93 测试，共 174 通过；typecheck 通过）。
- 抓包类 TLS 用例需 root（`tls_e2e` 2 例默认 ignore，root 下 `--ignored` 通过）。
- 2026-12-17 全盘复审计新增：fuzz/畸形帧、lib60870 互通、怪异子站矩阵、Modbus 超时、从站门控、并发/竞态与调用图证据；详见 [AUDIT_2026-12-17.md](AUDIT_2026-12-17.md)。

## 10. 二次开发指引

- 加 REST 接口：`scada_service.rs` 加函数（**同步 DB 调用**）→ `scada_gatewayd.rs` `router()` 挂路由
  并用 `spawn_blocking_result` 包裹；
- 加协议：实现 `ProtocolMaster`（`scada_runtime.rs`）→ 在 `link_supervisor` 的 `match cfg.protocol` 加分支
  → `scada_service::validate_link_args` 白名单同步加；
- 改 DB schema：升 `SCHEMA_VERSION` + 幂等迁移块（先 `PRAGMA table_info` 再 ALTER）；
- 改鉴权：只动 `scada_auth.rs` 与中间件（`session_from_request` 是汇聚点）；
- 提交前：`cargo test --workspace`、`cd master-frontend && npx vue-tsc -b && npm test && npm run build`。

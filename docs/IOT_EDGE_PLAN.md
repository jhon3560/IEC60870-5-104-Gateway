# 4G 端侧物联网采集网关（Edge 版）产品规划

> 分支：`feature/iot-edge-gateway`（从 `main` 56d6cf9 分出）· 2026-12-15
> 定位：在现有「SCADA 采集网关」基础上派生一个**端侧转发型**产品：
> 4GB 内存 / ≤256MB 闪存 / **不做本地存储，只把采集到的数据转发出去**（可带 4G 蜂窝链路）。

## 1. 目标形态与约束

| 维度 | 目标 |
|---|---|
| 硬件 | ARM64（aarch64，如 RK3568/全志/树莓派 CM）；4GB RAM；≤256MB 闪存（eMMC/NAND 或只读 squashfs + 小可写分区） |
| 网络 | 以太网为主，**可选 4G Cat.1/Cat.4 模块**（模组多为 USB/PCIe，走 AT / QMI / MBIM → wwan0） |
| 存储策略 | **不存历史数据**：没有 SOE 归档库、没有趋势查询；只在断网时做**有界的**临时缓存（内存环或小容量 flash 缓存） |
| 采集 | IEC 104（主站）、IEC 102 FT1.2（电表）、Modbus TCP/RTU（RTU 共享串口总线）、OPC UA（轮询） |
| 转发 | MQTT（TLS，QoS 1，JSON/模板/变化上报）、HTTP(S) POST、可选 WebSocket；**多北向**（主/备） |
| 运维 | 本地 Web 轻量控制台 + 云端/中心侧远程管理（配置下发、OTA、远程诊断） |
| 启动/恢复 | 断电重启 ≤90s 恢复采集；升级失败自动回滚；看门狗（系统+进程级） |

> 说明：「4g」按 **4GB 内存**理解；同时把 **4G 蜂窝链路管理**作为可选能力单列（§5.3），
> 如果设备不带蜂窝模组则整块能力不启用即可。

## 2. 现状体检（本仓库，实测）

| 项 | 现值 | 对 256MB 闪存的影响 |
|---|---|---|
| 发布二进制 `scada_gatewayd`（x86_64, 含 tauri 依赖） | **21.3 MB** | 可接受；aarch64/musl 会更小；关掉 tauri 依赖还能再剪 |
| `ldd` | 仅 `libssl/libcrypto/libgcc/libm/libc`（无 webkit/gtk） | 运行不需要 GUI 栈 ✅ |
| 空载常驻内存 RSS | **≈38 MB** | 4GB 内存宽裕 ✅ |
| 首次启动 SQLite | 4 KB（+WAL 200 KB） | 配置库很小 ✅；但 `soe_archive` 会随运行增长 ❌ |
| 前端 `dist` | 1.7 MB | 可保留（本地 Web）✅ |
| **日志默认** | `log4rs` 20MB×6 = **最多 120MB** | ❌ 必须改小/改 tmpfs |
| **落盘缓冲默认** | influx spool **128MB** + mqtt spool **64MB** | ❌ 超过闪存；必须改成小容量或内存环 |
| 背景线程 | SOE 归档线程、influx sink 线程、mqtt sink 线程、tokio workers | 不是问题（内存小）；但 SOE 归档要关 |
| 依赖里仍编入 tauri（133 个符号） | 编译慢/体积多 | 建议 feature-gate 成 `desktop`，edge 构建不编 |
| 交叉编译/打包 | 未做 aarch64/musl 产物 | 需补 |

## 3. 市面对标（4G 网关 / 开源软网关）

### 3.1 硬件类（映翰通 InHand、有人 USR、宏电 Hongdian、计讯 TG452、四信）
| 能力 | 典型做法 |
|---|---|
| 采集协议 | Modbus RTU/TCP、DL/T645、IEC104，部分支持 OPC UA/BACnet/S7；**Modbus/DL645 → JSON 上报**是标配 |
| 点位规模 | 300~1000 点位（IG502-Lite 500、M100 300~1000、G780 500 寄存器/秒级） |
| 北向 | MQTT（TLS）、TCP 透传、有人云/InHand DM/宏电 Wedora 等设备云；**多链路**（2 TCP + 2 MQTT + 云） |
| 4G | Cat.1/Cat.4 双卡或 eSIM；APN/VPDN、CHAP/PAP、ICCID/IMEI/IMSI、信号 RSSI/RSRP；流量统计与告警；断线重拨 |
| 缓存 | TF/SD 卡断网缓存（最多 1 万条，FIFO 丢最旧 + 溢出告警，恢复后按时间戳补发） |
| 运维 | 硬件+软件看门狗、NTP+RTC、远程配置/批量升级/远程登录、配置导入导出、日志导出 |
| 界面 | 本地 Web（采集/上报/网络/时间/日志/升级）+ 云平台（设备列表/信号/批量升级/任务进度/GIS） |

### 3.2 开源软网关（EMQX Neuron、ThingsBoard Gateway、Telegraf、EdgeX）
| 产品 | 值得抄的点 |
|---|---|
| **EMQX Neuron** | 纯 C，**内存十几 MB**；**Web UI 模型：南向设备（驱动实例）→ 组（独立轮询周期）→ 点位（读/写/订阅、缩放、精度、地址校验）→ 数据监控（实时值）**；**北向应用订阅任意"组"**；**Excel 批量导入导出点位**；点位 100ms 起，热加载；NV 粒度按组；带标签/搜索；**订阅模式（仅变化发送）**；北向支持 MQTT/Sparkplug B/OPC UA Server |
| **ThingsBoard Gateway** | 16 种连接器；**云端远程配置、远程日志、远程 shell**；本地持久化断网补传；Python 扩展 |
| **Telegraf** | 配置即代码（TOML）；Modbus 输入最完整（四区、字节序、`pause_between_requests`）；输出 300+；无内置质量模型 |
| **EdgeX** | 微服务最重，适合做平台；不适合"采几个点转发" |

**共识**：端侧产品拼的不是协议数量，而是 **① 断网缓存补传 ② 远程运维（配置/升级/诊断）③ 4G 链路可靠性 ④ 资源占用**；界面要**"设备 → 组 → 点位"三层**，带实时值监控与批量导入导出。

## 4. 裁剪清单（edge 构建默认值）

| 项 | 现状 | Edge 版 |
|---|---|---|
| SOE 归档（SQLite `soe_archive` + 归档线程） | 默认开启、无限增长 | **关闭**（feature `archive` 默认关）；不再建表写库，避免闪存写入 |
| 趋势查询（Influx/VM 查询） | 默认有 `/api/trend` | **关闭**（无本地存储，无历史） |
| 集群 / 高可用（`scada_cluster`） | 可选 | **关闭**（端侧设备不做集群） |
| 落盘缓冲（influx/mqtt spool） | 默认 128MB / 64MB | **默认改内存环（零闪存）**；可选小容量 flash 缓存（默认 16MB，上限 32MB，可配） |
| 日志 | 文件滚动 20MB×6 | 默认 stdout（journald/tmpfs），或不滚动 2MB×2；文件可关 |
| SQLite | 配置 + 归档 + WAL | 仅配置（几十 KB）；`PRAGMA journal_mode=WAL` 保留（掉电安全）；**可选**配置改 JSON + 原子替换，彻底不写 flash |
| Tauri / 桌面壳 / 前端 | lib 里带 tauri | feature `desktop` 默认关；edge 构建不编译 tauri 及其插件（省编译时间与若干 MB） |
| `opcua` 特性 | `["client","server"]` | 只留 `client` |
| tokio features | `full` | 按需裁剪（`rt-multi-thread, net, time, sync, io-util, macros, process?`） |
| 协议 | 104/102_ft12/Modbus/OPC UA | **全部保留**，但做成 feature（按固件变体裁剪，最小 104+MQTT ~ 10MB 级） |
| Web 控制台 | 8 页签（完整 SCADA） | 保留静态托管但主打**边缘 6 页**（见 §6），可在固件里选装 |
| 默认监听 | `0.0.0.0:9090` + 静态前端 | 端侧默认只监听 `127.0.0.1`（本地 Web 走反代/或需显式打开），或随网络设置 |
| 默认账号密码 | `admin / hxzn@8888` + 严格模式 | 首启生成随机密码打印在日志/串口，严格模式默认开 |

## 5. 需要新增的能力

### 5.1 P0 —— 能装、能跑、能上云

**A. edge 构建与发布**
- `cargo build --release -p iec104master-app --bin scada_gatewayd --no-default-features --features edge`
  （crate feature：`edge` = 关 archive/cluster/trend/tauri，精简 tokio/opcua）
- `aarch64-unknown-linux-musl` 交叉编译（或 aarch64-gnu + 目标极简依赖）；产物体积目标 ≤12MB；
- 打包：`scada-gateway-<ver>-edge-arm64.tar.gz`（二进制 + 精简 web + systemd unit + 默认配置）；
- 部署形态建议：**只读 rootfs + 两个小可写卷**（`/data/conf`、`/data/cache`），缓存/配置/日志分卷。

**B. 北向 MQTT 完善（端侧主力通道）**
- **TLS**：目前 MQTT 只有明文（KNOWN_LIMITATIONS）→ 加 `ca_file/cert_file/key_file/insecure`（rustls/native-tls）；
- **上报格式**：现为固定 `{prefix}/{station}/{point_id}` JSON，需支持
  - **主题模板**（如 `{prefix}/{station}/{gateway_id}/{point_id}`）；
  - **批量打包**（一次发布多个点，省流量：`[{id, v, ts, q}, ...]`）；
  - **变化上报（deadband）+ 心跳全量**：只发变位点，按周期发一次全量；
  - 自定义 JSON 模板（字段映射/单位/时间格式）；
- **多北向**：主/备 broker（或 MQTT + HTTP 备份），主断自动切备；
- **流量控制**：合并窗口（100~500ms 聚合）、消息上限、失败重试/丢弃计数。

**C. 断网缓存 / 补传（核心卖点，需按端侧约束重做）**
- 两种模式：
  1. **内存环**（默认，零闪存）：固定条数（如 5 万条）FIFO，掉电即失；
  2. **小容量 flash 缓存**（可选）：默认 16MB（上限 32MB），FIFO 丢最旧 + 溢出计数 + 告警；
- 语义：**同时按容量和 TTL 淘汰**；**按批删除**（补传成功才删游标）；**补传限速**（默认 1.5× 实时速率，可配）；按原始时间戳顺序补发；统计（缓存条数/丢弃/补传进度）；
- 复用现有 `LineSpool` 的段+游标实现，加容量/TTL/限速参数与"内存环"变体。

**D. 设备身份与状态上报**
- 设备元信息：`gateway_id`（默认取 MAC 或序列号）、固件版本、运行时长、配置版本、点位总数；
- **4G 状态**（可选，见 5.3）：运营商/注册状态/信号强度(RSSI/RSRP/RSRQ/SINR)/ICCID/IMEI/IMSI/APN/当前网络类型；
- 心跳消息：周期（默认 60s）带链路状态、最新数据时间、重连次数、缓存条数、丢包计数；
- 注册首包（device boot）与 LWT（MQTT 遗嘱）用于云端判在线。

**E. 远程配置下发 / 远程控制**
- 配置以"版本 + 摘要"管理：**启动时上报 config_version**；云端下发（MQTT 下行 topic 或 HTTP 拉取），
  设备校验（大小/字段/可选签名）→ **落地原子替换** → 回执（applied / failed + reason）→ 失败回滚上一版；
- 远程指令：`reboot`、`reconnect`（链路/南向）、`sync_time`、`upload_logs`、`ping/tcp-test`（诊断）、`ota`（见 P1）；
- 生效方式：现有 `reconcile` 热更新已经支持，配置下发后直接 reconcile；
- 安全：指令需令牌/签名（复用 `SCADA_GATEWAY_TOKEN` 或新增设备级 key），指令留本地日志。

**F. 看门狗与自恢复**
- `sd_notify(WATCHDOG=1)`（systemd `WatchdogSec=`）—— 进程假死重启；
- 应用级：**连续 N 个采集周期无任何数据**（可选：链路全挂）→ 触发重启（先尝试重连/重载，再退出让 systemd 拉起）；
- 可选 `/dev/watchdog` 喂狗（系统级）；
- 断电安全：配置写入用 tmp+rename；SQLite WAL；缓存文件 fsync 策略可配（性能 vs 掉电丢最后几秒）。

**G. 时间同步**
- 系统 NTP（chrony/systemd-timesyncd）为主；设备上报"上次校时时间/时钟是否已同步"；
- 无 RTC 时：开机未校时前，数据时间戳标记 `ts_valid=false` 或使用单调计数（云端可识别）；
- 可选主站对时（104 时钟同步）保留。

### 5.2 P1 —— 运维效率

- **OTA 升级**：双槽（A/B 分区或 `scada_gatewayd.new` + 切换脚本）+ **ed25519 验签** + 健康检查（起得来 + 能连上南向 ≥1 台 + 能发一条数据）失败自动回滚 + 升级窗口/灰度（云端批次）；
- **本地 Web 轻量控制台**（见 §6）：系统状态页（4G/网络/时间/存储/进程/日志）、南向/北向配置、实时数据监控、日志查看/下载、重启/升级；
- **点位批量导入导出**：CSV 已有；加 **Excel(xlsx)** 与 JSON 导入（对标 Neuron），导入前后校验与冲突提示；
- **实时诊断**：界面内 ping / DNS 解析 / TCP 连通性测试 / 4G 重拨按钮 / 抓包（可选 tcpdump 封装）；
- **云写下行（反向控制）**：MQTT/HTTP 下发写点（104/Modbus 写），带**白名单 + 范围校验 + 审计日志**（对标 Neuron Write Tag；默认关闭，需显式开启）；
- **日志**：级别/大小/去向前端可配；远程拉取日志片段。

### 5.3 可选：4G 蜂窝链路管理（设备带模组时）
- 模组管理：AT/QMI 读取状态（注册/运营商/信号/ICCID/IMEI/IMSI/APN/网络类型）；拨号由 ModemManager/自写脚本负责，网关**只读状态 + 上报 + 触发重拨**；
- 断线检测：接口无 IP / 连续 ping 失败 / 北向不可达 → 触发重拨（可配次数/退避）；
- 流量统计：`/sys/class/net/<wwan>/statistics` 或模组 AT 查询；阈值告警与日用量上报；
- 时间：模组 NTP 或 RTC；
- 多网络：4G / 以太 / WiFi 状态聚合上报（切换交给 OS 或 NetworkManager）。

### 5.4 P2 —— 差异化
- **边缘规则/计算**：表达式点位（如功率=电压×电流）、死区、滑动平均、阈值告警（对标 NeuronEX/eKuiper，可先做简单表达式，不引入规则引擎）；
- **Sparkplug B**（工业互联标准）上报；
- **OPC UA Server 北向**（把采集点暴露成 UA 节点，对标 Neuron）；
- 多网络/多 SIM 自动切换策略。

## 6. 界面规划（对标 Neuron / InHand / USR）

参考 Neuron 的「**南向设备 → 组 → 点位 → 数据监控 → 北向应用**」三层模型，改造现有控制台为边缘版 6 页：

| 页 | 内容 |
|---|---|
| **总览** | 设备信息（gateway_id/固件/配置版本/运行时长）；链路卡（南向 N 条在线/失败、北向 MQTT/HTTP 连接状态）；4G 卡（信号/运营商/网络类型/流量）；最近上报时间；告警条（缓存溢出/链路掉线/时间未同步） |
| **南向采集** | 设备列表（协议/地址/状态/点位数/最近数据时间）；进入 → **组**（轮询周期/启用）→ **点位**（地址/类型/缩放/客户端限值/读写）；支持 **CSV / Excel 批量导入导出**、点位搜索、位置试读（单个点读一次看值） |
| **北向转发** | MQTT 配置（地址/端口/TLS 证书/QoS/主题模板/批量/变化上报/心跳周期）、HTTP 备选；**订阅哪些组**；连接状态与统计（成功/失败/缓存/补传/丢弃）；测试连接 |
| **数据监控** | 按设备→组 展示实时值（值/质量/时间/原始值），支持手动触发一次采集；**不显示历史曲线**（无本地存储） |
| **系统** | 网络（以太/4G 状态、信号、ICCID/IMEI、APN、流量、重拨按钮、ping/DNS/tcp 测试）；时间（NTP 状态/上次校时/手动校时）；存储（配置库大小、缓存占用/上限、日志占用）；日志查看/下载；**固件升级**（上传包/校验/进度/回滚）；重启；配置导入导出/备份 |
| **远程管理** | 设备注册/心跳状态；配置版本与云端下发记录（成功/失败/回滚原因）；远程指令日志；OTA 任务状态 |

**关键交互（端侧特有）**：
- 配置保存立即热生效（已有 `reconcile`），带"未生效/已生效"状态与失败原因；
- 所有长操作（升级、重拨、测试连通）显示进度与超时；
- 状态页显示"存储剩余"和"缓存占用/上限"（256MB 盒子最关心的两件事）。

## 7. 里程碑

| 阶段 | 目标 | 验收 |
|---|---|---|
| **M0 裁剪与构建** (1-2 周) | edge feature（关归档/集群/趋势/tauri）；spool 默认改小/内存环；日志默认不再 120MB；aarch64 交叉编译 + 打包；systemd unit | 打包产物 ≤12MB；空载 RSS ≤60MB；首次启动写入 flash ≤5MB；只读 rootfs 下可跑 |
| **M1 北向完整** (2-3 周) | MQTT TLS；主题模板/批量/变化上报/心跳；多北向；4G/设备状态上报；心跳/LWT | 对接自建 broker 验证 TLS + 变化上报 + 断网 30min 缓存补传 |
| **M2 远程管理** (2-3 周) | 配置下发（版本+回执+回滚）；远程指令（reboot/reconnect/upload_logs/ping/tcp）；OTA（验签+回滚） | 云端改配置 1 分钟内生效；下发坏配置自动回滚；OTA 失败自动回退 |
| **M3 本地 Web 边缘版** (2-3 周) | 6 页控制台（§6）；CSV/Excel 导入导出；实时监控；系统页 | 现场 3 分钟完成"接 Modbus 表 → MQTT 上云" |
| **M4 4G 与自恢复** (1-2 周) | 4G 状态/信号/流量/重拨；看门狗（systemd + 应用级）；NTP 状态 | 拔网线 5 分钟自动重连；`systemctl kill -9` 后自动拉起；断电恢复 ≤90s |
| **M5 可选** | 边缘表达式/死区；Sparkplug B；OPC UA Server 北向；云写下行 + 审计 | 按客户需求 |

**验收指标（对标工业惯例）**：
- 断电重启 ≤90s 恢复采集；
- 断网 24h：有 flash 缓存时（16MB 按 2 点/秒 × 20B ≈ 4 小时需调参/或加大到 32MB）——**需按现场点数/频率核算**；纯转发不带缓存时明确告知"断网即丢"；
- 升级失败自动回滚；配置下发失败回滚；
- flash 写入量可度量（日志/配置/缓存的写入速率），避免擦写寿命问题。

## 8. 风险与取舍

| 取舍 | 说明 |
|---|---|
| 不做本地历史存储 | 端侧只有转发；趋势/历史查询交给云端或中心 SCADA。想查历史请到中心侧 |
| 缓存上限小 | 256MB 闪存装不下长时间断网缓存；**容量 × 频率 × 点数** 要按现场核算，界面显示"可缓存时长"估算 |
| 云端协议由我们定义 | 远程配置/OTA/指令需要一个中心侧（最小可实现：MQTT 下行 topic + HTTP 拉配置/上传日志）；若客户已有平台（ThingsBoard/阿里云/华为），需要适配其设备模型与协议（可先做 JSON 模板 + 通用 MQTT） |
| 4G 模组差异 | 模组厂商 AT/QMI 指令不同；先支持 1-2 款主流（如移远 EC20/EC200A、广和通）或抽象为"读 sysfs + ModemManager CLI"，不行就用可配置脚本采集状态 |
| 只读 rootfs | 需要把 SQLite/日志/缓存移到 `/data`；打包脚本要生成对应挂载点 |
| 安全 | 设备证书/密钥首次下发与轮换需要中心侧配合；MQTT TLS 必须开（4G 公网环境） |

## 9. 与现有能力的关系（复用度）

| 现有模块 | 端侧用途 | 改动 |
|---|---|---|
| `iec104sim-core`（104 主从、102 FT1.2、FT1.2 帧） | 全留 | 无 |
| `modbus/`（TCP/UDP/RTU 共享总线） | 全留 | 无 |
| `opcua/`（轮询/写/安全策略） | 全留 | 关 server feature |
| `scada_runtime`（链路仲裁/分发/热更新） | 复用（单链路为主） | 默认关闭 cluster 门控；数据分发后 SOE 由"转发"替代（按需） |
| `scada_db`（SQLite 配置） | 复用 | 关 soe_archive；可选只保留配置表；加"配置版本/回执" |
| `scada_influx` / `influx_spool` | **改成通用转发缓存**（不再对接时序库也可复用 spool） | 加容量/TTL/限速/内存环模式 |
| `scada_mqtt` | 主力北向 | 加 TLS/模板/批量/变化上报/心跳/LWT；spool 改小/内存环 |
| `scada_gatewayd`（axum REST/WS + 静态前端） | 本地 Web 控制台 | 加边缘系统页/OTA/远程管理 API；默认只监听本地或需显式开放 |
| `scada_auth` | 复用 | 首启随机密码；可加设备级 token |
| `scada_cluster` | 不用 | feature 关闭 |
| `commands.rs` / `iec104sim-app`（Tauri） | 桌面调试工具，不在盒子里 | feature 关闭 |
| `docs/` 体系 | 复用 | 增补 edge 部署/运维文档 |

## 10. 下一步（本分支的落地顺序）

1. 先做 **M0**：`edge` feature + 默认值调整（spool/日志/归档）+ aarch64 构建脚本 + 打包（可先在本机 x86 验证"只读根 + 小磁盘"跑通）。
2. 再做 **M1**：MQTT 完善（TLS/模板/批量/变化上报/心跳）+ 设备状态上报。
3. 再做 **M2/M3/M4**：远程配置与 OTA、本地 Web 边缘版、4G 状态与看门狗。

> 附：mermaid / 界面具体线框图可在 M3 时补；本文件的"对标来源"均为 2026-12-15 检索所得公开资料
> （映翰通 IG101/IG502/InMonitor/Device Manager、有人 M100/N720/G780、宏电 X1/H6112、计讯 TG452、
> EMQX Neuron 文档与 neuron-dashboard、ThingsBoard Gateway、Telegraf、EdgeX Foundry 等）。

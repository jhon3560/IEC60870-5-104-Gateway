# pv-gateway — 光伏“四可”采集控制终端软件 v1.0

自研 4G 网关/DTU 的**可运行软件基线**：Modbus 采集逆变器 → 本地四可数据模型/控制/审计 → IEC 60870-5-104 调度从站 + MQTT/JSON 用户云通道 + 本地 Web 控制台。面向分布式光伏“可观、可测、可调、可控”，用于替代第三方采集硬件，并可作为旧云平台的边缘数据源。

> 状态说明：本软件是 **v1.0 可运行产品基线（核心/DTU 形态）**，不是已通过四可/入网/安全认证的成品终端。目标网省调度点表、逆变器寄存器、国密安全芯片、I 型交流采样/并网开关、双 APN、认证检测等仍需按项目输入完成（见文末“边界”）。

## 1. 快速开始

~~~bash
# 在 SCADA 仓库根目录；使用内置模拟器 + 104 从站 + 本地 Web + JSON 云端文件
cargo run --release -p pv-gateway -- run --config crates/pv-gateway/configs/pv-demo.json
# 或：scripts/pv-demo.sh

# 浏览器打开（demo 令牌 pv-demo-token；启动日志也会打印）
#   http://127.0.0.1:8080/
# IEC104 调度从站：127.0.0.1:2404，CA=1（SBO 强制）
# 云端 JSON 文件：运行目录 data/cloud-telemetry.jsonl
# 本地历史/审计：运行目录 data/pv-gateway.db
~~~

生产配置示例：[configs/pv-production.example.json](configs/pv-production.example.json)。配置校验：

~~~bash
cargo run -q -p pv-gateway -- check --config crates/pv-gateway/configs/pv-demo.json
~~~

## 2. 已实现功能（v1.0）

| 能力 | 实现 |
|---|---|
| 南向采集 | Modbus **TCP / RTU** 主站（FC03/04 读、FC06/16 写）；按逆变器配置寄存器映射；轮询 1s 级；连续失败判定离线；超时/重试/连接复用；RTU 共享总线串行化（运行时全局 Modbus 事务锁） |
| 内置模拟器 | 真实 Modbus TCP 从站 + 简化光伏物理（辐照/限值/无功/PF/电量/日清分/故障注入）；支持多 UnitID；仅演示/联调 |
| 四可数据 | 站点/逆变器状态、总有功/无功/PF、年月周日/总电量、单机电气量、限值/设定/目标返回；总体聚合；状态变更事件；遥测/遥信实时上报 |
| 调度从站 | IEC 60870-5-104 从站（复用 iec104sim-core 生产级引擎）：43 个遥测/遥信 + 9 个控制点；总召/分组/对时/测试/遥控/遥调/时钟同步；**SBO 强制**、控制守卫防误、目标返回与反馈遥信突发上送 |
| 控制 | 逆变器启停、总有功目标/限值、总无功目标、PF 设定；目标按容量比例分配；爬坡（可配 %/s）；写后回读校验；调度/本地/云端优先级与调度锁定；就地/远方模式；防误（在线/无故障/越界/并发/维护）；命令状态机（pending/executing/succeeded/failed/rejected）；审计与事件 |
| 用户云通道 | JSON 文件模式（演示/断网验证）或 MQTT（可 TLS/mTLS、用户名密码）；周期遥测（schema: pv.telemetry.v1）、事件发布；可选 MQTT 下行控制 + reply；与 104 调度通道独立配置（“一发双收”应用层双通道；APN 隔离由 OS 网络策略实现） |
| 本地 Web | 令牌鉴权（默认仅回环）；总览 KPI、逆变器表、趋势图、站点/单机控制、远方/就地切换、模拟故障、事件/命令/审计；REST API（overview/history/events/commands/control/mode/sim-fault） |
| 存储 | SQLite（WAL）：聚合 + 单机历史、事件、命令、审计；保留期可配（默认 365 天）；每个历史间隔落库 + 定期清理 |
| 安全基线 | Web 令牌；104 SBO/防误/审计；控制来源优先级；配置校验（写地址不得覆盖读取区等）；MQTT TLS/mTLS 支持；无默认密码；不暴露配置密钥；本地默认回环；模拟器生产应关闭 |
| 工程 | 新 crate pv-gateway（依赖 iec104sim-core）；CLI run/check/version；配置 JSON；8 个单元测试 + 1 个端到端测试（Modbus 模拟器→采集→本地控制→104 GI/SBO 遥控/遥调→防误→历史/审计/云端 JSON）；release 打包脚本 |

## 3. 模块与数据流

~~~text
逆变器（Modbus RTU/TCP 或内置模拟器）
   │  poll_once：读取寄存器块 → 缩放/状态/电量
   ▼
Runtime（状态/聚合/控制/历史/事件/审计）
   ├─ IEC104 从站（dispatch.rs）：点表映射、控制守卫、执行回调、遥测突发
   ├─ 用户云（cloud.rs）：JSON 文件或 MQTT（telemetry/event/down/control/reply）
   ├─ 本地 Web/API（web.rs + web/index.html）：令牌鉴权
   └─ SQLite（storage.rs）：history/events/commands/audit
~~~

源码：
- [src/config.rs](src/config.rs) 配置模型/校验；[src/modbus.rs](src/modbus.rs) Modbus TCP/RTU；[src/sim.rs](src/sim.rs) 模拟器
- [src/state.rs](src/state.rs) 状态/聚合/记录；[src/control.rs](src/control.rs) 命令模型/分配/爬坡
- [src/runtime.rs](src/runtime.rs) 轮询/控制执行/预检/云 JSON；[src/dispatch.rs](src/dispatch.rs) 104 点表/守卫/同步
- [src/cloud.rs](src/cloud.rs) MQTT/文件；[src/web.rs](src/web.rs) API；[web/index.html](web/index.html) 控制台
- [src/storage.rs](src/storage.rs) 存储；[src/main.rs](src/main.rs) CLI

## 4. 协议与点表（v1.0 默认映射）

### 4.1 IEC104（CA=1，默认布局 CA2/COT2/IOA3）

| IOA | 类型 | 类别 | 名称 |
|---|---|---|---|
| 1001–1020 | M_ME_NC_1 | 遥测 | 总有功/总无功/总发电量/年/月/周/日电量/总 PF/并网点 P/U/I/频率/有功限值/无功设定/PF 设定/有功目标返回/无功目标返回/逆变器总数/开机数/信号强度 |
| 1101–1107（inverter1） | M_ME_NC_1 | 遥测 | 单机有功/无功/电压/电流/PF/总电量/日电量；第 n 台基址 1101+(n-1)×20 |
| 2001（inv1）、2040+n（其他） | M_SP_NA_1 | 遥信 | 逆变器运行状态（1=运行） |
| 2005（inv1）、2140+n（其他） | M_SP_NA_1 | 遥信 | 逆变器故障 |
| 2002/2003/2004/2006/2007 | M_SP_NA_1 | 遥信 | 并网开关位置（v1 未接硬件恒 0）/远方就地/AGC-AVC 闭锁/终端通信/最近命令失败 |
| 3001–3004 | C_SE_NC_1 | 遥调 | 总有功目标(kW)/总无功目标(kvar)/功率因数/有功限值(kW) |
| 4001、4002（inv1；第 n 台 4001+(n-1)×10、4001+(n-1)×10+1） | C_SC_NA_1 | 遥控 | 逆变器开机/关机 |
| 4003 | C_DC_NA_1 | 遥控 | 并网开关分合闸（v1 明确拒绝：未接硬件） |

- **SBO**：所有控制点要求选择-执行；sbo_timeout_ms 默认 5s；执行前业务守卫再次校验防误。
- 控制守卫在 ACK 前校验：就地模式拒绝调度、维护/并发/离线/故障/越界/不支持的开关控制；通过后引擎回 ACT_CON/ACT_TERM；执行结果通过目标返回、反馈遥信、事件/审计和命令记录体现（v1 的 ACK 是命令受理确认，下游写失败通过返回/告警反映，不改变已发出的 ACT_CON；量产可升级为下游完成后才 ACK）。
- 点表模板见 [deploy-templates/pv/](../../deploy-templates/pv/README.md)；接入真实调度前按目标网省点表替换 IOA/类型/映射。

### 4.2 Modbus 默认映射（按逆变器 register_map 可覆盖）

约定：有功/无功/限值/设定 ×0.1；电压 ×0.1V；电流 ×0.01A；PF ×0.001；电量 ×0.1kWh；读取块连续 0x1000–0x1014（21 寄存器，FC03/04 可配）。

| 读取 | 地址（默认） | 说明 |
|---|---|---|
| status | 0x1000 | 0 停机 / 1 运行 / 2 故障 |
| active_power | 0x1001(2 reg, i32) | 有功 kW |
| reactive_power | 0x1003(2, i32) | 无功 kvar |
| voltage | 0x1005 | 电压 V |
| current | 0x1006 | 电流 A |
| power_factor | 0x1007(i16) | PF |
| energy_total/year/month/week/day | 0x1008/0x100A/0x100C/0x100E/0x1010（各 2 reg, u32） | kWh |
| active_limit / reactive_setpoint / pf_setpoint | 0x1012 / 0x1013 / 0x1014 | 回读值 |
| 写入 | start_stop=0x2000（FC06；1 启动/0 停机）、active_limit=0x2002（FC16）、reactive_setpoint=0x2004（FC16）、pf_setpoint=0x2006（FC06） | 写后回读 |

真实逆变器地址/缩放/功能码不同：修改 inverters[].register_map；若需多寄存器缩放/不同功能码，扩展 runtime::parse_readings/execute_action_inner 并补映射审核。**严禁把示例地址直接用于现场。**

### 4.3 用户云 JSON

文件/MQTT {prefix}/telemetry 载荷：
~~~json
{"schema":"pv.telemetry.v1","ts":1797510000000,"station":{"id":"...","totalActiveKw":90.0,"powerFactor":0.98,"energyDayKwh":...},"inverters":[{"id":"inv-01","status":"running"}],"links":{}}
~~~
MQTT 下行：{prefix}/down/control {"cmdId":"c1","action":"start|stop|set_active_target|set_active_limit|set_reactive|set_pf","target":"station|inv-01","value":90}；回复 {prefix}/reply {cmdId,ok,message,ts}。云端控制优先级低于调度，调度锁定期间被拒绝；MQTT ACL/TLS/mTLS 由部署层保障；v1 未做应用层指令签名（量产需补）。

## 5. 配置与部署

- 完整字段见 [configs/pv-production.example.json](configs/pv-production.example.json) 与 [src/config.rs](src/config.rs)。关键项：polling（100–1000ms、历史间隔、离线阈值）、dispatch（bind/port/SBO）、control（优先级/爬坡/命令超时/调度锁定秒数/初始模式）、cloud（file/mqtt/off、TLS CA/客户端证书）、web（默认 127.0.0.1、令牌）、simulation（生产置 false）。
- **生产部署**：建议 systemd 托管、专用非 root 用户、数据目录权限 0750、Web 仅回环或反代 TLS、104 绑定调度专网/APN 网卡 IP + 防火墙白名单；/etc/pv-gateway/config.json 权限 0640；日志入 journald；密钥/证书权限 0600。示例 unit 见 [deploy/pv-gateway.service](deploy/pv-gateway.service)。
- 4G/双 APN：本软件提供调度 104 与用户云 MQTT 两条独立通道；单 SIM 双 APN/专网路由、SIM/APN/模组拨号由系统（NetworkManager/ModemManager/BSP）负责，需按目标运营商配置策略路由/防火墙；v1 不管理模组 AT。
- 交叉编译：cargo build --release -p pv-gateway --target armv7-unknown-linux-gnueabihf（需 ARM 链接器/工具链；SCADA 协议引擎当前经 native-tls 依赖 OpenSSL，ARM 交叉还需 ARM OpenSSL 或改为 rustls，参见 IoT 仓 OS 构建文档）。本机已验证 x86_64 release；ARM 二进制需在目标工具链环境构建。发布脚本默认构建本机 x86_64。

## 6. 测试与验证

~~~bash
cargo test -p pv-gateway          # 8 unit + 1 e2e
cargo clippy -p pv-gateway -p iec104sim-core --all-targets
~~~

crate 测试：8 unit + 1 e2e 全通过；SCADA workspace 回归 573 passed / 0 failed / 7 ignored（58 测试目标）。本地 Mosquitto 联调已验证 MQTT 遥测发布与下行控制/回复（start 执行成功，reply 返回 ok:true；MQTT TLS/mTLS 需在目标环境用 CA/证书验证）。

e2e 覆盖：内置 Modbus 模拟器→轮询采集→本地启动/有功目标分配(50/40)→IEC104 主站连接+GI 校验→SBO 遥控停机→SBO 遥调 60kW→调度锁定拒绝本地→故障注入防误→历史/事件/审计/云端 JSON 文件。真实调度主站/真实逆变器/RS485/4G/EMC/7 天仍需现场与台架验证。

## 7. 边界与未完成项（诚实清单）

- **未做/待项目输入**：目标网省正式调度点表/ASDU 映射、IEC101、DL/T645 电表、I 型交流采样/DI/DO/继电器/并网开关返送、国密 SM2/SM3/SM4/安全芯片/安全启动/安全接入/纵向加密、单 SIM 双 APN 系统路由、104 TLS、应用层指令签名/防重放、时钟同步/守时、SOE/电能质量、1 年历史容量/性能压测、远程配置/OTA、多站/多主站/HA。
- **控制**：ACK 为受理确认；下游写失败通过返回/反馈/告警体现；未实现失联自动停机/保持策略（仅标记离线、拒绝控制）；未实现云/调度命令冲突的完整策略矩阵；未实现双人审批。量产前应补并做安全评审。
- **协议**：IEC104 从站复用已验证引擎，但本软件的“调度点表/防误/控制映射”尚未经目标网省调度主站验收；Modbus RTU 真实串口尚未实测；云 MQTT 下行/多主站/并发需压测。
- **安全**：Web 令牌为共享令牌（非多用户 RBAC）；生产需反代/TLS/多用户鉴权；MQTT 下行未签名；本地/云端/调度控制权限模型需按客户合同和等保要求细化。
- **合规**：未做 EMC/环境/72h/入网检测/型式试验/等保/渗透；**不得对外宣称已通过光伏四可或并网认证**。见 [docs/PV_FOUR_OBSERVABLE_REQUIREMENTS.md](../../docs/PV_FOUR_OBSERVABLE_REQUIREMENTS.md) 与 [architecture](../../docs/PV_FOUR_OBSERVABLE_ARCHITECTURE.md)。

## 8. 下一步（到可交付终端）

1. 冻结目标网省点表 + 1–2 家逆变器/电表协议，替换本软件默认映射并做互操作测试；2. 补 DL/T645、I 型采样/继电器、104 TLS、国密 SE/安全接入（硬件相关）；3. 104 ACK 改为下游执行完成后返回 + 失联/故障 fail-safe；4. 真实 4G/双 APN/RAUC 写槽/7 天/EMC/入网检测；5. 外部审计/渗透与风险签字。

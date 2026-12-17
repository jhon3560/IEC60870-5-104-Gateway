<div align="center">

# 🏭 IEC60870-5-104-Simulator — SCADA 数据采集网关

**Rust-based SCADA Data Acquisition Gateway & Protocol Simulator**

面向发电 / 能源企业的数据采集与监控平台：主站采集网关（IEC 60870-5-104 / IEC 60870-5-102(FT1.2) / Modbus / OPC UA）
+ 从站协议模拟器 + 节点高可用 + 时序存储 + 可视化控制台。

[![License: MIT](https://img.shields.io/badge/License-MIT-lightgrey.svg)](LICENSE)
[![Platform](https://img.shields.io/badge/Platform-Linux%20·%20Windows%20·%20macOS-informational)]()
[![Rust](https://img.shields.io/badge/Rust-1.77%2B-orange)]()
[![Tauri](https://img.shields.io/badge/Tauri-2-blue)]()
[![Vue](https://img.shields.io/badge/Vue-3-brightgreen)]()

**Rust · IEC 60870-5-104 · IEC 60870-5-102(FT1.2) · Modbus · OPC UA · MQTT · Tauri 2 · Vue 3 · SQLite · InfluxDB / VictoriaMetrics**

![多主站链路实时通信日志](docs/screenshots/master-multi-ca-comm-log.png)

</div>

---

## 项目简介

四个组件一套代码库（三个 crate：`iec104sim-core` / `iec104master-app` / `iec104sim-app`）：

| 组件 | 形态 | 职责 |
|---|---|---|
| `scada_gatewayd` | 无头守护进程 | 南向采集、工程变换、SOE 归档、时序库/MQTT 输出、节点高可用、REST/WS 服务与静态控制台 |
| `master-frontend` | 浏览器控制台 (Vue 3) | 实时总览 / 子站监视 / 事件记录 / 趋势曲线 / 配置管理 / 全局存储 / 高可用 / 协议调试 |
| `iec104master-app` | Tauri 桌面壳 | 与控制台共用服务层；内置 104 协议调试工具 |
| `iec104sim-app` | Tauri 桌面应用 | IEC 104 从站模拟器（复用同一协议引擎） |

底层纯协议引擎 **`iec104sim-core`**：104 主/从、**102 标准 FT1.2**、FT1.2 帧编解码、标准 102 ASDU、
地址布局参数化、TLS/mTLS、序号/流控（k/w、t1-t3）、归一化分母可配。

## 核心能力

### 📡 南向采集（多协议）
- **IEC 60870-5-104**：全标准 ASDU（遥信/遥测/累计量/SOE，CP24/CP56 时标，打包 SQ=1）；
  总召 / **分组召唤**（QOI 21..36）/ 电度召唤 / 对时 / 遥控（SbO 可选）；
  地址布局参数化（CA 1/2、COT 1/2、IOA 1/2/3）；**归一化值分母可配（默认 32768 标准）**；k/w 流控 + t2。
  **标准/非标兼容**（2026-12 审计）：默认标准总召（携带 IOA=0）；不响应 STARTDT 的 RTU 可按站点参数 `startdtCompat=1` 兼容；省略 IOA 方言 `giIoa=0`；从站未 STARTDT/STOPDT 不执行业务、未知 CA 统一 COT=46N；参考实现 lib60870 双向互通。
  桌面端工具栏新增“原始报文”（RawSendDialog）与“分组召唤”（1..16 组）调试入口。
- **IEC 60870-5-102 标准 FT1.2**（接电表/ERTU）：FT1.2 链路（FCB 交替、ACD→1 级数据、DFC 退避、`E5`）+ 标准 102 ASDU
  （累计量 2..13、单点、`P_MP_NA_2` 产品规格、`M_TI_TA_2` 表计时间、读命令 100..123）；
  记录地址 / 读命令类型 / 链路地址宽度可配；串口或 FT1.2-over-TCP。
  （旧私有 `iec102` 方言保留兼容，**接真实电表请用 `iec102_ft12`**）
- **Modbus**：TCP / UDP / RTU；FC 01/02/03/04/05/06/10；读分块（≤125 寄存器 / ≤2000 位）；
  **RTU 进程级共享串口总线**（多从站共用一条 RS-485 不撕帧）；**TCP 自实现 MBAP + 2s 超时**、非标事务号/Unit ID/分片容忍、写回显/异常码/短响应严格、按区容错；UDP 校验 MBAP。
- **OPC UA**：轮询读取（分块 ≤500 节点/请求，遇 MaxNodesPerRead 小自适应减半）；`setpoint` 按节点类型写入；Bad 状态不伪造值；安全策略可配（默认 None；`use_tls` → Basic256Sha256 + SignAndEncrypt）。

### 📤 北向输出
- **时序库**：InfluxDB 1.x / VictoriaMetrics（单机/集群），行协议直通、热切换；
  **失败/满队列从队首切最旧批落盘补发**（段 8MB / 总 128MB，重启续传、停用落盘）。
- **MQTT**：`{prefix}/{station}/{point_id}` 发布 JSON，QoS 可配（默认 1）；
  **队列满/断连落盘补发**（段 4MB / 总 64MB）；PUBACK/PUBCOMP 后推进游标、严格旧→新、热改配置生效。
- **REST + WebSocket**：50+ 路由 + 实时事件流。

### 🛰️ 高可用
- **链路级**：同站多链路同时在线、评分+优先级仲裁、稳定期抢占、非活跃链路数据丢弃、按 CA 过滤。
- **节点级**：主备（Active-Standby）或分片（Load-Balancing）；严格多数派 / 2 节点见证者仲裁防脑裂；
  配置同步 **AES-256-GCM**（随机 nonce）；非拥有节点趋势查询自动代理。

### 🔐 安全
- 双通道鉴权：登录会话（Argon2id，7 天滑动）+ 机器令牌；
- 两级登录限速（5 次/60s/(ip,user) + 30 次/60s/IP）；未知用户名耗时对齐（防枚举）；
  默认密码未改前拒绝写操作（`SCADA_GATEWAY_REQUIRE_PWD_CHANGE` 默认开启）；
- TLS：主站 client 证书、主机名校验可配；**从站双向 mTLS（rustls 校验客户端证书）**；
- OPC UA 安全策略可配；CORS 白名单；静态白名单；8MB 请求体上限；WS 上限；路径白名单（桌面壳）。
- 威胁模型与**已知缺口**见 [docs/security.md](docs/security.md) 与 [docs/KNOWN_LIMITATIONS.md](docs/KNOWN_LIMITATIONS.md)。

## 协议支持矩阵（IEC 60870-5-104）

| 类别 | 支持 | 说明 |
|---|---|---|
| 会话 | ✅ TCP / STARTDT / STOPDT / TESTFR / 自动重连 / 超时 | 主从双端 |
| 监视方向 | ✅ 单点/双点/步位/位串/归一化/标度化/短浮点/累计量 | 含 CP24/CP56 时标、打包 SQ=1 |
| 控制方向 | ✅ 单/双命令、设点（归一化/标度化/短浮点）、步位、位串 | SBO 可选；同 (CA,IOA,类型) 串行；IOA 越界拒绝 |
| 系统命令 | ✅ 总召 / 分组召唤（QOI 21..36）/ 累计量召唤 / 时钟同步 | 数据 COT 跟随 QOI |
| 地址布局 | ✅ CA 1/2 · COT 1/2 · IOA 1/2/3 · 归一化分母 32768/32767 | 逐站可配 |
| TLS | ✅ 单向 / 双向（从站 mTLS 走 rustls） | 主机名校验可显式放宽 |

完整矩阵（含 102 / Modbus / OPC UA / MQTT / 模拟器）见 [docs/FEATURES.md](docs/FEATURES.md) §4。

## 工程化与测试

- **Rust**：`cargo test --workspace` 全绿 → **564 passed / 0 failed / 7 ignored（54 个测试目标）**（2026-12-17 全盘复审计后；基线 493，新增审计回归/探针）；
  `--lib`：core **248** + master-app **132** + sim-app **18**；协议参考互通（lib60870 双向）、怪异子站矩阵、fuzz/畸形帧、Modbus 半开超时、并发竞态探针均纳入回归。
- **前端**：vitest **81 + 93 = 174 通过**（master-frontend 15 文件 / frontend 12 文件；`vue-tsc -b` 通过）。
- 抓包类 TLS 用例需 root（`tls_e2e` 2 例默认 `#[ignore]`，root 下已验证通过）。
- **2026-12-17 全盘复审计**：协议标准/非标兼容、竞态（C1–C8）、codegraph 调用图、依赖安全与前端/Tauri 已全面复核并修复；报告见 [docs/AUDIT_2026-12-17.md](docs/AUDIT_2026-12-17.md) 与 [docs/audit-2026-12-17/](docs/audit-2026-12-17/)。

```bash
cargo test --workspace
cd master-frontend && npx vue-tsc -b && npm test
```

## 快速开始

### 一键演示（Demo，最快路径）

```bash
# 1) 写入演示配置（单位/子站/双链路/点表）
cargo run --release -p iec104master-app --bin scada_demo -- seed /tmp/scada.db

# 2) 起无头从站模拟器（遥信翻转 / 遥测爬坡 / 电度累计）
cargo run --release -p iec104master-app --bin scada_demo -- slave 2404 &

# 3) 起网关（REST/WS + 控制台）
SCADA_GATEWAY_DB=/tmp/scada.db SCADA_GATEWAY_TOKEN=demo \
  cargo run --release -p iec104master-app --bin scada_gatewayd

# 4) 浏览器打开 http://127.0.0.1:9090，登录 admin / hxzn@8888
```

### 部署（生产，Linux x86_64）

1. 下载部署包 `scada-gateway-<版本>-linux-x64.tar.gz`
2. `tar xzf ... && cd ... && sudo ./install.sh`
3. 访问 `http://<网关IP>:9090/?token=<安装时生成的令牌>`，默认账号 `admin / hxzn@8888`，首次登录建议立即改密
4. 时序库二选一：InfluxDB 1.x 或 VictoriaMetrics（docker compose 套件见包内 `db/`）

详见 [部署手册](docs/DEPLOY.md)。

### 从源码构建

```bash
cargo build --release --workspace
cd master-frontend && npm ci && npm run build
./scripts/make_deploy_pkg.sh
```

## 文档

| 文档 | 内容 |
|---|---|
| [文档索引](docs/README.md) | 全部活文档导航（+ 历史归档说明） |
| [功能手册](docs/FEATURES.md) | 控制台页签、协议矩阵、点表与工程值、高可用、API、规模上限 |
| [架构与实现](docs/ARCHITECTURE.md) | 组件/数据流、模块地图、协议引擎、并发模型、关键上限、测试体系 |
| [光伏四可终端软件 v1.0](crates/pv-gateway/README.md) | **可运行软件基线**：Modbus 采集→PV 数据/控制/审计→IEC104 调度从站 + MQTT/JSON 用户云 + 本地 Web 控制台；含模拟器、单元/e2e 测试、发布脚本（未审计/未认证，边界见 README） | 产品、研发、实施 |
| [光伏四可装置需求](docs/PV_FOUR_OBSERVABLE_REQUIREMENTS.md) / [架构与改造方案](docs/PV_FOUR_OBSERVABLE_ARCHITECTURE.md) | **自研 4G 网关/DTU 产品化方向**：四可需求基线、双 SKU、一发双收、控制/安全/硬件/验收矩阵、现有差距与路线；配套 [PV 点表/配置模板](deploy-templates/pv/README.md) | 产品、研发、验收 |
| [协议能力现状与路线](docs/PROTOCOL_ROADMAP.md) | 各协议完成度、未做项、下一步优先级 |
| [IEC102 FT1.2](docs/IEC102_FT12.md) | 帧格式、标准 ASDU、记录地址、未实现项 |
| [Modbus 规约](docs/MODBUS_SPEC.md) / [OPC UA + MQTT](docs/OPCUA_MQTT_SPEC.md) | 实现细节与已知边界 |
| [时序存储指南](docs/STORAGE_BACKEND_GUIDE.md) | InfluxDB 1.x / VictoriaMetrics 双后端、行协议、落盘缓冲 |
| [安全设计](docs/security.md) | 信任边界、鉴权、TLS/mTLS、集群加密、已知缺口 |
| [已知不足与设计取舍](docs/KNOWN_LIMITATIONS.md) | **所有"没做/刻意不做/打折扣"的地方** |
| [2026-12 审计与修复纪要](docs/AUDIT_2026-12.md) | 上一轮审计的问题编号、证据、修法与提交 |
| [威胁模型](docs/audit/THREAT_MODEL.md) / [符合性矩阵](docs/audit/CONFORMANCE_MATRIX.md) | 资产/信任边界/滥用用例/风险排序；标准与需求逐项验证状态与缺口（含非标兼容矩阵） | 研发、验收 |
| [CI 门禁](scripts/audit-gate.sh) / [审计文档校验](scripts/check-audit-docs.py) | 本地/CI 门禁：台账一致性、shellcheck、clippy、测试、cargo-audit allowlist、前端审计；action SHA pin + Dependabot | 研发、CI |
| [审计状态台账](docs/audit/AUDIT_STATUS.md) / [接受风险](docs/audit/ACCEPTED_RISKS.md) | SCADA finding 逐条 delta/状态、开放与接受项、放行判断；接受风险 owner/期限/缓解/签字与现场门禁 | 研发、验收 |
| [审计 SOP](docs/AUDIT_SOP.md) / [审计技能](.agents/skills/scada-audit/SKILL.md) | 全盘/专项审计流程（Phase 0–8）、威胁模型、标准矩阵、退出标准、AUDIT_STATUS/接受风险模板；SCADA 专项红线与基线命令 | 研发、验收 |
| [DSH 审计技能调研与流程差距](docs/AUDIT_SKILLS_AND_PROCESS_GAPS_2026-12-17.md) | 官方市场核查、第三方/本地审计技能短名单、我们审计流程的 13 项不足与落地路线 | 研发、验收 |
| [全盘复审计报告（2026-12-17）](docs/AUDIT_2026-12-17.md) / [子报告](docs/audit-2026-12-17/) | 协议标准/非标兼容、竞态（C1–C8）、codegraph 调用图、安全依赖、验证与残留（SCADA + iot-gateway） |
| [部署手册](docs/DEPLOY.md) / [运维手册](docs/OPS.md) / [页面手册](docs/PAGE_MANUAL.md) | 实施与运维 |
| [CHANGELOG](CHANGELOG.md) | 版本变更流水 |
| [历史归档](docs/archive/README.md) | 一次性规划/评审/审计（**不再维护，不代表当前实现**） |

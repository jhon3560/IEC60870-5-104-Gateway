# SCADA 数据采集网关 — 功能手册

> 最后更新 2026-12-15。控制台地址 `http://<网关IP>:9090`（默认 admin / hxzn@8888，首次使用见 [DEPLOY.md](DEPLOY.md)）。
> 没做的/打折扣的地方统一见 [KNOWN_LIMITATIONS.md](KNOWN_LIMITATIONS.md)。

## 1. 产品能力总览

| 能力 | 说明 |
|------|------|
| **南向采集** | IEC 60870-5-104（TCP/TLS，含 mTLS）；**IEC 60870-5-102 标准 FT1.2**（串口或 TCP，接电表/ERTU）+ 旧 102 方言；**Modbus TCP / UDP / RTU**；**OPC UA**（轮询） |
| **北向输出** | 时序库：InfluxDB 1.x / VictoriaMetrics（单机/集群）行协议，**失败落盘补发**；**MQTT**（QoS 可配，**失败/满队列落盘补发**）；REST + WebSocket |
| 链路高可用 | 同站多链路同时连接，评分+优先级+稳定期仲裁；非活跃链路数据丢弃；数据拉取不受命令锁影响 |
| 工程化 | 比例/偏移/取反；品质位（IV/NT/SB/BL）；单位树分级管理 |
| 历史数据 | SOE 全量归档（SQLite）+ 变位/周期快照入时序库；趋势回放（集群下自动代理到拥有节点） |
| 节点高可用 | 主备（Active-Standby）或分片（Load-Balancing）；多数派/见证者仲裁防脑裂；配置 AES-256-GCM 同步 |
| 安全 | 登录会话 + 机器令牌双通道；Argon2id；两级登录限速；TLS（主站/从站/双向 mTLS）；OPC UA 安全策略可配；默认密码写保护 |
| 模拟器 | 104 从站模拟器（Tauri，`iec104sim-app`）+ 102 FT1.2 从站（core，测试/联调用）+ 演示从站 `scada_demo slave` |
| 界面 | 浏览器控制台（Vue3）+ Tauri 桌面壳（含 104 协议调试工具） |

## 2. 控制台页签

| 页签 | 功能 |
|------|------|
| **实时总览** | 全站状态卡：活跃链路、测点数、链路状态灯、最近数据时间、告警汇总 |
| **子站监视** | 单站实时快照：按分类筛选、品质异常高亮、虚拟滚动、数值格式化 |
| **事件记录** | SOE 倒序/筛选/分页；变位前后值、品质、来源链路 |
| **趋势曲线** | 多测点、时间段回放（来自时序库）；集群下自动代理 |
| **配置管理** | 单位树；子站/链路（协议、TLS/mTLS、主机名校验、Modbus 串口参数）/测点/参数（t0-t3/k/w、GI/电度/对时间隔、**归一化分母 32768/32767**、**IEC102 记录地址/链路地址宽度/读命令类型**）；CSV 模板导入导出、批量加点 |
| **全局存储** | 时序后端配置与统计（成功/失败/丢弃/**落盘/补发/待发**）、连接测试；MQTT 配置（QoS 等）与统计、连接测试 |
| **高可用管理** | 集群拓扑/角色/健康/所有权/心跳延迟；切换事件时间线；模式与参数配置 |
| **协议调试** | 104 手动建连、逐帧日志、t0-t3/k/w/QOI、遥控（含 SbO）；从站模拟器入口 |

## 3. 采集与链路功能细节

- **主备/多链路**：角色 primary/backup/bypass + 优先级；评分（Online 4 / Degraded 3 / Connecting 2 / Failed 1 / Stopped 0）
  → 同分比优先级 → 同分同优先级按 link_id；**抢占需稳定 3s**；数据只取活跃链路，且**按链路配置的公共地址过滤**（CA 不符丢弃并计数告警）。
- **链路状态**：在线/降级/连接中/失败/已停止；统计（收点数、重连次数、CA 失配丢弃数）。
- **数据陈旧**：≥ max(3×t3, 15s) 无数据 → Degraded（不拆链，由 TCP/TESTFR 判定断链）。
- **周期任务**（站参数）：总召、电度召唤、对时间隔；首次连线等 M_EI_NA_1 或 3s 兜底再总召。
- **遥控**：单/双点、步位、设点（归一化/标度化/浮点）、位串；S/E 可选（Tauri 调试工具 SbO 两阶段）；
  IOA 必须放得进站点布局的 ioa_len 字节（超界报错）；同 (CA,IOA,类型) 并发命令自动串行。
- **分组召唤**：从站支持 `C_IC_NA_1` QOI=21..36（第 1..16 组），按点位 `group` 过滤上送、数据 COT=QOI；未知 QOI 回否定确认。主站提供 `send_group_interrogation(ca, group)`。

## 3.1 点表与工程值

```
协议原始值 (raw) → 工程变换 → 工程值 → 存库 + 显示
                   invert → ×scale → +offset
```

| 层 | 字段 | 说明 | 影响存库 |
|---|---|---|---|
| 协议层 | point_id(IOA/寄存器地址/节点号)、asdu_type_id、category | 必填，须与设备一致 | — |
| 工程层 | scale / offset | 工程值 = raw×scale+offset；SOE 与时序库存工程值 | ✅ |
| 工程层 | invert | 仅 YX 单点取反 | ✅ |
| 展示 | target_name / unit | 纯标签 | ❌ |

## 4. 协议支持矩阵

### 4.1 南向（采集）

| 协议（`links.protocol`） | 传输 | 已实现 | 已知边界 |
|---|---|---|---|
| `iec104` | TCP / TLS（可双向 mTLS） | 全标准 ASDU、总召/分组召唤/电度/对时/遥控、k/w、t2、多 CA；默认标准总召（带 IOA=0）；STARTDT/未知 CA/无 IOA 兼容；lib60870 双向互通；桌面端“原始报文”与“分组召唤”调试入口 | 非标 RTU 需站点参数 `startdtCompat=1`；省略 IOA 方言需 `giIoa=0`；GI 不跟踪 ACT_TERM、连接代际 C6 见 KNOWN §八 |
| `iec102_ft12` | 串口(RS-485/RS-232) 或 FT1.2 over TCP | **标准 FT1.2 链路**（FCB 交替、ACD→1 级、DFC 退避、E5）+ **标准 102 ASDU**（累计量 2..13、单点、71 产品规格、72 表计时间、读命令 100..123）；记录地址/读命令类型/链路地址宽度可配；2026-12 审计修 FCB 重试/数据帧应答/从站重复帧与广播 | 签名不校验；只发"最老周期"类读命令；FT1.2 串口未接共享总线；累计量 i32 回绕；详见 [IEC102_FT12.md](IEC102_FT12.md) |
| `iec102` | TCP | 旧私有方言（104-APCI + 私有 ASDU） | 仅兼容旧部署；**接真实电表请用 `iec102_ft12`** |
| `modbus_tcp` / `modbus_udp` / `modbus_rtu` | TCP / UDP / 串口 | FC 01/02/03/04/05/06/10；读分块（≤125 寄存器 / ≤2000 位）；写多寄存器 ≤123；RTU **进程级共享串口总线** + CRC/回显/异常码校验；**TCP 自实现 MBAP + 2s 超时**、容忍非标 tx/UnitID/分片、写回显严格、按区容错；RTU 迟到帧排空 | UDP 写回显/广播、RTU 广播、超时未暴露 UI；见 [MODBUS_SPEC.md](MODBUS_SPEC.md) |
| `opcua` | TCP（可选 Basic256Sha256 + SignAndEncrypt） | 轮询读取（分块 ≤500，遇 MaxNodesPerRead 小自适应减半）；`setpoint` 按节点实际类型写；空 `source_timestamp`→当前时间；Bad 状态不伪造值/旧值标 IV | 无订阅/无 browse；nodeId 固定 `ns=2;i=point_id`；匿名认证硬编码；无真实 PKI 动态验证；见 [OPCUA_MQTT_SPEC.md](OPCUA_MQTT_SPEC.md) |

**统一能力**：CA/IOA 宽度布局参数化（104）；归一化分母可配；工程变换；品质位；链路仲裁；周期召唤。

### 4.2 北向（输出）

| 通道 | 实现 | 已知边界 |
|---|---|---|
| 时序库 | InfluxDB 1.x `/write` 或 VictoriaMetrics（单机 `/write` 或集群 `/insert/0/influx/write`）；`StorageBackend` 热切换；三序列（变位、SOE、周期快照）；**失败/满队列从队首切最旧批落盘**（段 8MB/总 128MB）恢复按序补发、停用落盘 | 轮询式查询；无订阅；溢出落盘仍在 dispatch 线程 I/O |
| MQTT | `{prefix}/{station_id}/{point_id}` 发布 JSON；QoS 0/1/2（默认 1）；**队列满/断连/发布失败落盘**（段 4MB/总 64MB）补发；PUBACK/PUBCOMP 后推进游标、严格旧→新、热改配置生效 | 无 TLS 客户端配置项；无 retained/遗嘱；内存 QoS1 未写前落盘 |
| REST + WS | 见 §6；WS 事件：`link_state / active_link / data / soe / status_snapshot / lagged / cluster_event` | — |

### 4.3 从站模拟器

| 工具 | 能力 |
|---|---|
| `iec104sim-app`（Tauri） | 104 从站：多 CA、点表（含 group）、布局、SBO/QU 校验、周期/突发上送、点值随机变位、TLS（单向 native-tls / **双向 rustls mTLS**）、策略时序 t0-t3/k/w |
| `Iec102Ft12SlaveServer`（core） | 标准 102 FT1.2 从站（测试/联调用）：链路地址 0/1/2 字节、累计量上送、读命令应答 |
| `scada_demo slave [port]` | 无头 104 演示从站 |

## 5. 高可用能力

| 模式 | 说明 |
|---|---|
| 主备 Active-Standby | 优先级最高者活跃，其余热备；故障即切；恢复后稳定期抢占 |
| 分片 Load-Balancing | 按子站哈希分布所有权；节点故障由存活节点接管；恢复再平衡 |
| 仲裁 | 3 节点严格多数派（>total/2）；2 节点需 `witness_url`（缺见证者会告警并允许运行）；仲裁失败自我隔离停采 |
| 配置同步 | 在线广播 + 启动追赶；AES-256-GCM（随机 nonce）；revision 严格单调 + 同锁事务版本比较（旧/并发旧版本忽略）；evaluate 互斥；令牌为空则拒绝同步 |
| 状态聚合 | 任意节点 `/api/status` 返回全站（标注 owner）；非拥有节点趋势查询自动代理 |

## 6. REST API 摘要（除登录外全部需鉴权）

| 域 | 路径 |
|---|---|
| 认证 | `POST /api/auth/login` `POST /api/auth/logout` `GET /api/auth/me` `POST /api/auth/change-password` |
| 健康 | `GET /api/health` |
| 单位 | `GET /api/tree` `POST /api/groups` `POST /api/groups/{id}/rename|move` `DELETE /api/groups/{id}` |
| 子站 | `POST /api/stations` `POST /api/stations/{id}` `/start` `/stop` `DELETE /api/stations/{id}` `POST /api/stations/enable` |
| 链路 | `GET /api/stations/{sid}/links` `POST /api/links` `POST /api/links/{id}` `/start` `/stop` `DELETE /api/links/{id}` |
| 测点 | `GET /api/stations/{sid}/points` `POST /api/points` `POST /api/points/{id}` `DELETE /api/points/{id}` `POST /api/points/bulk` `GET|POST /api/stations/{sid}/points/csv` `GET /api/points/csv/template` |
| 参数 | `GET /api/stations/{sid}/params` `POST /api/params` |
| 运行 | `GET /api/status` `GET /api/stations/{sid}/detail` `GET /api/stations/{sid}/links/status` `GET /api/stations/{sid}/links/{lid}/logs` `POST /api/stations/{sid}/gi|clock|counter` `POST /api/control` |
| SOE/趋势 | `GET /api/soe` `GET /api/trend` |
| 工具 | `POST /api/tools/parse-frame`（离线报文解析，非 ASCII 输入安全拒绝） |
| 时序 | `GET|POST /api/influx/config` `GET /api/influx/stats` `POST /api/influx/test` |
| MQTT | `GET|POST /api/mqtt/config` `GET /api/mqtt/stats` `POST /api/mqtt/test` |
| 集群 | `GET /api/cluster/status` `GET|POST /api/cluster/config` `GET /api/cluster/config-dump` `POST /api/cluster/config-sync` |
| 事件流 | `GET /api/ws`（WS；`?token=` 可用于 WS/集群路径） |

鉴权：`Authorization: Bearer <机器令牌 或 会话票据>`；浏览器同源带 Cookie。
**所有走同步 SQLite 的路由都包在 `spawn_blocking` 里**（不阻塞 tokio worker）。

## 7. 从站模拟器与演示

见 §4.3。

## 8. 规模上限

| 项 | 上限 |
|---|---|
| 单次批量加点 | 100,000 |
| IOA | 布局 ioa_len 决定（3 字节 → 0xFFFFFF） |
| k / w | 16,383（w ≤ ⌊2k/3⌋） |
| SOE 内存缓冲 | 2,000/站（溢出丢最旧；归档通道 20,000） |
| 时序通道 / 落盘 | 20,000 行 / 128MB（段 8MB） |
| MQTT 通道 / 落盘 | 20,000 条 / 64MB（段 4MB） |
| 链路日志 | 10,000 条 |
| WS | 128 连接 / 8MB 消息 / 64KB 帧 / 1MB 写缓冲 |
| HTTP 请求体 | 8 MB |
| 转置查询 | ≤16 测点；每序列 ≤2000 点（>3000s 下采样） |
| 登录限速 | 5/60s/(ip,user) + 30/60s/IP |
| 会话 | 7 天滑动 |

## 9. 已知不足

统一见 [KNOWN_LIMITATIONS.md](KNOWN_LIMITATIONS.md)。

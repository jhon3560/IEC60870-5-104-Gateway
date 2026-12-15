> ⚠️ **历史归档（不再维护，不代表当前实现）** —— 活文档见 [../README.md](../README.md)

> **更正（2026-12-15）**：本文件多处「IEC102 复用 104 APCI」的结论**是错的** —— IEC 60870-5-102 的链路层是 IEC 60870-5-2 的 **FT1.2**，与 104 的 APCI 没有共用部分；照此做出来的 `iec102` 私有方言只能跟自家模拟器通话。正确结论与实现见 `docs/IEC102_FT12.md`。

# 开源复用评估与开发方向修正

> 依据: 用户提供的《竞品分析和借鉴.md》+ 逐项核实各开源项目的许可证/语言/成熟度。
> 日期: 2026-08-27
> 核心结论: 协议层应尽量复用成熟开源库,业务层(统一模型/数据质量/告警/Store-and-Forward)自己写;IEC102 复用自己 104 的 APCI 层(无现成开源);立即停止"从零手写协议栈"。

---

## 一、哪些能直接拿开源代码(不用自己写)

| 能力 | 推荐开源方案 | 许可证 | 结论 |
|---|---|---|---|
| Modbus TCP/RTU | tokio-modbus(已在用) | MIT/Apache | 已复用,正确 |
| OPC UA | locka99/opcua (rust-opcua) | MPL-2.0 | 直接拿,不要自写 |
| MQTT | rumqttc | MIT/Apache | 直接拿 |
| Prometheus metrics | prometheus / metrics crate | Apache | 直接拿 |
| 时序存储 | InfluxDB(已在用) | — | 已是现成数据库 |
| 前端 UI | Vue3 + NaiveUI(已在用) | MIT | 已是现成组件库 |
| Web 框架 | axum(已在用) | MIT | 已是现成 |
| 串口 | tokio-serial(已在用) | MIT | 已是现成 |

可借鉴架构(不直接搬代码):

| 项目 | 借鉴什么 | 为何不直接搬 |
|---|---|---|
| OpenWebHMI | Driver/Tag/Historian/Alarm 抽象(Rust+Tauri,与我们几乎同构) | MIT 可参考思路;但 fork 会失去独立项目属性 |
| Rapid SCADA | Channel/Device/Tag 模型、告警模型、主备、Web 配置 | C#/.NET 语言不符 |
| ThingsGateway | Driver 抽象、设备模型、通信任务管理 | .NET 8 语言不符 |
| json-scada | 多协议统一网关思路、IEC61850/101/DNP3 全景 | 偏 MongoDB/异构栈,重 |
| Ignition(商业) | Tags/Drivers/Historian/Alarming 分层 | 商业闭源,只能学概念 |
| Telegraf | 采集 Agent 与 SCADA 分层、插件化 input/output | Go,学其采集器定位 |

---

## 二、哪些必须自己写(无成熟开源,或已是核心差异化)

| 能力 | 为何自己写 |
|---|---|
| IEC104 | 已自写且比 mzaniolo/iec104 更完整(主/从站+多CA+HA+TLS) |
| IEC102 | Rust 无任何现成库;102 的链路层是 **FT1.2**(IEC 60870-5-2),与 104 APCI **不共用**(2026-12-15 更正:原写「102 与 104 共用 APCI」有误,详见 `docs/IEC102_FT12.md`)。ASDU 语义可复用自家编解码,链路层需另写 |
| 统一 Point Model | 已是事实(EngineeredPoint/category/Point),核心差异化 |
| 数据质量引擎 | 业务规则,无通用库;可借鉴 Rapid SCADA/Ignition 规则模型 |
| 告警/事件引擎 | 业务逻辑,无通用库 |
| Store-and-Forward + 断点续采 | 与 influx-sync 联动,产品闭环;借鉴 Telegraf buffer 设计 |
| HA 主备仲裁 | 已自写且是差异化 |

---

## 三、明确"不该自己写"的红线(避免重造轮子)

1. OPC UA —— 绝不要从零写。rust-opcua 已覆盖 client+server+security。
2. MQTT —— 用 rumqttc。
3. Prometheus metrics —— 用现成 crate。
4. IEC61850 —— 若做,评估 mzaniolo/iec61850(早期)或 FFI 绑定 libiec61850(C 成熟库),绝不自写 MMS/GOOSE。
5. DNP3 —— stepfunc 的 rodbus 是商业闭源(商用需付费);开源替代几乎没有,商用前评估成本。

---

## 四、开发方向修正

### 定位修正
从 IEC104 Simulator 到「电力边缘数据采集 Gateway」(PowerSCADA Edge Gateway),不做完整 SCADA 平台(Rapid SCADA/Ignition 的战场,一个人做不完)。

### 能力分层

南向(设备接入): IEC104(自写) + Modbus(复用 tokio-modbus) + IEC102(复用自己 APCI) + OPC UA(rust-opcua) + MQTT(rumqttc)

中台(数据治理,核心竞争力,自写): 统一 Point Model + 数据质量 + 告警/事件 + Store-and-Forward + HA

北向(数据输出): REST API + WebSocket(已自写) + MQTT(rumqttc) + gRPC(tonic) + InfluxDB(已有)

### 优先级重排

1. IEC102(复用 104 APCI,工作量小、补电能量短板、差异化强)
2. 统一 Point Model 文档化(不重写,补 metadata 字段)
3. 数据质量引擎(自写,工业级加分项)
4. 告警/事件引擎(自写)
5. OPC UA / MQTT(直接拿 rust-opcua/rumqttc,快速扩协议覆盖面)
6. Store-and-Forward + 断点续采(联动 influx-sync,产品闭环)
7. 可观测性(prometheus crate)
8. IEC61850 / DNP3(后期,评估 FFI/商业库)

---

## 五、给用户的建议

1. 协议层坚决拿来主义: Modbus 用 tokio-modbus(已做对),OPC UA 用 rust-opcua,MQTT 用 rumqttc,metrics 用 prometheus crate。自己只写无开源替代且是差异化的: IEC104(已写)、IEC102(复用自己 APCI)、统一模型、数据质量、告警、SAF。
2. 不要 fork OpenWebHMI: 虽 MIT 且架构相近,但 fork 会失去独立作品属性;参考其 Driver/Tag/Alarm 抽象设计,用自己的代码实现。
3. 警惕商业闭源库: rodbus(DNP3)是 stepfunc 商业库,商用需付费;作品集 demo 可先用,商用前必须评估。
4. 停止无限加协议: 不做简陋版 Ignition。聚焦电力边缘采集 Gateway,南向 104/102/Modbus/OPC UA + 中台数据治理 + 北向 REST/WS/MQTT/InfluxDB 即可。
5. 研究优先级: OpenWebHMI(架构参考,最接近) → Rapid SCADA(告警/归档模型) → Ignition 文档(Tags/Drivers 分层) → Telegraf(采集器定位)。

---

## 六、下一步

建议立即启动 IEC102(复用 104 APCI,差异化且无开源替代),或按用户意愿调整优先级。

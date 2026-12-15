# 主站多协议支持规划(Modbus / IEC 60870-5-102 / 后续)

> 目标: 在现有 IEC 60870-5-104 主站(gatewayd + Tauri 调试器)之上,以**插件化协议驱动**的方式
> 逐步接入 Modbus(串口 RTU / TCP)、IEC 60870-5-102(电能累计量)等协议,复用现有的
> 点表模型、链路主备仲裁、数据工程化、前端控制台与 TSDB 出口。
> 版本: 2026-08-20(规划草案,待评审)

---

## 一、现状盘点(协议耦合点)

当前"协议"被硬编码为 IEC 104,耦合点如下:

| 层 | 文件 | 耦合点 |
|---|---|---|
| 数据模型 | `scada_db.rs` | `Link` 无协议字段;`Point.asdu_type_id` 是 104 类型标识;`StationParams` 的 t0-t3/k/w/asdu_addr_len/cot_len/ioa_len 全是 104 专有 |
| 运行时抽象 | `scada_runtime.rs` | `LinkRuntime.conn: Arc<tokio::Mutex<Option<MasterConnection>>>` 硬编码 104 主站;`build_master_config` 只产 `MasterConfig`;`link_supervisor` 只建 `MasterConnection` |
| 命令层 | `scada_service.rs` | `send_gi/send_control/send_counter_read` 直接调 `MasterConnection` 的 104 方法 |
| 调试器 | `commands.rs` | `create_connection`/`send_control_command` 直接操作 104 `MasterConnection` |
| 前端 | `master-frontend` | 链路表单字段(IP/端口/公共地址/TLS/104 时序)、点表 `asduTypeId` 下拉、遥控类型枚举都是 104 语义 |

**好消息**: 数据工程化层已经是协议无关的 —— `EngineeredPoint`(value/quality/timestamp/unit)、
`category`(YX/YC/SOE/KWH)、`LinkRuntime` 的主备仲裁、陈旧判定、SOE 归档、TSDB 出口,
都不依赖 104 具体帧格式。协议只需负责"把设备数据翻译成 EngineeredPoint + 分类 + 变位事件"。

---

## 二、目标架构: 协议驱动抽象

引入一个统一的协议主站 trait,把 104 降级为其中一种实现:

```rust
/// 一个链路级协议驱动的统一抽象(核心可替换单元)。
trait ProtocolMaster: Send + Sync {
    /// 建立连接(含握手/启动传输/自报时)。成功后可收数据。
    async fn connect(&mut self) -> Result<(), String>;
    async fn disconnect(&mut self) -> Result<(), String>;

    /// 连接状态快照(复用现有 LinkState 语义: Stopped/Connecting/Online/Degraded/Failed)。
    fn state(&self) -> LinkState;
    /// 订阅状态变化(供 supervisor 督导)。
    fn subscribe_state(&self) -> watch::Receiver<LinkState>;

    /// 全量刷新: 触发一次设备数据上送。104=GI(QOI=20), 102=召读累计量,
    /// Modbus=轮询全部寄存器组。
    async fn refresh_all(&self) -> Result<(), String>;
    /// 周期召唤(电度/累计量)。无此能力则返回 Ok(()) 或 Err(不支持)。
    async fn refresh_counters(&self) -> Result<(), String>;
    /// 时钟同步。无此能力返回 Ok(())。
    async fn sync_clock(&self) -> Result<(), String>;

    /// 遥控/遥调下发。kind 由协议驱动自行解释,值统一 f64 + 可选 QU。
    async fn send_control(&self, kind: &str, ioa: u32, value: f64, select: bool, qu: u8) -> Result<(), String>;

    /// 取增量数据(复用 existing received_data 抽象,或统一的 Event 流)。
    async fn drain_events(&self, since_seq: u64) -> Vec<EngineeredPoint>;
    /// 通信日志(帧级),复用 LogCollector。
    fn log_collector(&self) -> Arc<LogCollector>;
}
```

`LinkRuntime` 的 `conn` 槽从 `Option<MasterConnection>` 改为 `Option<Box<dyn ProtocolMaster>>`,
`link_supervisor` 按 `Link.protocol` 构造对应驱动。命令层只面向 trait,不再认识 104。

---

## 三、分阶段实施

### 阶段 0(前置,本轮): 修复既有锁/阻塞隐患 + 协议字段打底
1. 修复 `commands.rs`(Tauri 调试器)重连路径持 `connections` 写锁跨 `connect().await`;
2. SQLite 同步调用改用 `spawn_blocking`(尤其 bulk 导入);
3. `Link` 表加 `protocol TEXT DEFAULT 'iec104'` 列(v8→v9 迁移),链路配置贯通到前端;
4. `LinkRuntime.conn` 抽象为 trait 对象(104 实现),**不改变 104 行为**,为阶段 1-2 铺路。

### 阶段 1: IEC 60870-5-102(电能累计量) —— 优先
- **理由**: 102 与 104 同属 IEC 60870-5 系列。⚠️ 2026-12-15 更正:102 的链路层是 IEC 60870-5-2 **FT1.2**(固定帧/可变帧/E5/链路地址/校验和/FCB),与 104 的 APCI **不共用**;ASDU 层可复用。已实现标准 FT1.2 链路: `protocol=iec102_ft12`,见 `docs/IEC102_FT12.md`;
  且 102 就是为"电能累计量"(KWH 类)设计,正好补上现有 KWH 采集短板。
- 工作: `iec102sim-core` 新 crate(或 iec104sim-core 内模块),复用 104 的 APCI 收发/序号/定时器,
  仅替换 ASDU 语义(C_CI/C_TA_2 等);点表 `category=KWH` + 102 专用地址映射。

### 阶段 2: Modbus(TCP + RTU)
- **理由**: 现场最常见的通用协议,覆盖温湿度/电表/PLC 等非 104 设备。
- 工作: `modbus-core` 新 crate(纯 Rust,基于 tokio + 手写帧或 tokio-modbus);
  功能码 01/02/03/04(读线圈/离散量/保持寄存器/输入寄存器)+ 05/06/16(写);
  点表映射: YX=离散量/线圈, YC=输入寄存器/保持寄存器(带 scale/offset), SOE=可选。

### 阶段 3: 前端按协议渲染 + 点表映射 UI
- 链路表单按 `protocol` 动态切换字段(104: T0-T3/K/W/CA/IOA 布局; Modbus: 从站地址/波特率/数据位/校验/字节序; 102: 同 104 去掉部分);
- 点表编辑按协议显示不同"地址"语义(104: IOA + 类型标识; Modbus: 寄存器地址 + 功能码 + 数据类型; 102: 对象地址 + 时标格式);
- 遥控面板按协议给出可用命令类型。

### 阶段 4(可选,后续): 更多协议
- IEC 60870-5-101(串口版 104)、DNP3、OPC UA —— 均在 trait 抽象下增量接入,不动主框架。

---

## 四、风险与约束

1. **不动 TSDB 存储模式 / InfluxDB name 字段**(用户已明确 defer)。
2. **点表 category 语义保持 YX/YC/SOE/KWH 四类**,各协议映射进这四类,避免前端/TSDB/归档连锁改动。
3. **主备仲裁、陈旧判定、SOE 归档、告警** 完全协议无关,继续复用 `LinkRuntime` 现有逻辑。
4. **遥信 SOE 变位检测** 目前在 104 帧解析里做;抽到 trait 的 `drain_events` 层统一做变位 diff,
   让 Modbus(离散量翻转)和 102(累计量)也能产生 SOE。
5. 每新增协议必须: `cargo test --workspace` + 前端 `vue-tsc` + 模拟器端到端(至少一个真实帧往返)。

---

## 五、优先级建议

- **本轮立刻做**: 阶段 0(加固 + 抽象打底),风险低、为后续铺路。
- **下一个交付**: 阶段 1(IEC 102),复用度最高、补 KWH 短板。
- **紧随其后**: 阶段 2(Modbus TCP),覆盖现场最广。
- 阶段 3-4 视现场需求排期。

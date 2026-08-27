# pi agent 编码任务 · Modbus 步骤 1(modbus-core 基础 + TCP)

> 背景: 按 docs/MODBUS_SPEC.md 实现 Modbus 主站,步骤 1 先打通 TCP 读寄存器→YC 全链路。
> 复用阶段0 ProtocolMaster trait(crates/iec104master-app/src/scada_runtime.rs:842)。
> 禁止触碰 TSDB 存储模式、InfluxDB name 字段、104 现有逻辑。
> 完成后填末尾「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。
> 版本: 2026-08-27

---

## 一、步骤 1 任务(单一提交,feat(modbus):)

### 1. 新增 modbus-core 模块(置于 iec104master-app 内或新 crate,二选一并说明理由)

建议: 在 iec104master-app 内新增 src/modbus/ 模块(避免新 crate 的 workspace 编排成本,后续可拆)。
结构:
- src/modbus/mod.rs —— 模块导出 + ModbusTransport trait 定义;
- src/modbus/tcp.rs —— TCP transport(tokio-modbus client::tcp);
- src/modbus/master.rs —— ModbusMaster: 实现 ProtocolMaster trait + 轮询引擎 + 点表映射。

### 2. ModbusTransport trait

统一三种通信方式的读写抽象(为步骤2 的 UDP/RTU 铺路):

    trait ModbusTransport {
        async fn read_coils(&mut self, addr: u16, cnt: u16) -> Result<Vec<bool>, String>;
        async fn read_discrete_inputs(&mut self, addr: u16, cnt: u16) -> Result<Vec<bool>, String>;
        async fn read_input_registers(&mut self, addr: u16, cnt: u16) -> Result<Vec<u16>, String>;
        async fn read_holding_registers(&mut self, addr: u16, cnt: u16) -> Result<Vec<u16>, String>;
        async fn write_single_coil(&mut self, addr: u16, v: bool) -> Result<(), String>;
        async fn write_single_register(&mut self, addr: u16, v: u16) -> Result<(), String>;
    }

TCP 实现: 内部持 tokio_modbus::client::Context,方法委托(注意 Context 需 &mut)。

### 3. ModbusMaster 实现 ProtocolMaster

- 字段: transport(Box<dyn ModbusTransport + Send>)、received_data(SharedReceivedData)、
  log(Arc<LogCollector>)、state_tx(watch::Sender<MasterState>)、配置(轮询周期、从站号、CA 映射);
- 实现 ProtocolMaster 全部方法:
  - connect: 建立 transport,state=Connected(Modbus 无 STARTDT);
  - disconnect: 释放 transport,state=Stopped;
  - refresh_all: 触发一次全量轮询;
  - refresh_counters/sync_clock: Modbus 不支持,返回 Ok(())(不报错);
  - send_control: 步骤1 先实现 write_single_coil/register 的 single 分支;
  - received_data: 返回 shared 槽(轮询写这里);
- 轮询引擎: 后台任务按周期读保持寄存器+输入寄存器区,把每个寄存器值映射成
  DataPoint(ioa=地址, asdu_type=MMeNc1/短浮点, value=ShortFloat),insert 到 received_data;
  单点失败标 quality=invalid,连续 3 次失败判 Failed。

### 4. 点表映射(步骤1 最小版)

- 读回 u16 → 值 f32(u16 as f32)→ DataPointValue::ShortFloat { value };
- ioa = 寄存器地址;ca = 从站号(或 1);
- 先支持 YC 类(保持/输入寄存器),YX/SOE/KWH 映射留步骤3。

### 5. 单元测试

- TCP transport: 用 tokio_modbus server 起内存从站(或 loopback),验证 read_holding_registers 往返;
- ModbusMaster: 轮询一轮后 received_data 中出现对应 IOA 的 ShortFloat 点;
- 连续失败→Failed 状态迁移。

---

## 二、完成标准

1. cargo test -p iec104master-app 全绿 + 新增 modbus 测试通过;
2. cargo test --workspace 全绿(104 不回归);
3. 中文提交信息 feat(modbus): 步骤1 ...,单提交;
4. 填「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。

---

## pi 修复记录(pi 填写)

### Modbus 步骤1 编码结果(2026-08-27)

**1. modbus-core 模块(置于 iec104master-app 内)**
- 选型理由: 放 `iec104master-app/src/modbus/` 模块而非新 crate —— 避免新 crate 的 workspace 编排成本(步骤5 需接入 scada_runtime 的 link_supervisor 与 ProtocolMaster trait,同 crate 内模块互相引用零成本),后续规模成熟再拆。
- `mod.rs`: 定义 `ModbusTransport` trait(6 个读写方法,boxed future 保持 dyn 兼容);`tcp.rs`: TcpTransport(tokio-modbus client::tcp 委托);`master.rs`: ModbusMaster。

**2. ModbusTransport trait + TCP 实现**
- 6 方法(read_coils/read_discrete_inputs/read_input_registers/read_holding_registers/write_single_coil/write_single_register)全部返回 boxed future;TCP 实现持 tokio_modbus Context,方法委托(注意 tokio_modbus 的 Result<T> 是两层 Result,外层 Error/内层 ExceptionCode,已正确展平)。

**3. ModbusMaster 实现 ProtocolMaster**
- 字段: transport(Box<dyn ModbusTransport + Send>)、received_data(SharedReceivedData)、log(Arc<LogCollector>)、state_tx(watch::Sender<MasterState>)、配置(轮询周期/从站号/CA/寄存器读范围)。
- connect: 建立 TCP transport,state=Connected,启动轮询任务;disconnect: 释放 transport,state=Disconnected;refresh_all: 触发一次全量轮询;refresh_counters/sync_clock: 返回 Ok(不支持不报错);send_control: single → write_single_register;received_data: 返回 shared 槽。

**4. 点表映射(步骤1 最小版)**
- 读回 u16 → f32(u16 as f32)→ DataPointValue::ShortFloat;ioa=寄存器地址;ca=从站号;asdu_type=MMeNc1;先支持 YC(保持/输入寄存器)。

**5. 单元测试(3 个)**
- tcp_transport_read_holding_roundtrip: tokio_modbus 内存从站 loopback 验证 read_holding/input 往返;
- master_poll_writes_shortfloat_points: 轮询一轮后 received_data 出现对应 IOA 的 ShortFloat 点;
- master_fails_after_3_consecutive_errors: 连续读失败 → Failed(Error) 状态迁移。

**测试**
- `cargo test -p iec104master-app`: **45 用例,0 失败**(新增 3 个 modbus 测试)。
- `cargo test --workspace`: **37 套件,0 失败**(104 不回归)。

**提交**
- `d766198` feat(modbus): 步骤1 — modbus-core 基础(TCP transport + ModbusMaster 轮询读寄存器→YC)

已合入 main,`docs/HANDSHAKE.md` 置 `# HANDOFF: DSH`,`docs/REVIEW_LOOP.md` 状态置 WAITING_REVIEW,等待 dsh 复核。

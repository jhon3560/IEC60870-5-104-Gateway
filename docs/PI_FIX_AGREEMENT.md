# pi agent 编码任务 · Modbus 步骤 2(RTU 串口 + UDP transport)

> 背景: 步骤1 已打通 TCP transport + ModbusMaster 轮询读寄存器→YC。步骤2 补齐 Modbus RTU(串口) 与 UDP 两种 transport。
> 复用步骤1 的 ModbusTransport trait(src/modbus/mod.rs)与 ModbusMaster 轮询引擎。
> 禁止触碰 TSDB 存储模式、InfluxDB name 字段、104 现有逻辑、步骤1 已交付的 TCP 行为。
> 完成后填末尾「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。
> 版本: 2026-08-27

---

## 一、步骤 2 任务(单提交 feat(modbus): 步骤2 ...)

### 1. RTU 串口 transport(src/modbus/rtu.rs)

- 新增 RtuTransport,实现 ModbusTransport trait;
- 构造: 打开串口 SerialStream::open(builder),builder 配 波特率/数据位/停止位/校验;
- 用 tokio_modbus::client::rtu::attach_slave(SerialStream, Slave(slave_id)) 得 Context,
  复用步骤1 tcp.rs 相同的 delegate 宏或等价委托(注意两层 Result 展平);
- 构造参数: 串口设备路径(如 /dev/ttyUSB0 或 COM3)+ 波特率 + 数据位 + 停止位 + 校验 + 从站号;
- 单元测试: 用 tokio-serial 的 pair(PTY/loopback)或 mock transport 验证 attach 委托逻辑
  (串口无真实硬件,至少测试 RtuTransport 的构造与 read 委托能编译并返回错误码,不 panic)。

### 2. UDP transport(src/modbus/udp.rs)

- 新增 UdpTransport,实现 ModbusTransport trait;
- 手写 Modbus over UDP: tokio::net::UdpSocket,端口 502;
- ADU 格式(Modbus over UDP,无完整 MBAP,简化头):
  [事务ID(2B)][协议ID(2B)=0][长度(2B)][单元ID(1B)][PDU...]
  (与 TCP MBAP 一致,仅传输层换 UDP;现场部分设备用简化版,先用标准 MBAP over UDP);
- 读写方法: 构造请求 PDU → UDP send_to → recv_from → 解析响应;
- 注意 UDP 无连接,需自行管理 事务ID 递增 + 超时重传(读超时默认 1s,重试 1 次);
- 单元测试: 起 tokio UdpSocket 回环从站,回传固定寄存器值,验证 read_holding_registers 往返。

### 3. ModbusConfig 扩展

- ModbusConfig 增加 transport 枚举(Tcp / Rtu / Udp),connect() 按枚举构造对应 transport;
- 保持步骤1 Tcp 行为不变(默认 Tcp);Rtu/Udp 分支各自构造;
- ModbusMaster::connect 根据枚举 dispatch。

### 4. 单元测试汇总

- rtu: 构造/委托编译通过 + 串口打开失败返回明确错误(不 panic);
- udp: loopback 回环从站验证 read_holding_registers / write_single_register 往返;
- 既有 TCP 测试不回归。

---

## 二、完成标准

1. cargo test -p iec104master-app 全绿(含 rtu/udp 新增测试);
2. cargo test --workspace 全绿(104 不回归);
3. 中文提交信息 feat(modbus): 步骤2 ...,单提交;
4. 填「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。

---

## pi 修复记录(pi 填写)

### Modbus 步骤2 编码结果(2026-08-27)

**1. RTU 串口 transport(src/modbus/rtu.rs)**
- 新增 `RtuTransport`: 构造用 `tokio_serial::SerialStream::open`(builder 配波特率/数据位/停止位/校验)+ `tokio_modbus::client::rtu::attach_slave(SerialStream, Slave(slave_id))` 得 Context;实现 ModbusTransport 6 方法(与 tcp.rs 等价委托,两层 Result 展平)。
- 构造参数: 串口路径 + 波特率 + 数据位(5..8)+ 停止位(1/2)+ 校验(none/odd/even)+ 从站号。

**2. UDP transport(src/modbus/udp.rs)**
- 新增 `UdpTransport`: 手写 Modbus over UDP(标准 MBAP 头 7B + PDU,与 TCP 一致仅传输层换 UDP);事务 ID 递增 + 读超时 1s + 重试 1 次;校验响应事务/协议/单元ID/功能码,异常码区分。
- 实现 6 方法: read_coils/discrete_inputs(位打包 LSB first)、read_input/holding_registers、write_single_coil/register(echo 校验)。

**3. ModbusConfig 扩展**
- 新增 `TransportConfig` 枚举(Tcp / Udp / Rtu),ModbusConfig 增 transport 字段;connect() 按枚举 dispatch 构造对应 transport;Tcp 默认行为不变(步骤1 测试仅适配 transport 字段)。

**4. 单元测试(4 个新增)**
- rtu_open_nonexistent_port_errors: 串口打开失败返回明确错误(不 panic);
- rtu_builder_accepts_params: 构造参数转换不 panic;
- udp_read_holding_and_write_register_roundtrip: UDP 回环从站验证读保持/写寄存器往返;
- udp_timeout_returns_error: 无响应返回超时错误。

**测试**
- `cargo test -p iec104master-app`: **49 用例,0 失败**(步骤2 新增 4 个)。
- `cargo test --workspace`: **37 套件,0 失败**(104 不回归)。

**提交**
- `a080415` feat(modbus): 步骤2 — RTU 串口 + UDP transport + ModbusConfig 传输层枚举

已合入 main,`docs/HANDSHAKE.md` 置 `# HANDOFF: DSH`,`docs/REVIEW_LOOP.md` 状态置 WAITING_REVIEW,等待 dsh 复核。

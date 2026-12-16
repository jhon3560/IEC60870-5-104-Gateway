# Modbus 主站（TCP / UDP / RTU）实现规约

> 最后更新 2026-12-15（反映 2026-12 审计修复后的实际状态）。
> 能力矩阵见 [FEATURES.md](FEATURES.md) §4；不足汇总见 [KNOWN_LIMITATIONS.md](KNOWN_LIMITATIONS.md)。

## 一、传输与选型

| 通信方式 | 实现 | 说明 |
|---|---|---|
| Modbus TCP | 自实现成帧（`modbus/tcp.rs`）走 tokio TcpStream；读/写功能码 01/02/03/04/05/06/10 | 端口 502 |
| Modbus UDP | 自实现（`modbus/udp.rs`），**校验 MBAP 长度**后交付 | 端口 502 |
| Modbus RTU | **自实现成帧 + CRC-16/MODBUS**（`modbus/rtu.rs`），经 `tokio-serial` 打开串口 | 见 §三 |

统一 `ModbusTransport` trait（`read_bits / read_registers / write_coil / write_register / write_registers`），
业务层（轮询/映射/写）不感知底层。**不再用 tokio-modbus 的 `attach_slave`**：它把 slave id 焊死在
Context 里，无法让多条链路共享同一串口。

## 二、点表映射

| Modbus 区（`modbus_area`） | 功能码 | 映射 category | 语义 |
|---|---|---|---|
| `coil` 线圈 | 01 / 05,15 | YX | SinglePoint(bool) |
| `discrete` 离散输入 | 02 | YX | SinglePoint(bool) |
| `input_reg` 输入寄存器 | 04 | YC | 按 `modbus_data_type`（u16/i16/u32/i32/f32） |
| `holding_reg` 保持寄存器 | 03 / 06,16 | YC 或 KWH | 同上；KWH 走 IntegratedTotal |

- 地址：`Point.point_id` 作寄存器/线圈地址（0..65535），区由 `modbus_area` 区分；
- 数据类型：`modbus_data_type` + `modbus_byte_order`（`big` / `little` / `word_swap`）；
- 空 `modbus_area` = 非 Modbus 点（兼容 104 点表）。

## 三、RTU 串口：进程级共享总线（2026-12 B4）

同一台机上的多条 RTU 链路可能共用一条 RS-485 总线（不同 slave id）。旧实现每条链路各自 open 串口 →
并发写同一串口时帧被撕裂。现行设计：

- **注册表**（`OnceLock<Mutex<HashMap<String, Weak<RtuBus>>>>`）按 **路径 + 波特率 + 数据位 + 停止位 + 校验**
  复用同一个 `RtuBus`（`tokio::sync::Mutex<Box<dyn RtuPort>>`，`Key` 不含 slave id）；
- 每条链路自己的 `RtuTransport { bus, slave_id }`：**一次事务（发请求+收响应）独占总线**；
- 事务收尾：发前先排空 2ms 内的陈旧字节、写请求、读 slave+fc 头、按 `RespKind` 读体、
  **异常响应（fc|0x80）单独报错**、**CRC-16 校验**、1s 超时；
- FC 05/06/10 校验回显；读数量上限与 TCP 一致（≤2000 位 / ≤125 寄存器）。

## 四、轮询与批量读（B1/B2/B5）

- 轮询周期默认 1s；每周期把同区连续地址合并成批量读；
- **分块上限**：读寄存器 ≤ **125** 个/次；读位 ≤ **2000** 个/次；写多寄存器 ≤ **123** 个/次；
- 地址算术用 **u32** + 范围校验（不再 i32 溢出）；
- **transport 锁只在单次请求期间持有**（不再整轮 poll 持锁）→ 遥控命令可插队，最多等一个请求；
- 读回值 → `DataPoint`（ioa = 寄存器地址）→ `received_data.insert(ca, dp)` → 下游增量拉取/工程化/SOE 同路径；
- 读失败记 quality=invalid，链路不立刻断；状态机复用 `Stopped/Connecting/Online/Degraded/Failed`。

## 五、写命令（遥控）

`ProtocolMaster::send_control(kind, ioa, value, select, qu, ca)`：
- `single` → 线圈 FC05 或保持寄存器 FC06（按点的 `modbus_area`）；
- `setpoint` → 单寄存器 FC06 / 多寄存器 FC16（按数据类型宽度）；
- **Modbus 无 SBO**：`select` 参数忽略；写后校验回显。

## 六、明确不支持

- Modbus **ASCII**；
- 网关自身作为 Modbus **从站**（北向只有时序库 / MQTT / REST+WS）；
- 跨进程共享同一串口（同一进程内可共享，多进程需外部串口服务器）；
- 时钟同步 / 累计量召唤语义（`sync_clock`/`refresh_counters` 返回"不支持"或空操作）。

## 七、已修缺陷（2026-12）

| 编号 | 问题 | 修法 |
|---|---|---|
| B1 | 单次读数量无上限 | 分块 125/2000 |
| B2 | 地址算术 i32 溢出 | u32 + 范围校验 |
| B3 | UDP 不校验 MBAP；写多寄存器数量不校验 | 校验 MBAP；1..=123 |
| B4 | RTU 无进程级互斥 | 共享总线 + 每事务独占 |
| B5 | 轮询与遥控共用整轮锁 | 单次请求锁 |

## 八、测试

`modbus::rtu` 7 例（CRC 向量、读寄存器/线圈、写回显、从站号不符超时、共享总线事务串行、总线 key）、
`modbus::master` 30 例（含分块写、地址边界、UDP MBAP）。

## 九、2026-12 全盘复审计修复与兼容边界

- **TCP 传输重写为自实现 MBAP**（不再用 tokio-modbus 客户端）：事务号递增；每请求统一 **2s 响应超时**（TCP 建连 10s）；协议号必须 0、MBAP 长度 2..=254；**容忍**非标网关的错事务号/错 Unit ID（顺序请求-应答，仅 debug 日志）、TCP 分片/粘包/额外字节；**严格拒绝**异常码（01/02/03/04…）、短响应、错功能码、非法 MBAP、FC05/06/10 写回显不符。
- **按区/块容错**：单区或分块失败不再丢弃整轮；好区照常入库、失败点保留旧值并标质量 IV、部分失败不判死链；仅当整轮无任何成功读取时计数，连续失败仍按原策略转 Error。
- **RTU**：失败事务后增加 250ms 静默排空，防止迟到应答被下一事务误认（串点）；共享总线/回显/CRC 逻辑保持。
- **写命令**：IOA 超 u16 或双寄存器跨 65535 直接拒绝（不再截断写错寄存器）。
- **已知边界**：UDP 写回显/非标 tx=0/广播未覆盖；RTU 广播未支持；响应/连接超时当前固定 2s/10s 未暴露 UI；非标网关若乱序/并发应答不适用（本驱动为顺序单请求）。
- 测试：`crates/iec104master-app/tests/audit_legacy_modbus.rs`、`audit_probe_modbus_tcp_stall.rs`（半开从站→2s 超时/3 次 Error/遥控不挂死）与既有 Modbus lib 测试。

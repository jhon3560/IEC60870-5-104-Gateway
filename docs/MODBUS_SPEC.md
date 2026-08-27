# Modbus 协议实现规约(主站)

> 目标: 在阶段0 ProtocolMaster trait 基础上,新增 Modbus 主站驱动,支持三种通信方式:
> Modbus TCP、Modbus UDP、Modbus RTU(串口)。点表映射进 YX/YC/SOE/KWH 四类,
> 复用现有数据工程化/主备仲裁/SOE/TSDB 链路。
> 版本: 2026-08-27

---

## 一、技术选型

| 通信方式 | 库 | 说明 |
|---|---|---|
| Modbus TCP | tokio-modbus 0.17 feature tcp | client::tcp::connect(addr) 返回 Context |
| Modbus RTU 串口 | tokio-modbus 0.17 feature rtu + tokio-serial 5.5 | client::rtu::attach_slave(serial_stream, Slave(slave_id)) |
| Modbus UDP | 手写(tokio::net::UdpSocket) | tokio-modbus 无 UDP;Modbus over UDP 端口 502 |

- tokio-modbus 客户端方法(统一经 Context):
  read_coils / read_discrete_inputs / read_input_registers / read_holding_registers /
  write_single_coil / write_single_register / write_multiple_coils / write_multiple_registers。
- 三种方式封装成统一 trait ModbusTransport(connect/read/write),业务层(轮询引擎 + 点表映射)不感知底层。

---

## 二、点表映射(Modbus → 四类)

| Modbus 区 | 功能码(读/写) | 映射 category | DataPoint 语义 |
|---|---|---|---|
| 线圈 Coil | 01 / 05,15 | YX(遥信) | SinglePoint(bool) |
| 离散输入 Discrete Input | 02 | YX(遥信) | SinglePoint(bool) |
| 输入寄存器 Input Register | 04 | YC(遥测) | ShortFloat 或 Scaled(按数据类型) |
| 保持寄存器 Holding Register | 03 / 06,16 | YC(遥测) 或 KWH(累计量) | ShortFloat / Scaled / IntegratedTotal |

- 地址编码: 复用 Point.point_id(i32) 作为 Modbus 寄存器地址(0..65535),
  但需区分区(coil/discrete/input_reg/holding_reg)——新增 modbus_area 字段(语义清晰)。
- 数据类型: 新增 modbus_data_type 字段(u16/i16/u32/i32/f32 + 字节序),
  因为 16 位一个字,32 位/浮点需 2 个字,字节序(大端/小端/字交换)现场差异大,必须可配。

### schema 扩展(v9→v10 幂等迁移)
points 表新增列(带默认值,兼容存量 104 点表):
- modbus_area TEXT NOT NULL DEFAULT ''(空=非 Modbus;取值 coil/discrete/input_reg/holding_reg)
- modbus_data_type TEXT NOT NULL DEFAULT ''(空=非 Modbus;取值 u16/i16/u32/i32/f32 等)
- modbus_byte_order TEXT NOT NULL DEFAULT 'big'(big/little/word_swap)

---

## 三、轮询引擎(关键设计)

Modbus 是主从轮询协议,没有 104 的主动上送,驱动必须自带轮询:
1. 连接成功后启动轮询循环,周期可配置(默认 1s);
2. 每次轮询按点表把同区连续地址合并成批量读,减少往返;
3. 读回值映射成 DataPoint(ioa=寄存器地址, asdu_type 按 category 选 MSpNa1/MMeNc1/MItNa1)
   → received_data.insert(ca, dp),让下游增量拉取/工程化/SOE 自动工作;
4. 变位检测: 比较新旧 SinglePoint 值,翻转时写入 SOE 归档(与 104 变位事件同路径);
5. 读失败: 标记 quality=invalid,链路不立刻断,连续 3 次失败才判 Failed 触发重连。

---

## 四、遥控/写命令

复用 ProtocolMaster::send_control(kind, ioa, value, select, qu, ca):
- single → write_single_coil(线圈区) 或 write_single_register(保持寄存器区,按 area 决定);
- setpoint → write_single_register / write_multiple_registers;
- Modbus 无 Select-Before-Operate,忽略 select 参数(或对保持寄存器写做读回校验)。

---

## 五、协议状态机 & 可靠性

- LinkState 复用 Stopped/Connecting/Online/Degraded/Failed;
- Modbus 无 STARTDT/测试帧,连接即 Online;连续读失败判 Failed,退避重连(复用 T0);
- 无时钟同步/累计量召唤语义 → sync_clock/refresh_counters 对 Modbus 返回 Ok(()) 或明确不支持;
- refresh_all = 立即触发一次全量轮询。

---

## 六、交付与验收

1. modbus-core 新 crate(或 iec104master-app 内模块):
   - ModbusTransport trait + TCP/UDP/RTU 三实现;
   - ModbusMaster 实现 ProtocolMaster(复用 received_data + LogCollector);
   - 轮询引擎 + 点表映射 + 变位 SOE + 遥控;
2. link_supervisor 增加 modbus_tcp/modbus_udp/modbus_rtu 三个 protocol 分支;
3. 前端链路表单 protocol 下拉启用 modbus 三选项,按 protocol 动态显示字段;
4. 点表编辑按 modbus 点显示 area/数据类型/字节序字段;
5. 端到端测试: 模拟 Modbus 从站(TCP/RTU)验证读线圈/寄存器、写线圈/寄存器、变位 SOE;
6. cargo test --workspace + 前端 vue-tsc + npm test 全绿。

---

## 七、分步实施(每步一个 pi 提交 + dsh 审计)

- 步骤 1: modbus-core 基础(TCP transport + ModbusMaster 骨架 + ProtocolMaster impl + 轮询读寄存器→YC)→ 单元测试。
- 步骤 2: RTU 串口 transport(tokio-serial)+ UDP transport → 单元测试(loopback)。
- 步骤 3: 点表映射完善(四区 + 数据类型 + 字节序 + schema v9→v10 + 变位 SOE)。
- 步骤 4: 遥控写命令(write_single_coil/register, read-back 校验)。
- 步骤 5: link_supervisor 接入三 protocol 分支 + 前端表单/点表 UI + 端到端。
- 步骤 6: dsh 视觉审查(用 deepseek-v4-flash-vision-exp 看页面)+ 收尾。

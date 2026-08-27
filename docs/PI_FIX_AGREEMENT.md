# pi agent 编码任务 · Modbus 步骤 4(遥控写命令 + read-back 校验)

> 背景: 步骤1-3 已交付三种 transport + 点表四区映射 + 数据类型/字节序。步骤4 补齐遥控写命令。
> 复用 ProtocolMaster::send_control(kind, ioa, value, select, qu, ca) 语义。
> 禁止触碰 TSDB 存储模式、InfluxDB name 字段、104 逻辑、步骤1-3 已交付行为。
> 完成后填末尾「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。
> 版本: 2026-08-27

---

## 一、步骤 4 任务(单提交 feat(modbus): 步骤4 ...)

### 1. send_control 完善(当前仅 single→write_single_register)

按点表 area + category 决定写目标,支持:
- single(YX/线圈):
  - area=coil → write_single_coil(value != 0);
  - area=holding_reg → write_single_register(value 编码为 u16);
- double/step(如果点表是 double/step 语义,按 holding_reg 写 0..3 值);
- setpoint(YC,area=holding_reg)→ write_single_register(按 data_type 编码 u16);
- 其它 kind → 明确返回「Modbus 不支持该命令类型」错误。

### 2. read-back 校验

写 holding_reg 后立即 read_holding_registers(addr,1) 读回,
与写入值比对,不一致返回「写回校验失败」错误(Modbus 无 SbO 确认,用读回兜底)。

### 3. 值编码(逆向 decode_num)

- 写单寄存器(u16/i16): value 截断为 u16;
- 写双寄存器(u32/i32/f32): 按 byte_order 拆成两字(复用步骤3 的 regs_to_u32 逆运算);
- write_multiple_registers 用于双寄存器写入(保持寄存器区)。

### 4. 单元测试

- 写线圈: write_single_coil 后从站线圈翻转 + read_coils 读回一致;
- 写保持寄存器: write_single_register + read_holding_registers 读回一致;
- 读回不一致 → 返回「写回校验失败」;
- 双寄存器 f32 写入: 按 byte_order 拆字正确。

---

## 二、完成标准

1. cargo test -p iec104master-app 全绿(含写命令/读回校验测试);
2. cargo test --workspace 全绿(104 不回归);
3. 中文提交信息 feat(modbus): 步骤4 ...,单提交;
4. 填「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。

---

## pi 修复记录(pi 填写)

### Modbus 步骤4 编码结果(2026-08-27)

**1. send_control 完善**
- 按点表 area+category 决定写目标: single → coil 写 write_single_coil / holding_reg 写 write_single_register;double/step → holding_reg 写 0..3;setpoint → holding_reg 单/双寄存器写入;其它 kind 明确返回「Modbus 不支持命令类型」。

**2. read-back 校验**
- 写 holding_reg 后立即 read_holding_registers 读回比对,不一致返回「写回校验失败」(Modbus 无 SbO 确认,读回兜底)。

**3. 值编码(逆向 decode_num)**
- u16/i16 单寄存器截断;u32/i32/f32 双寄存器按 byte_order 拆字(big 高字在前,little/word_swap 低字在前),经 write_multiple_registers 写入(ModbusTransport 新增该方法,TCP/RTU 委托、UDP 手写功能码 0x10)。

**4. 单元测试(5 个新增)**
- 双寄存器拆字字节序、写线圈翻转+读回一致、写保持寄存器+读回一致、读回不一致报错、setpoint f32 双寄存器写入。

**测试**
- `cargo test -p iec104master-app`: **58 用例,0 失败**。
- `cargo test --workspace`: **37 套件,0 失败**(104 不回归)。

**提交**
- `060fa67` feat(modbus): 步骤4 — 遥控写命令按点表 area 分派 + read-back 校验 + 双寄存器拆字

已合入 main,`docs/HANDSHAKE.md` 置 `# HANDOFF: DSH`,`docs/REVIEW_LOOP.md` 状态置 WAITING_REVIEW,等待 dsh 复核。

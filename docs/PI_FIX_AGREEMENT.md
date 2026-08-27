# pi agent 编码任务 · IEC102 步骤 2(从站模拟器,补闭环可演示)

> 背景: IEC102 主站(步骤1)已交付并审计通过(复用104APCI + 累计量ASDU,端到端验证通过)。
> 步骤2 补 102 从站模拟器,使 scada_demo 能起 102 从站,演示环境可完整演示 102 采集闭环。
> 复用步骤1 已交付的 iec102 编解码(crates/iec104sim-core/src/iec102.rs)。
> 禁止触碰 TSDB 存储模式、InfluxDB name 字段、104/Modbus 已交付逻辑。
> 完成后填末尾「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。
> 版本: 2026-08-27

---

## 一、步骤 2 任务(单提交 feat(iec102): 步骤2 ...)

### 1. IEC102 从站模拟器(crates/iec104sim-core 内,复用 104 从站 APCI)

- 新增 102 从站: 复用 104 SlaveServer 的 APCI 层(STARTDT/序号/定时器/粘包拆包),
  仅 ASDU 层改为 102 累计量语义;
- 收到 C_CI_NA_2(104)召唤 → 回送 M_IT_TA_2(2)计费累计量;
- 收到 C_CI_NI_2(112)召唤 → 回送 M_IT_TG_2(8)运行累计量;
- 累计量值可配(模拟若干 RRI 地址的电能量,如 RRI=258 值=12345);
- 或更简: 在 scada_demo 新增 `scada_demo slave102 [port]` 子命令,起 102 从站。

### 2. scada_demo 接入

- scada_demo.rs 新增 slave102 子命令(起 102 从站,监听 127.0.0.1:2405 或可配端口);
- seed 增加 102 演示配置(可选: 建一个 102 链路的站 + KWH 点表)。

### 3. 端到端测试

- Iec102Master 连 102 从站 → refresh_all(C_CI_NA_2) → 收到 M_IT_TA_2 累计量 → KWH 点;
- 复用步骤1 的 iec102_master.rs 测试,改为连真实 102 从站模拟器;
- 104/Modbus 不回归。

---

## 二、完成标准

1. cargo test -p iec104sim-core 全绿(102 从站编解码);
2. cargo test -p iec104master-app 全绿(102 主从端到端);
3. cargo test --workspace 全绿(104/Modbus/IEC102 主站不回归);
4. 中文提交信息 feat(iec102): 步骤2 ...,单提交;
5. 填「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。

---

## pi 修复记录(pi 填写)

> 2026-08-27 · 单提交 `feat(iec102): 步骤2 从站模拟器(补闭环可演示)`

### 1. IEC102 从站模拟器(iec104sim-core/src/iec102_slave.rs)

- 新增 `Iec102SlaveServer` + `Iec102SlaveConfig`(绑定地址/端口/公共地址)。
- 复用步骤1 的 `iec102` 编解码(`encode_iec102_frame` / `decode_iec102_frame`)与 104 的 APCI 帧语义(0x68 起始 / I-S-U 帧 / N(S)-N(R) 序号 / STARTDT-STOPDT 握手 / 粘包拆包),仅 ASDU 层按 102 累计量语义。
- 行为:
  - 收到 `C_CI_NA_2`(104)召唤 → 回送 `M_IT_TA_2`(2)计费累计量;
  - 收到 `C_CI_NI_2`(112)召唤 → 回送 `M_IT_TG_2`(8)运行累计量;
  - 累计量值可配置(`add_billing_counter` / `add_runtime_counter`),默认计费 RRI=258 值=12345、运行 RRI=258 值=5678;处理 STARTDT/STOPDT/TESTFR U 帧与 S 帧。
- 单元测试(ie c104sim-core):`slave_answers_billing_summons_with_m_it_ta_2`、`slave_answers_runtime_summons_with_m_it_tg_2`。

### 2. scada_demo 接入

- `scada_demo` 新增 `slave102 [port]`(默认 2405)子命令,起 102 从站模拟器(127.0.0.1, CA=1,含计费×2 + 运行×1 演示累计量点)。

### 3. 端到端测试(iec104master-app/tests/iec102_master.rs)

- 将步骤1 的内联伪从站改为连**真实** `Iec102SlaveServer`:
  - `refresh_all(C_CI_NA_2)` → 从站回 `M_IT_TA_2` 计费累计量 → `received_data` 出现 KWH 点(258=12345);
  - `refresh_counters(C_CI_NI_2)` → 从站回 `M_IT_TG_2` 运行累计量 → 收到 KWH 点(258=5678)。
- 保留 `handle_apdu` 纯解码用例。

### 4. 测试结果

- `cargo test -p iec104sim-core`:全绿(含 2 个从站编解码用例;步骤1 的 iec102 编解码、104/Modbus 不回归)。
- `cargo test -p iec104master-app`:全绿(含 `iec102_master` 主从端到端 2 条)。
- `cargo test --workspace`:全绿,0 失败(104/Modbus/IEC102 主站不回归)。

### 5. 完成标准核对

1. ✅ `cargo test -p iec104sim-core` 全绿(102 从站编解码);
2. ✅ `cargo test -p iec104master-app` 全绿(102 主从端到端);
3. ✅ `cargo test --workspace` 全绿(104/Modbus/IEC102 主站不回归);
4. ✅ 中文提交信息 `feat(iec102): 步骤2 ...` 单提交;
5. ✅ 填本修复记录,`docs/HANDSHAKE.md` 改为 `# HANDOFF: DSH`,`docs/REVIEW_LOOP.md` `# STATUS` 置 `WAITING_REVIEW`。

### 备注

- 已修复上一轮遗留 `read_to_end` keep-alive 阻塞:从站不关连接,测试读取改为按 0x68+长度字段定帧(`read_apdu`)逐帧读取,不再整流读到 EOF。
- 步骤2 从站仅做召唤应答与累计量回送;K-W 窗口/定时器硬化与 102 从站多点表/链路参数持久化为后续步骤。

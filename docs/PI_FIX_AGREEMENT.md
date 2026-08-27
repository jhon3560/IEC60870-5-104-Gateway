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

(待 pi 填写)

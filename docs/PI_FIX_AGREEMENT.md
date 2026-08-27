# pi agent 编码任务 · IEC102 步骤 1(复用 104 APCI + 电能量累计量 ASDU)

> 背景: Modbus(TCP/UDP/RTU)已全部交付。现实现 IEC 60870-5-102(电能累计量传输)。
> 关键认识: IEC102 与 IEC104 的**链路层 APCI 完全一致**(STARTDT/序号/K-W窗口/T0-T3/粘包拆包),
> 区别仅在 ASDU 层: 102 用累计量类型 M_IT_*_2(类型2-13)与召唤命令 C_CI_*_2(类型104-115),104 用 M_IT_NA_1(15)。
> 复用阶段0 ProtocolMaster trait + 104 已打好的 APCI 传输层,只新增 102 的 ASDU 语义。
> 点表映射: 102 是电能累计量,全部映射进 KWH 类。禁止触碰 TSDB 存储模式与 InfluxDB name 字段。
> 完成后填末尾「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。
> 版本: 2026-08-27

---

## 一、IEC102 协议要点(已核实 Beckhoff 文档)

### 监控方向(从站→主站)累计量类型
| 类型 | 名称 | 含义 |
|---|---|---|
| 1 | M_SP_TA_2 | 单点信息带时标 |
| 2 | M_IT_TA_2 | 计费累计量 4字节 |
| 3 | M_IT_TB_2 | 计费累计量 3字节 |
| 4 | M_IT_TC_2 | 计费累计量 2字节 |
| 5-7 | M_IT_TD/TE/TF_2 | 周期复算计费累计量 4/3/2字节 |
| 8-10 | M_IT_TG/TH/TI_2 | 运行累计量 4/3/2字节 |
| 11-13 | M_IT_TK/TL/TM_2 | 周期复算运行累计量 4/3/2字节 |
| 70 | M_EI_NA_2 | 初始化结束 |

### 控制方向(主站→从站)召唤命令
| 类型 | 名称 | 含义 |
|---|---|---|
| 100 | C_RD_NA_2 | 读制造商产品规格 |
| 104 | C_CI_NA_2 | 读最老积分周期计费累计量 |
| 106 | C_CI_NC_2 | 读指定过去积分周期计费累计量 |
| 112 | C_CI_NI_2 | 读最老积分周期运行累计量 |

**要点**: 102 的电能累计量按「积分周期」(如 15 分钟)组织,主站下发 C_CI_* 召唤,从站回传 M_IT_* 累计量。

---

## 二、实现方案(复用 104 APCI,新增 102 ASDU)

### 1. 新增 102 ASDU 类型枚举 + 帧编解码(crates/iec104sim-core 内)

- 新增 AsduTypeId 变体或独立 Iec102TypeId 枚举(建议独立,避免污染 104):
  - M_IT_TA_2(2)/M_IT_TB_2(3)/M_IT_TC_2(4) 计费累计量(4/3/2字节)
  - M_IT_TD_2~M_IT_TF_2(5-7) 周期复算计费累计量
  - M_IT_TG_2~M_IT_TI_2(8-10) 运行累计量
  - M_IT_TK_2~M_IT_TM_2(11-13) 周期复算运行累计量
  - M_EI_NA_2(70) 初始化结束
  - C_RD_NA_2(100)、C_CI_NA_2(104)~C_CI_NM_2(115) 召唤命令
- 累计量信息对象结构: 地址(RII,Record Identification)+ 累计值(4/3/2字节二进制)+ 标志(进/序列/调整)+ CP56 时标
- 帧编解码: 复用 104 的 APDU 组装(0x68+LEN+控制域),仅 ASDU 体按 102 布局

### 2. Iec102Master 实现 ProtocolMaster(iec104master-app 内,复用 104 APCI)

- 复用 104 的 MasterConnection 作为底层 APCI 传输(或直接复用其 send_frame/序号/定时器逻辑);
- 实现 ProtocolMaster trait:
  - connect/disconnect: 复用 104 APCI(STARTDT 等);
  - refresh_all: 下发 C_CI_NA_2(读最老积分周期计费累计量);
  - refresh_counters: 下发 C_CI_NI_2(运行累计量);
  - received_data: 累计量解析后映射 DataPoint(ioa=累计量地址, MItNa1/IntegratedTotal, KWH 类);
  - sync_clock/send_control: 102 无遥控,返回不支持;
- 点表: 102 链路只接受 KWH 类点,映射累计量地址。

### 3. link_supervisor 接入 iec102 分支

- scada_runtime.rs 的 protocol match 增加 iec102 分支,构造 Iec102Master;
- 前端链路表单协议下拉启用 iec102(去掉 disabled);

### 4. 单元/端到端测试

- 102 ASDU 编解码: M_IT_TA_2 4字节累计量往返;
- Iec102Master: 下发 C_CI_NA_2 召唤 → 从站回累计量 → received_data 出现 KWH 点;
- 端到端: 102 从站 + Iec102Master 连接 + 累计量采集;
- 104 不回归。

---

## 三、完成标准

1. cargo test -p iec104sim-core 全绿(102 ASDU 编解码测试);
2. cargo test -p iec104master-app 全绿(Iec102Master + link_supervisor 分支测试);
3. cargo test --workspace 全绿(104/Modbus 不回归);
4. 前端 vue-tsc 全绿(若动前端);
5. 中文提交信息 feat(iec102): 步骤1 ...,单提交;
6. 填「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。

---

## pi 修复记录(pi 填写)

> 2026-08-27 · 单提交 `feat(iec102): 步骤1 复用104 APCI + 电能量累计量 ASDU`

### 1. 新增 IEC102 ASDU 层(iec104sim-core/src/iec102.rs)

- 新增独立 `Iec102TypeId` 枚举:累计量 `M_IT_*_2`(类型 2..=13,含计费/周期复算计费/运行/周期复算运行,字节宽 4/3/2)、`M_EI_NA_2`(70)、召唤命令 `C_RD_NA_2`(100)、`C_CI_*_2`(104..=115)。
- 累计量信息对象 `AccumulatedQuantity`(地址 `rri` + 4/3/2 字节累计值 + `IV/CY/CA` 标志 + `CP56Time2a` 时标)。
- `encode_iec102_frame` / `decode_iec102_frame` 纯函数编解码 APDU(0x68 + 控制域 + ASDU),复用 `asdu_encode::encode_cp56time2a` 与 `decode::decode_cp56time2a`。不触碰 104 ASDU、TSDB 存储模式与 InfluxDB name 字段。
- 单元测试:`M_IT_TA_2` 4 字节往返、`M_IT_TB_2` 3 字节值(含 CY/CA/序号)、`C_CI_NA_2` 命令往返、`M_EI_NA_2` 无对象、非 I 帧拒绝。

### 2. Iec102Master(iec104master-app/src/iec102/)

- 实现 `ProtocolMaster`;复用 IEC104 的 APCI 传输(0x68 封装 / I/S/U 帧 / SSN-RSN / STARTDT / `ProtocolState` 时标)。
- `refresh_all` → `C_CI_NA_2`(读最老积分周期计费累计量);`refresh_counters` → `C_CI_NI_2`(读最老积分周期运行累计量)。
- 累计量解析映射 `DataPoint`:`ioa` = RRI,`asdu_type` = `MItNa1`,`value` = `IntegratedTotal{value, carry=cy, sequence, adjusted=ca_adj}`,quality 由 `iv` 决定,KWH 类。
- `sync_clock` / `send_control` 返回“不支持”。
- 后台收包循环 0x68 粘包拆包 + STARTDT CON / TESTFR 应答 + I 帧累计量入库。

### 3. link_supervisor 接入 + 前端

- `scada_runtime.rs` 的 protocol match 增加 `"iec102"` 分支构造 `Iec102Master`(复用链路参数 t0/t1/t2/t3/k/w)。
- 前端 `ConfigManager.vue` 链路表单协议下拉启用 `iec102`(去掉 disabled、改名 “IEC 102”),公共地址 CA 字段对 iec102 同样显示。

### 4. 测试结果

- `cargo test -p iec104sim-core`:全绿(含 5 个 iec102 ASDU 编解码用例;104/Modbus 不回归)。
- `cargo test -p iec104master-app`:全绿(含 `iec102_master` 集成测试 2 条 + `e2e_iec102_link_summon_kwh_snapshot` 端到端)。
- `cargo test --workspace`:全绿,0 失败。
- `cd master-frontend && npx vue-tsc -b`:通过(exit 0)。

### 5. 完成标准核对

1. ✅ `cargo test -p iec104sim-core` 全绿;
2. ✅ `cargo test -p iec104master-app` 全绿;
3. ✅ `cargo test --workspace` 全绿(104/Modbus 不回归);
4. ✅ 前端 vue-tsc 全绿;
5. ✅ 中文提交信息 `feat(iec102): ...` 单提交;
6. ✅ 填本修复记录,并把 `docs/HANDSHAKE.md` 改为 `# HANDOFF: DSH`,`docs/REVIEW_LOOP.md` `# STATUS` 置 `WAITING_REVIEW`。

### 备注

- 步骤1 仅覆盖主站侧累计量采集与 KWH 点映射;102 从站模拟器、完整 K-W 窗口/定时器硬化(TESTFR 心跳即链路保活)为后续步骤。
- IEC102 累计量对象按“记录地址 RRI(2 字节)+ 累计值(小端 4/3/2)+ 标志字节 + CP56Time2a”布局编解码,自洽往返测试通过。

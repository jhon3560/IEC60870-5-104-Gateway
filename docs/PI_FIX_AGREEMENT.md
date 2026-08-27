# pi agent 编码任务 · OPC UA 步骤 1(南向采集: 复用 rust-opcua)

> 背景: 复用 opcua 0.12(locka99/rust-opcua)接入 OPC UA 南向采集,见 docs/OPCUA_MQTT_SPEC.md。
> 关键约束: opcua 0.12 是同步阻塞 API(Session::read 阻塞当前线程),不能直接放 tokio async;
> 用独立线程跑 OPC UA 会话 + tokio mpsc channel 桥接数据到网关 received_data。
> 复用阶段0 ProtocolMaster trait + 点表映射 YX/YC/SOE/KWH 四类。
> 不触碰 TSDB 存储模式与 InfluxDB name 字段。
> 完成后填末尾「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。
> 版本: 2026-08-27

---

## 一、步骤 1 任务(单提交 feat(opcua): 步骤1 ...)

### 1. 依赖

- crates/iec104master-app/Cargo.toml 加 opcua = { version = "0.12", features = ["client", "server"] };
- server feature 供测试内嵌 OPC UA server 用。

### 2. OpcUaMaster 实现 ProtocolMaster(crates/iec104master-app/src/opcua/)

- 结构: config(endpoint url、认证、点表 Vec<Point>)、received_data(SharedReceivedData)、
  state_tx(watch::Sender<MasterState>)、stop_flag、后台线程句柄、mpsc channel;
- connect: spawn_blocking 建立 ClientBuilder → Client → new_session(匿名/用户名密码)→ 起后台轮询线程;
- 后台轮询线程(同步): 循环 read 点表每个 nodeId → 值 → mpsc::Sender 发回 → 网关线程写 received_data;
- 桥接线程(tokio): 从 mpsc::Receiver 收值,映射 DataPoint(ioa=point_id, MSpNa1/MMeNc1/MItNa1, YX/YC/KWH)→ received_data.insert;
- refresh_all: 触发一次全量 read(经 channel 通知后台线程立即轮询一轮);
- refresh_counters/sync_clock: 返回 Ok(())(OPC UA 无对应,或 refresh_counters 也触发 read);
- send_control: 步骤1 先返回「不支持」(步骤2 再实现 Write);
- disconnect: 停后台线程 + 断开 session + state=Disconnected;

### 3. 点表映射

- OPC UA nodeId → point_id: 步骤1 用数值 nodeId(NumericNodeId)与 point_id 对应;
- 值类型映射: 布尔→SinglePoint(YX), 数值(f64/i32)→ShortFloat(YC), 整型累计→IntegratedTotal(KWH);
- DataValue.value 需处理 Variant 枚举(参考 opcua crate 的 Variant 类型)。

### 4. link_supervisor + 前端

- scada_runtime.rs protocol match 增加 "opcua" 分支构造 OpcUaMaster;
- 前端链路表单协议下拉启用 opcua(端点 URL + 安全策略可选);

### 5. 单元/集成测试

- 用 opcua 0.12 server feature 起内嵌 server(ServerBuilder::new_sample),设几个变量节点;
- OpcUaMaster connect → 轮询 → received_data 出现对应 point 值;
- 验证布尔/数值/累计量三种映射;
- 104/102/Modbus 不回归。

---

## 二、完成标准

1. cargo test -p iec104master-app 全绿(OPC UA 轮询读值测试);
2. cargo test --workspace 全绿(104/102/Modbus 不回归);
3. 前端 vue-tsc 全绿(若动前端);
4. 中文提交信息 feat(opcua): 步骤1 ...,单提交;
5. 填「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。

---

## pi 修复记录(pi 填写)

### 2026-08-27 OPC UA 步骤1(南向采集,复用 rust-opcua)完成

**交付**: 单提交 `feat(opcua): 步骤1 南向采集(复用 rust-opcua,轮询读值→received_data)`,已合入 main。

**实现**:
- `crates/iec104master-app/src/opcua/mod.rs`:`OpcUaMaster` 实现 `ProtocolMaster`。
  - `connect`: `spawn_blocking` 建 `ClientBuilder→Client→Session`(安全策略 None,匿名/用户名密码),30s 连接超时;
    会话常驻独立线程(`Session::run` 阻塞运行,retry_limit=0,重连交给 supervisor);
  - 后台轮询线程(同步): 周期 `read` 点表数值 nodeId(`NodeId::new(2, point_id)`)→ tokio mpsc channel;
  - 桥接线程(tokio): 收值映射 `DataPoint`(ioa=point_id; YX→MSpNa1、SOE→MSpTb1、YC→MMeNc1、KWH→MItNa1,
    值类型回退: 布尔→SinglePoint、整型→IntegratedTotal、浮点→ShortFloat)→ `received_data.insert`;
  - `refresh_all`/`refresh_counters`: 经 std channel 通知后台线程立即再读一轮;`sync_clock` 返回 Ok(());
    `send_control`: 步骤1 返回「不支持」(步骤2 再实现 Write);`disconnect`: 主动断 session + 停线程 + 置 Disconnected。
- `scada_runtime.rs` link_supervisor protocol match 增加 `"opcua"` 分支(端点 URL = `opc.tcp://{ip}:{port}`,
  匿名认证,点表快照,CA=common_addr);`lib.rs` 注册 `pub mod opcua`。
- 前端: `ConfigManager.vue` 协议下拉启用 OPC UA + 端点提示;`api/scada.ts` 注释更新。

**测试**:
- 内嵌 opcua server(`ServerBuilder::new_sample`,ns=2 变量 100=布尔/200=浮点/300=整型)→
  `OpcUaMaster` connect → 轮询 → received_data 出现 YX/YC/KWH 三映射点(端到端);
- `map_reading_categories` 单测覆盖三种映射与失败回退;
- `cargo test -p iec104master-app` 63 项全绿;`cargo test --workspace` 全绿(104/102/Modbus 不回归);
- 前端 `vue-tsc -b` 全绿。

**备注**:
- 安全策略固定 None(步骤1);用户名密码认证已在 `OpcUaConfig` 预留(username/password),链路配置未暴露字段;
- workspace 全绿过程曾遇 `iec104sim-core/tests/command_deactivation.rs` 单测偶发 `addr_in_use`(free_port 竞态,
  预存问题与本次改动无关,隔离重跑与整轮重跑均绿)。

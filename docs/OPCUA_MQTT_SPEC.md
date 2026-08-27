# OPC UA / MQTT 复用开源库接入规约

> 目标: 复用 rust-opcua(opcua 0.12)接入 OPC UA 南向采集 + rumqttc 0.25 接入 MQTT 北向输出。
> 复用阶段0 ProtocolMaster trait,点表映射进 YX/YC/SOE/KWH 四类。
> 不触碰 TSDB 存储模式与 InfluxDB name 字段(存储评估另议)。
> 版本: 2026-08-27

---

## 一、库选型(已核实)

| 协议 | 库 | 版本 | 许可证 | API 风格 |
|---|---|---|---|---|
| OPC UA | opcua (rust-opcua, locka99) | 0.12.0 | MPL-2.0 | **同步阻塞**(Client/Session) |
| MQTT | rumqttc | 0.25.1 | Apache-2.0 | tokio async(AsyncClient + EventLoop) |

---

## 二、OPC UA 南向采集(走 ProtocolMaster trait)

### 关键约束
- opcua 0.12 是**同步阻塞** API(Session.read_value/subscribe 阻塞当前线程),不能直接放在 tokio async 里;
- 方案: 独立线程跑 OPC UA 会话 + tokio mpsc channel 桥接数据到网关的 received_data;
- 点表映射: OPC UA nodeId(字符串)→ point_id,value → 按点表 category 映射 YX/YC/KWH。

### 实现要点
1. 新增 `crates/iec104master-app/src/opcua/` 模块:
   - `OpcUaMaster` 实现 ProtocolMaster;
   - connect: spawn_blocking 建立 Client → Session(匿名/用户名密码认证);
   - 后台线程: 按点表批量 read_value 轮询(或 MonitoredItem 订阅),值 → mpsc channel → 网关线程写 received_data;
   - refresh_all: 触发一次全量 read;
   - 值映射: 布尔→SinglePoint(YX), 数值→ShortFloat(YC), 累计→IntegratedTotal(KWH);
   - sync_clock/send_control: OPC UA 支持写(Write),send_control 实现为 Write 节点值(可选,步骤2)。
2. link_supervisor 增加 `opcua` protocol 分支,前端协议下拉启用。
3. 点表: OPC UA 点需记录 nodeId —— 复用 Point.point_id 存 nodeId 字符串标识符,或用新增字段;优先用 point_id 的数字标识符 + 配置里存 nodeId 映射(步骤1 先用数值 nodeId)。

---

## 三、MQTT 北向输出(独立 sink,不走 ProtocolMaster)

### 定位
MQTT 是**北向数据输出**(把采集到的 EngineeredPoint 发布到 broker),不是南向采集协议,因此**不实现 ProtocolMaster**,而是独立的 `MqttSink`(与 InfluxSink 平级)。

### 实现要点
1. 新增 `crates/iec104master-app/src/scada_mqtt.rs`:
   - `MqttSink`: AsyncClient + EventLoop,订阅网关数据流,把 EngineeredPoint 序列化 JSON 发布;
   - 主题格式: `scada/{station_id}/{point_id}`(或 `scada/{station_id}/{category}/{point_id}`);
   - 配置存 SQLite app_settings(或复用 InfluxConfig 同款): broker 地址/端口/用户名/密码/topic 前缀/是否启用;
   - 独立写线程 + 有界缓冲,与 InfluxSink 同款降级策略(broker 不可用丢弃计数);
   - 数据源: 复用 dispatch 路径(数据分发时同时 push 给 MQTT sink)。
2. 前端 GlobalStorage 或新页面增加 MQTT 配置(步骤2)。

---

## 四、分步实施

- **步骤1**: OPC UA 南向采集(OpcUaMaster + ProtocolMaster + 轮询读值→received_data + link_supervisor 分支 + 单元测试用 opcua 内嵌 server)。
- **步骤2**: OPC UA send_control(Write 节点值)+ 前端协议下拉启用 opcua。
- **步骤3**: MQTT 北向输出(MqttSink + 配置 + 数据流接入 + 单元测试用 rumqttc 内嵌 broker 或 mock)。
- **步骤4**: 前端 MQTT 配置 UI + 视觉审查。

---

## 五、验收

1. cargo test -p iec104master-app 全绿(OPC UA 轮询读值 + MQTT 发布);
2. cargo test --workspace 全绿(104/102/Modbus 不回归);
3. 前端 vue-tsc 全绿;
4. 每步中文提交 feat(opcua)/feat(mqtt)。

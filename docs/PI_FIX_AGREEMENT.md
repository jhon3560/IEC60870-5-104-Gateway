# pi agent 编码任务 · OPC UA 步骤2(Write 遥控) + MQTT 步骤3(北向输出)

> 背景: OPC UA 步骤1(南向采集)已审计通过。本步补齐 OPC UA 遥控(Write) + MQTT 北向数据输出。
> 见 docs/OPCUA_MQTT_SPEC.md。复用阶段0 ProtocolMaster trait(OPC UA)与 InfluxSink 同款设计(MQTT)。
> 不触碰 TSDB 存储模式与 InfluxDB name 字段。
> 完成后填末尾「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。
> 版本: 2026-08-28

---

## 一、OPC UA 步骤2: send_control 实现 Write(单提交 feat(opcua): 步骤2 ...)

### 1. OpcUaMaster::send_control

- 用 Session::write(WriteValue) 写节点值(经独立线程或 spawn_blocking,不阻塞 tokio);
- kind 映射: single → 写布尔值(YX 点),setpoint → 写数值(YC 点);
- value f64 → Variant(布尔/数值按点表 category 决定);
- 写后可选 read 校验(可选,非必需);
- 其它 kind 返回「不支持」。

### 2. 测试

- 内嵌 server 设可写节点,OpcUaMaster send_control → 读回值变化。

---

## 二、MQTT 步骤3: 北向输出 sink(单提交 feat(mqtt): 步骤3 ...)

### 1. 新增 scada_mqtt.rs(与 scada_influx.rs 平级)

- MqttSink: rumqttc AsyncClient + EventLoop,独立写线程 + 有界缓冲(broker 不可用丢弃计数);
- 主题格式: scada/{station_id}/{point_id}(发布 EngineeredPoint 的 JSON);
- 配置(MqttConfig,存 SQLite app_settings): broker 地址/端口/用户名/密码/topic 前缀/是否启用;
- 数据源: 复用 dispatch 的 changed 点(RuntimeManager 增加 mqtt 字段,与 influx 平行 push);
- 降级策略: broker 不可用丢弃并计数(与 InfluxSink 同款)。

### 2. RuntimeManager 接入

- RuntimeManager 增加 pub mqtt: Arc<MqttSink>;
- dispatch 里变位点同时 push 给 mqtt sink;
- gatewayd 启动时从 app_settings 读 MqttConfig 构造 sink。

### 3. 测试

- MqttSink 序列化 EngineeredPoint → JSON 正确;
- 用 rumqttc 或 mock 验证 publish 被调用;
- 或至少测 topic 拼接 + JSON 序列化格式。

---

## 三、完成标准

1. cargo test -p iec104master-app 全绿(OPC UA Write + MQTT 序列化/publish);
2. cargo test --workspace 全绿(104/102/Modbus/OPCUA步骤1 不回归);
3. 前端 vue-tsc 全绿(若动前端);
4. 两个中文提交(feat(opcua): 步骤2 / feat(mqtt): 步骤3);
5. 填「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。

---

## pi 修复记录(pi 填写)

(待 pi 填写)

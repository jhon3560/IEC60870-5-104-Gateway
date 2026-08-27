# pi agent 编码任务 · MQTT 步骤4(前端配置 UI)

> 背景: MQTT 北向输出(步骤3 MqttSink)已审计通过,后端 /mqtt/config|stats|test 路由已就绪。
> 步骤4 补前端 MQTT 配置 UI。见 docs/OPCUA_MQTT_SPEC.md。
> 不触碰 TSDB 存储模式与 InfluxDB name 字段。
> 完成后填末尾「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。
> 版本: 2026-08-28

---

## 一、步骤 4 任务(单提交 feat(mqtt): 步骤4 ...)

### 1. 前端 MQTT 配置面板

- GlobalStorage.vue(或新增页签/面板)增加「MQTT 北向输出」配置区:
  - broker 地址(host:port)、用户名、密码、topic 前缀(默认 scada)、启用开关;
  - 「测试连接」「保存配置」按钮,调用后端 /mqtt/config、/mqtt/test;
  - 显示 MQTT 统计(已发布/丢弃计数,调 /mqtt/stats);
- api/scada.ts 增加 getMqttConfig/saveMqttConfig/testMqtt/getMqttStats;
- 密码脱敏显示;保存成功 showToast 反馈。

### 2. 测试

- 前端 vue-tsc + npm test 全绿。

---

## 二、完成标准

1. 前端 vue-tsc + npm test 全绿;
2. cargo test --workspace 全绿(后端不回归);
3. 中文提交 feat(mqtt): 步骤4 ...,单提交;
4. 填「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。

---

## pi 修复记录(pi 填写)

(待 pi 填写)

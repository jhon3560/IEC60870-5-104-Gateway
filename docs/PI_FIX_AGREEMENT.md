# pi agent 编码任务 · 存储重构 步骤1(行协议 tag/field 修正)

> 背景: 见 docs/STORAGE_REFACTOR_SPEC.md。修正时序库 tag/field 划分,补 protocol 溯源。
> 不破坏 104/102/Modbus/OPCUA/MQTT。
> 完成后填末尾「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。
> 版本: 2026-08-28

---

## 一、步骤 1 任务(单提交 refactor(storage): 步骤1 ...)

### 1. EngineeredPoint 补 protocol 字段

- crates/iec104master-app/src/scada_runtime.rs 的 EngineeredPoint 增加 `pub protocol: String`;
- engineer() 增加 protocol 参数,填充该字段;
- placeholder_point() 补 protocol(空串或从 Point 推导);
- dispatch() 增加 protocol 参数(从 link 的 cfg.protocol 传入),传给 engineer;
- 调用点 scada_influx.rs / scada_mqtt.rs 的 sample_point() 测试构造补 protocol 字段。

### 2. 行协议编码修正(point_line / soe_line)

实时值 tag 增加 protocol/link_id/name/unit,category 省略(由 measurement 隐含):
```
scada_yc,station_id=RTU001,point_id=1,protocol=iec104,link_id=L1,name=有功功率,unit=MW value=50,raw="100.000",quality="OK" <ts_ms>
```
- name → tag(escape_tag);
- 新增 protocol、link_id、unit → tag(escape_tag,空值用 "-" 占位或省略);
- category → 从 field 移除(measurement 已隐含);
- value/raw/quality 保持 field;
- soe_line 同理: tag 增加 protocol/name,移除 category field。

### 3. 单测更新

- 更新 point_line_protocol_format / soe_line_format / category_measurement_and_int_types 断言到新格式;
- 新增: name/protocol/link_id/unit 作为 tag 的断言 + tag 转义(中文点名含逗号/空格)。

---

## 二、完成标准

1. cargo test -p iec104master-app 全绿(新行协议格式断言);
2. cargo test --workspace 全绿(104/102/Modbus/OPCUA/MQTT 不回归);
3. 中文提交 refactor(storage): 步骤1 ...,单提交;
4. 填「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。

---

## pi 修复记录(pi 填写)

(待 pi 填写)

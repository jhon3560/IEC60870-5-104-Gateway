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

- 提交: `refactor(storage): 步骤1 行协议 tag/field 修正(protocol 溯源)`,单提交合入 main。
- 变更文件: `crates/iec104master-app/src/scada_runtime.rs`、`scada_db.rs`、`scada_influx.rs`、`scada_mqtt.rs`、`master-frontend/src/api/scada.ts`。

### 修复内容

1. **EngineeredPoint 补 protocol**: 新增 `pub protocol: String`;`engineer()` / `dispatch()` / `placeholder_point()` 增加 protocol 参数并填充;`dispatch` 从 link 的 `cfg.protocol` 传入;`scada_influx.rs`/`scada_mqtt.rs` 的 `sample_point()` 测试构造补 `protocol`。
2. **SoeRecord 补 protocol**: 新增 `pub protocol: String`;dispatch 的 SOE 事件构造填入;`soe_archive` 表加 `protocol` 列(SCHEMA_VERSION 11→12,幂等 ALTER),insert/query/soe_from_row 同步。
3. **行协议编码修正**: `point_line` 的 tag 增加 `protocol`/`link_id`/`name`/`unit`(escape_tag,空值用 `-` 占位),`category` 从 field 移除(measurement 已隐含),`value`/`raw`/`quality` 保持 field;`soe_line` 的 tag 增加 `protocol`/`name`(用 target_name),移除 `category` field。
4. **前端类型**: `master-frontend/src/api/scada.ts` 的 `EngineeredPoint`(必填)与 `SoeRecord`(可选)补 `protocol`。

### 验证

- `cargo test -p iec104master-app` → 71 passed / 0 failed。
- `cargo test --workspace` → 全绿(104/102/Modbus/OPCUA/MQTT 无回归)。
- `cd master-frontend && npx vue-tsc -b` → EXIT 0;`npm test` → 14 文件 / 73 用例全绿。
- 新增单测: `point_line_tag_name_protocol_escaping`(中文点名含逗号/空格转义)、`point_line_empty_tag_values_placeholder`(空值用 `-`)。

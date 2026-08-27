# 时序存储重构规约(可扩展后端 + tag/field 修正)

> 目标: 重构 scada_influx.rs 为可扩展存储层,修复 STORAGE_ASSESSMENT.md 的 tag/field 问题,
> 适配 InfluxDB 1.x 与 VictoriaMetrics,为未来更多数据库(TimescaleDB/PostgreSQL)留扩展点。
> 不破坏 104/102/Modbus/OPCUA/MQTT。
> 版本: 2026-08-28

---

## 一、现状与问题

现有 scada_influx.rs(616 行)把「行协议编码」与「HTTP 写入」耦合在一个文件里,且:
- name/category 存成 field 而非 tag(无法 group by 查询);
- unit 未写入时序库;
- protocol/link_id 未作为 tag(多协议/多链路无法溯源);
- 无后端抽象,加新数据库要改核心。

---

## 二、目标架构

拆成三层:
```
EngineeredPoint / SoeRecord
        ↓
[1] 行协议编码层(line protocol)—— 协议无关的序列化
        ↓
[2] StorageBackend trait —— 后端抽象(写/测/统计)
        ↓
[3] 具体后端: Influx1xBackend / VictoriaBackend / (未来 TimescaleBackend ...)
```

### 1. 行协议编码层(修正后的格式)

实时值(按 category 分 measurement 保持不变):
```
scada_yc,station_id=RTU001,point_id=1,protocol=iec104,link_id=L1,name=有功功率,unit=MW value=50,raw="100.000",quality="OK" <ts_ms>
scada_yx,station_id=RTU001,point_id=2,protocol=iec104,link_id=L1,name=断路器 value=1i,raw="1",quality="OK" <ts_ms>
```
变化:
- `name` → **tag**(低基数,可 group by);
- 新增 `protocol`、`link_id`、`unit` → **tag**;
- `category` → 省略(已由 measurement 隐含);
- `value` 字段类型: YX/KWH 整型 `value=N i`,YC 浮点 `value=N`(保持);
- `raw`、`quality` → 保留 **field**(值)。

SOE 事件:
```
scada_soe,station_id=RTU001,point_id=1,source_link=L1,protocol=iec104,name=断路器 old_value="0",new_value="1",quality="OK" <ts_ms>
```

### 2. StorageBackend trait

```rust
trait StorageBackend: Send + Sync {
    fn kind(&self) -> &'static str;                    // "influx" | "victoria" | ...
    fn write(&self, lines: &str) -> Result<(), String>; // 一批行协议
    fn test(&self, cfg: &StorageConfig) -> Result<String, String>;
}
```

### 3. 具体后端

- `Influx1xBackend`: POST /write?db={db}&precision=ms;
- `VictoriaBackend`: 单机同 /write,集群 /insert/0/influx/write;
- 后端由 StorageConfig.storage_type 选择,运行时热切换(改配置即换后端)。

---

## 三、实施步骤

- **步骤1**: 行协议编码层修正(name/protocol/link_id/unit→tag,category 省略),EngineeredPoint 补 protocol/link_id/unit 字段,dispatch 传递这些字段;更新单测。
- **步骤2**: 抽象 StorageBackend trait + Influx1x/Victoria 两后端,sink 循环改为面向 trait;后端切换测试。
- **步骤3**: 前端 GlobalStorage 显示 protocol/link_id/unit 说明(可选),集成测试(内存 mock 后端验证写入行协议)。
- **步骤4**: 完备文档(STORAGE 架构 + 格式 spec + 后端扩展指南)。

---

## 四、验收

1. cargo test -p iec104master-app 全绿(行协议格式 + 后端切换);
2. cargo test --workspace 全绿(104/102/Modbus/OPCUA/MQTT 不回归);
3. 前端 vue-tsc 全绿;
4. 每步中文提交。

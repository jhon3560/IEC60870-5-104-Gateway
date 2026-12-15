> ⚠️ **历史归档（不再维护，不代表当前实现）** —— 活文档见 [../README.md](../README.md)

# 存储逻辑与格式评估(对照开源项目 + InfluxDB/VM 最佳实践)

> 日期: 2026-08-27 · 依据: 完整阅读 scada_influx.rs / scada_db.rs + json-scada / Rapid SCADA / InfluxDB 官方 schema 设计。

---

## 一、现状梳理

### 双存储架构(合理)
- **SQLite**: 配置(点表/链路/参数)+ SOE 归档 + 用户/设置。
- **时序库**(InfluxDB 1.x / VictoriaMetrics): 实时测点值 + SOE 事件 + 周期快照。
- 这与 json-scada 的「MongoDB 实时库 + TimescaleDB 历史库」、Rapid SCADA 的「配置库 + 归档库」分层思路一致,方向正确。

### 当前 line protocol 格式

实时值(按 category 分 measurement):
```
scada_yc,station_id=RTU001,point_id=1 value=50,raw="100.000",quality="OK",name="有功功率",category="YC" <ts_ms>
scada_yx,station_id=RTU001,point_id=2 value=1i,raw="1",quality="OK",name="断路器",category="YX" <ts_ms>
scada_kwh,station_id=RTU001,point_id=201 value=102400i,raw="...",quality="OK",name="电度",category="KWH" <ts_ms>
```

SOE 事件(measurement scada_soe):
```
scada_soe,station_id=RTU001,point_id=1,source_link=L1 old_value="0",new_value="1",quality="OK",name="断路器",category="YX" <ts_ms>
```

---

## 二、发现的问题(按严重度)

### P1-1: name / category 存成 field 而非 tag(查询能力受损)

当前 `name`(点名)、`category`(分类) 是 **field**,不是 tag。这违反了 InfluxDB 核心原则:
- **tag 用于可索引、可 group by 的低基数维度**;field 用于不可分组的值。
- `name`/`category` 都是低基数维度(点名几百个、分类只有 4 个),正是 tag 的最佳对象。
- 后果: 无法 `WHERE name='有功功率'` 或 `GROUP BY category` 高效查询,只能靠 point_id 反查。
- json-scada 的做法: 点元数据(名称/分类/单位/限值)存在 `realtimeData` 集合里按 tag 索引,历史库只存 value + 时间戳 + 质量,名称通过 tag 关联查询,而不是把 name 冗余塞进每条时序。

### P1-2: unit(单位)完全没写入时序库

`EngineeredPoint.unit` 只在内存里,`point_line` 没把 unit 写进 line protocol。
- 后果: 趋势曲线/历史查询拿不到单位,必须在查询侧再 JOIN 点表才能显示单位,增加复杂度。
- Rapid SCADA / json-scada 都把单位作为点元数据持久化到历史库或配置库,查询侧可直接取。

### P2-1: protocol(协议来源)未作为 tag

多协议时代(104/102/Modbus/未来 OPC UA/MQTT)同一点可能来自不同协议或不同链路,但时序数据里只有 station_id + point_id,无法区分数据是从哪条协议链路来的。
- 建议: 加 `protocol` 和 `link_id` 作为 tag(低基数)。
- 现在 `link_id` 只在 EngineeredPoint 内存里,也没写时序库。

### P2-2: value 字段命名对 YX 是 value 对 YC 是 value,语义靠 measurement 区分

三个 measurement 都用同一个 field 名 `value`,靠 measurement 区分整型/浮点。这是**合理**的(InfluxDB 字段类型由首写固定,分 measurement 正是为了类型隔离),但要注意:
- 跨 measurement 查询(如 `SELECT value FROM scada_yx, scada_yc`)需要 UNION 或多查询,不如统一 schema。
- 这是可接受的取舍,不强行改。

### P2-3: raw / quality 作为 field 的合理性

`raw`(原始值)、`quality`(品质)作为 field 写入,**合理**——它们是值不是维度。但 `quality` 若需要按品质过滤(如查所有 invalid 的点),则更适合做 tag(低基数: OK/未上送/invalid...)。当前 quality 是字符串 field,无法高效过滤。

### P3-1: 时间戳精度与一致性

- 实时值: ts 用 `EngineeredPoint.timestamp`(源端时标)转换 ms;SOE 用 `SoeRecord.ts`。
- 快照: 用网关当前时间。
- 一致性问题: 不同来源时标精度/时区需确认统一为 UTC ms。当前 `rfc3339_to_ms` 解析失败回退 0,若源端时标格式异常会写入 1970 年,需注意。

---

## 三、开源项目对照结论

| 维度 | 我们的现状 | json-scada | Rapid SCADA | 建议 |
|---|---|---|---|---|
| 分层 | SQLite(配置)+TSDB(时序) | MongoDB(实时)+TimescaleDB(历史) | 配置库+归档库 | ✅ 方向一致 |
| 点元数据 | 在 SQLite 点表 | realtimeData 集合按 tag 索引 | 配置库 | ✅ 一致,但 name/unit 没进时序库 |
| 历史值 | value+raw+quality+name+category | value+timestamp+quality(名称靠 tag 关联) | 值+时间 | ⚠️ 我们冗余了 name/category 进 field,应改 tag |
| 单位 | 内存有,时序库无 | 持久化 | 持久化 | ❌ 需补 |
| 协议标识 | 无 | protocolSource* 字段 | 通道类型 | ⚠️ 需补 |

---

## 四、建议的存储格式(修正后)

实时值 line protocol(推荐):
```
scada_yc,station_id=RTU001,point_id=1,protocol=iec104,link_id=L1,name=有功功率,unit=MW value=50i,raw="100.000",quality="OK" <ts_ms>
```
变化:
1. `name` 移入 tag(低基数、可 group by);
2. 新增 `protocol`、`link_id` tag;
3. 新增 `unit` tag(单位,低基数);
4. `quality` 保留为 field(值,不强行做 tag);若需按品质过滤可再评估;
5. `category` 已由 measurement 隐含(scada_yx/yx/kwh),**不再单独写 field**(冗余);
6. `raw` 保留 field(原始值)。

SOE 事件(推荐):
```
scada_soe,station_id=RTU001,point_id=1,source_link=L1,protocol=iec104,name=断路器 old_value="0",new_value="1",quality="OK" <ts_ms>
```

---

## 五、VictoriaMetrics 兼容性

上述格式对 VictoriaMetrics **完全兼容**(VM 兼容 InfluxDB line protocol,`/insert/0/influx/write` 入口)。
唯一注意: VM 对**高基数 tag 更敏感**(比 InfluxDB 更易因高基数 tag 影响性能)。
- `name`(点名)作为 tag 是低基数(几百~几千),安全;
- **绝不能**把 `raw`、`timestamp` 这类高基数/唯一值放进 tag;
- `point_id` 作为 tag 已是最优(点数级基数,可控)。

---

## 六、结论

**存储分层架构合理,但时序库的 tag/field 划分有几处需要修正**:
1. 【P1,应改】`name`、`category` 从 field 移到 tag(或 category 直接省略,由 measurement 隐含);
2. 【P1,应补】`unit` 写入时序库;
3. 【P2,应补】`protocol`、`link_id` 作为 tag,多协议/多链路可溯源;
4. 【P2,可选】`quality` 若要按品质过滤再考虑做 tag。

这些修正**不改变 measurement 划分**(scada_yx/yc/kwh/soe 是对的),只调整 tag/field 归属 + 补 unit/protocol/link_id。
对存量数据有影响(新 tag 会改变 series 键),需要做数据迁移或接受新旧并存。

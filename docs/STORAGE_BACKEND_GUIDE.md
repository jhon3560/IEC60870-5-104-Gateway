# 时序存储后端指南(StorageBackend)

> 存储层架构、行协议格式、落盘缓冲与后端扩展指南。代码实现见
> `crates/iec104master-app/src/scada_influx.rs`（sink）与 `influx_spool.rs`（落盘缓冲）。
> 最后更新 2026-12-15（补：失败落盘缓冲、配置/后端原子切换、协议 tag 取值）。

---

## 1. 三层架构

```
EngineeredPoint / SoeRecord
        ↓                   采集/工程后的数据点(含 protocol/link_id/name/unit 溯源字段)
┌─────────────────────────────────────────────┐
│ [1] 行协议编码层(line protocol)              │  — 协议无关的序列化(escape_tag/转义/整型后缀)
│     point_line() / soe_line()               │
└─────────────────────────────────────────────┘
        ↓                   行协议字符串(一批 lines,`\n` 分隔)
┌─────────────────────────────────────────────┐
│ [2] StorageBackend trait                    │  — 后端抽象(写/测)
│     kind() / write() / test()               │
└─────────────────────────────────────────────┘
        ↓
┌─────────────────────────────────────────────┐
│ [3] 具体后端                                 │  — 由 storage_type 选择,运行时热切换
│     Influx1xBackend / VictoriaBackend       │
│     (未来 TimescaleBackend / PostgresBackend)│
└─────────────────────────────────────────────┘
```

职责分离:
- **行协议编码层** 只做「把 EngineeredPoint/SoeRecord 序列化为行协议」,与目标库无关;
- **StorageBackend trait** 只管「把一批行协议 body 写到目标库」与「测试连通性」;
- 新增数据库只需实现 trait + 在 `make_backend()` 注册,不改核心编码/分发逻辑。

### trait 签名(实际代码)

```rust
pub trait StorageBackend: Send + Sync {
    /// 后端标识: "influx" | "victoria" | ...
    fn kind(&self) -> &'static str;
    /// 写一批行协议 body(已序列化、`\n` 分隔)。成功返回 Ok(())。
    fn write(&self, agent: &ureq::Agent, cfg: &InfluxConfig, body: &str) -> Result<(), String>;
    /// 测试连通性,返回诊断串(如版本号 / "VictoriaMetrics (OK)")。
    fn test(&self, agent: &ureq::Agent, cfg: &InfluxConfig) -> Result<String, String>;
}

/// 按 storage_type 选择后端(运行时热切换: 改配置即换后端对象)。
pub fn make_backend(cfg: &InfluxConfig) -> Box<dyn StorageBackend> {
    if cfg.storage_type == "victoria" { Box::new(VictoriaBackend) }
    else { Box::new(Influx1xBackend) }
}
```

> 配置沿用 `InfluxConfig`(已含 `storage_type` / `vm_cluster` / 维多利亚选项),
> 作为全局存储配置传入后端,避免破坏前/后端既有 API 契约。

### sink 运行时

- `InfluxSink` 持 `Arc<RwLock<Box<dyn StorageBackend>>>`;`new()` 用 `make_backend` 初始化;
- `update_config()` 在 `storage_type` 变化时重建后端对象(热切换);
- `sink_loop`/`flush` 每批读当前后端并调用 `trait.write`,不再内联 HTTP;
- `test()` 走 `make_backend(cfg).test(...)`。

---

## 1.1 失败落盘缓冲（`influx_spool.rs`）

正常路径不落盘；**发送失败 / 退避期积压**时把整批行写到磁盘，后端恢复后按序补发：

```
<dir>/seg_XXXXXXXXXX.lp   一行一条 line protocol（段 8MB 滚动）
<dir>/cursor              "<段号> <段内字节偏移>" = 已确认发到哪（tmp+rename 原子写）
```

- 总量上限 **128MB**：超限淘汰最旧段并把游标前移，淘汰行数计入 `spoolDroppedLines`；
- 进程重启从 `cursor` 续传；段尾半写行（崩溃残留）不当有效行；
- 补发优先于新数据（保旧序）；坏行跳过不算阻塞；
- 目录：环境变量 `SCADA_INFLUX_SPOOL_DIR` 优先，否则 `<平台数据目录>/iec104sim/influx_spool`（**明文**）；
- `InfluxStats` 新增字段：`spooledLines` / `replayedLines` / `spoolDroppedLines` / `spoolPendingLines`；
- 语义：**at-least-once**（崩溃恢复可能重复行；Influx 按 measurement+tags+时间戳覆盖）；
- 配置与后端在同一把锁（`SinkConf`）里整体替换 → 热切换不会出现"新 cfg + 旧 backend"。

## 2. 行协议格式完整 spec

### 2.1 转义规则

- **tag**(measurement、tag key、tag value): 转义 `\` → `\\`、`,` → `\,`、`=` → `\=`、空格 → `\ `;
- **field 字符串值**: 转义 `\` → `\\`、`"` → `\"`、换行 `\n` → `\\n`、回车 `\r` → `\\r`(防拆行注入);
- **空 tag 值**: 用 `-` 占位(保持 tag 数量稳定,便于查询)。

### 2.2 实时值(按 category 分 measurement)

`category` 由 measurement 隐含,不再作为独立 field。value 类型按 measurement 固定(首写定型):
- `scada_yx`(遥信/SOE 离散量)→ 整型 `value=N i`;
- `scada_kwh`(电度累计量)→ 整型 `value=N i`;
- `scada_yc`(遥测模拟量)→ 浮点 `value=N`。

```
# YC(浮点)、unit 非空
scada_yc,station_id=RTU001,point_id=1,protocol=iec104,link_id=L1,name=有功功率,unit=MW value=50,raw="100.000",quality="OK" 1752300000000

# YX(整型)、unit 空 → 占位 "-"
scada_yx,station_id=RTU001,point_id=2,protocol=iec104,link_id=L1,name=断路器,unit=- value=1i,raw="1",quality="OK" 1752300000000

# KWH(整型)
scada_kwh,station_id=RTU001,point_id=3,protocol=iec104,link_id=L1,name=电度,unit=- value=123i,raw="123",quality="OK" 1752300000000
```

| 部分 | 成员 | 说明 |
|------|------|------|
| measurement | `scada_yx`/`scada_yc`/`scada_kwh` | 由 category 映射,隐含分类 |
| tag | `station_id` | 子站标识 |
| tag | `point_id` | 测点点号 |
| tag | `protocol` | 链路协议(`iec104` / `iec102_ft12` / `iec102` / `modbus_tcp` / `modbus_udp` / `modbus_rtu` / `opcua`) |
| tag | `link_id` | 链路 ID(多链路溯源) |
| tag | `name` | 测点名(低基数,可 group by) |
| tag | `unit` | 工程单位(低基数,可 group by) |
| field | `value` | 工程值(整型/浮点,按 measurement 定类型) |
| field | `raw` | 原始值(字符串) |
| field | `quality` | 品质串(OK / OV / IV …) |

### 2.3 SOE 事件

```
# SOE、name 用 target_name
scada_soe,station_id=RTU001,point_id=1,source_link=L1,protocol=iec104,name=断路器 old_value="0",new_value="1",quality="OK" 1752300000123
```

| 部分 | 成员 | 说明 |
|------|------|------|
| measurement | `scada_soe` | 固定 |
| tag | `station_id` | 子站标识 |
| tag | `point_id` | 测点点号 |
| tag | `source_link` | 变位来源链路 |
| tag | `protocol` | 链路协议 |
| tag | `name` | 测点名(取 target_name) |
| field | `old_value` | 旧值(字符串) |
| field | `new_value` | 新值(字符串) |
| field | `quality` | 品质串 |

> SOE 的 `category` 亦由 measurement `scada_soe` 隐含,不作为独立 field。

### 2.4 时间戳

- 行协议末尾为 Unix **毫秒**时间戳(整数),取自事件时标(RFC3339 → ms),无时标时用写入时刻。

---

## 3. InfluxDB 1.x vs VictoriaMetrics 差异

| 维度 | InfluxDB 1.x | VictoriaMetrics(VM) |
|------|--------------|---------------------|
| 写路径 | `POST {url}/write?db={db}&precision=ms` | 单机: 同 `POST {url}/write?db={db}&precision=ms`;集群: `POST {url}/insert/0/influx/write?db={db}&precision=ms` |
| measurement/field | 用 `scada_*/` 名与 field | 相同行协议,`measurement_field` 拼成 metric 名(如 `scada_yc_value`),tags 映射为 labels |
| 健康检查 | `GET {url}/ping`(读 `X-Influxdb-Version` 或 `X-Influxdb-Build`) | `GET {url}/health`(期望 body 为 `OK`) |
| 查询 | InfluxQL(见 §5.1) | PromQL / MetricsQL(见 §5.2);集群查询走 vmselect |
| 认证 | HTTP 基本认证(可选) | 同 HTTP 基本认证(`-httpAuth`) |
| 字段类型定型 | 由首写固定(YX/KWH 整型、YC 浮点) | 行协议直通,同样按首写定型 |

### 3.1 写端点选择(代码)

```rust
// Influx1xBackend::write_url — 恒为 /write,不论 vm_cluster
// VictoriaBackend::write_url — 集群 /insert/0/influx/write,单机 /write
```

### 3.2 集群说明

- 单机 VM 写 `/write`,集群 VM 写 vminsert 的 `/insert/0/influx/write`;
- 集群查询走 vmselect(前端 `queryUrl`),单机缺省同 `url`;
- 配置 `vm_cluster=true` 时切到集群写路径。

---

## 4. 后端扩展指南(加 TimescaleDB / PostgreSQL 等)

新增后端三步:

1. **实现 `StorageBackend` trait**:

```rust
pub struct TimescaleBackend;

impl StorageBackend for TimescaleBackend {
    fn kind(&self) -> &'static str { "timescale" }
    fn write(&self, agent: &ureq::Agent, cfg: &InfluxConfig, body: &str) -> Result<(), String> {
        // 1) 解析 body(行协议格式由上层给出);
        // 2) 适配目标协议(如 TimescaleDB 可先转 Influx 行协议再由 timescale 的 influx 兼容层接收,
        //    或解析后做 INSERT 批量写);
        // 3) 成功 Ok(()) / 失败 Err(msg)。
        todo!()
    }
    fn test(&self, agent: &ureq::Agent, cfg: &InfluxConfig) -> Result<String, String> {
        // 连通性检查,返回诊断串。
        todo!()
    }
}
```

2. **在 `make_backend()` 注册**:

```rust
pub fn make_backend(cfg: &InfluxConfig) -> Box<dyn StorageBackend> {
    match cfg.storage_type.as_str() {
        "victoria"  => Box::new(VictoriaBackend),
        "timescale" => Box::new(TimescaleBackend),
        _           => Box::new(Influx1xBackend), // 默认 influx
    }
}
```

3. **(可选)前端 `GlobalStorage.vue` 存储类型下拉补充选项**,并在后端测试/文档补对应 health/写路径说明。

> 扩展点说明: `StorageBackend` 只负责「写一行协议 body」「测连通」;行协议编码、分类映射、
> SOE 检测、快照调度均在编码层/sink 层,新增后端无需改动,天然支持 group by 溯源。

---

## 5. 查询示例

### 5.1 InfluxQL(InfluxDB 1.x)

按 `name`/`protocol`/`unit` tag 溯源:

```sql
-- 单点最近值
SELECT "value" FROM "scada_yc" WHERE "station_id"='RTU001' AND "point_id"='101' ORDER BY time DESC LIMIT 1

-- 按 name 分组(测点名溯源)
SELECT mean("value") FROM "scada_yc" WHERE time > now() - 1h GROUP BY "name"

-- 按 protocol 分组(多协议对比)
SELECT count("value") FROM "scada_yx" WHERE time > now() - 1d GROUP BY "protocol"

-- 按 unit 分组(单位一致性检查)
SELECT count("value") FROM "scada_yc" WHERE time > now() - 1d GROUP BY "unit"

-- SOE 事件按链路溯源
SELECT "old_value","new_value" FROM "scada_soe" WHERE "source_link"='L1' AND time > now() - 1h
```

### 5.2 PromQL / MetricsQL(VictoriaMetrics)

VM 中 `measurement_field` 拼为 metric 名,标签(tag)与行协议 tag 一一对应:

```promql
-- 单点最近值(metric 名 = scada_yc_value)
scada_yc_value{station_id="RTU001",point_id="101"}

-- 按 name 分组均值
avg by (name) (scada_yc_value)

-- 按 protocol 分组计数
count by (protocol) (scada_yx_value)

-- 按 unit 分组
count by (unit) (scada_yc_value)

-- SOE 按链路溯源
scada_soe{source_link="L1"}
```

> 说明: VM 集群查询走 vmselect;`vm_cluster=true` 时查询地址为 `queryUrl`(缺省同 `url`)。

---

## 6. 关键常量/行为

| 项 | 值 |
|----|-----|
| 单批行数上限 | 2000 |
| 冲刷间隔 | 1s |
| HTTP 超时 | 5s |
| 行缓冲上限 | 20000 行(满则丢并计数) |
| NaN/Inf | 拒写(不产出行) |
| 空 tag 值 | 用 `-` 占位 |
| 后端切换 | 改配置即生效(运行时热切换) |

> ⚠️ **历史归档（不再维护，不代表当前实现）** —— 活文档见 [../README.md](../README.md)

# 时序数据库选型分析 v1.1

> 状态: VictoriaMetrics 已接入并实测通过(2026-08-14),InfluxDB 1.x 保留兼容

> 需求: 开源免费、性能好、可集群部署、适配 SCADA 时序场景
> 现状: InfluxDB 1.x(单机;集群/高可用需企业版)→ 需要替代/扩展

## 1. 候选对比

| 数据库 | 许可 | 集群 | 性能 | Influx 行协议兼容 | 运维成本 | 生态成熟度 |
|--------|------|------|------|------------------|---------|-----------|
| **VictoriaMetrics** | Apache-2.0 ✅ | 内建集群版 ✅ | 极高 | **原生兼容** ✅ | 极低(单二进制) | 高(监控领域事实标准之一) |
| **TDengine** | AGPL(社区版) | 内建集群 ✅ | 极高(物联网专用) | ✅(taosAdapter) | 低 | 高(国内 IoT/能源) |
| **IoTDB** | Apache-2.0 ✅ | 内建集群 ✅ | 高 | ✗(需改写入层) | 中(JVM) | 高(国网/能源系) |
| **ClickHouse** | Apache-2.0 ✅ | 内建复制 ✅ | 极高 | ✗(需改写入层) | 中高(Keeper) | 极高 |
| GreptimeDB | Apache-2.0 ✅ | 内建 ✅ | 高 | ✅ | 低 | 中(较年轻) |
| CnosDB | Apache-2.0 ✅ | 内建 ✅ | 高 | ✅ | 低 | 低(较年轻) |
| TimescaleDB | TSL(非纯开源) | 分布式=企业版 | 高 | ✗ | 中 | 高 |
| QuestDB | Apache-2.0 | 社区版无集群 ❌ | 高 | ✗ | 低 | 中 |
| InfluxDB 1.x(现状) | MIT | 集群=企业版 ❌ | 中 | 原生 | 低 | 高 |

## 2. 推荐结论

### 首选: VictoriaMetrics

理由(对本项目收益最大):

1. **Apache-2.0 纯开源**,单机版/集群版(vmstorage+vmselect+vminsert)全部免费
2. **原生兼容 InfluxDB 行协议** —— 现有写入层(scada_influx)几乎零改动:
   按分类分 measurement 的写入直接可用;`/write` 端点、批量写、精度参数全兼容
3. **性能顶级**: 单节点百万级 metrics/秒摄取,列式压缩(比 Influx 省 7~10 倍磁盘)
4. **运维极简**: 单二进制(单机)、集群三组件各一个二进制;内置保留策略、
   数据去重、PromQL/MetricsQL 查询
5. 成熟度高: Kubernetes 监控生态广泛使用,社区活跃

接入改动点:
- 写入: `/write?db=scada` → VictoriaMetrics 同样接受(db 映射命名空间)
- 查询(趋势曲线): InfluxQL → **MetricsQL**,形如
  `scada_yc_value{station_id="RTU001", point_id="101"}`(measurement_field 自动
  成为 metric 名,tags 成为 labels,行协议兼容映射)
- Grafana 直接支持 Prometheus 数据源类型

### 备选一: TDengine

- 物联网/时序专用,写入查询性能极强,内建集群 + 高可用
- taosAdapter 兼容 InfluxDB 行协议,写入层同样零改动
- **注意许可**: 社区版 AGPL,若你们的网关只内部部署没问题;
  若对外打包分发(把 TDengine 打进商业产品)需评估 AGPL 合规或购买商业许可
- 国内生态/中文文档强,SCADA 案例多

### 备选二: Apache IoTDB

- Apache-2.0 纯开源,内建 Raft 集群
- **数据模型与 SCADA 天然契合**: 存储组→设备→测点 的树形模型,
  与"单位→子站→测点"层级一一对应,查询语义清晰
- 能源/电网场景(国网系)大量采用
- 代价: JVM 运维、写入层需改(JDBC/Session 协议),改动量中等

## 3. 不推荐(针对本需求)

| 数据库 | 原因 |
|--------|------|
| InfluxDB 1.x | 集群/HA 需企业版(收费),违背"开源免费可集群" |
| QuestDB | 社区版无集群能力 |
| TimescaleDB | 分布式表/多节点是商业特性,许可非纯开源 |
| ClickHouse | 能力过剩且偏分析型 OLAP;无行协议直通,改动大 |

## 4. 架构接入建议(与选型无关的通用改进)

1. **抽象存储层**: 将 scada_influx 重构为 `StorageSink` trait(写入) +
   `StorageQuery` trait(趋势查询),后端实现 InfluxDB/VictoriaMetrics/TDengine
   三种;「全局存储」页增加存储类型选择
2. **高可用闭环**: 时序库选集群版后,网关节点高可用 + 存储高可用形成完整闭环
3. **保留策略**: 无论选哪个,都配置分层保留(如原始 30 天、下采样 1 年)

## 5. 验证记录(已完成)

| 步骤 | 结果 |
|------|------|
| 1 docker 起 VM 单机,指向现有写入 | ✅ 行协议直通,写入 0 改动(269 行 0 错误) |
| 2 趋势曲线查询改 MetricsQL | ✅ 1h/10min 窗口、多测点(遥测/遥信/电度)全部正常 |
| 3 字段映射确认 | ✅ measurement_field→metric 名、tags→labels、db→db label |
| 4 全局存储页 | ✅ 增加存储类型切换(InfluxDB 1.x / VictoriaMetrics) |
| 5 集群版三组件演练 | ✅ vmstorage×2(replicationFactor=2)+vminsert+vmselect,杀一副本读写不中断、数据完整 |
| 6 备份/磁盘对比 | ⏳ 待做 |

### 集群版接入要点(实测)

- 写入路径: `/insert/0/influx/write`(租户 0,行协议直通)
- 查询路径: `/select/0/prometheus/api/v1/query_range`(MetricsQL)
- 配置: 全局存储页开「集群模式」,地址填 vminsert、查询地址填 vmselect
- 副本: vminsert 配 `-replicationFactor=2` → 双副本,任一 storage 挂掉数据完整

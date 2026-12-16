# OPC UA 采集 + MQTT 北向 实现规约

> 最后更新 2026-12-15（反映 2026-12 审计修复后的实际状态）。
> 能力矩阵见 [FEATURES.md](FEATURES.md) §4；不足汇总见 [KNOWN_LIMITATIONS.md](KNOWN_LIMITATIONS.md)。

## 一、选型

| 协议 | 库 | 说明 |
|---|---|---|
| OPC UA | `opcua` 0.12（MPL-2.0） | **同步阻塞** API（`Session::read/write` 阻塞线程） |
| MQTT | `rumqttc` 0.25（Apache-2.0） | tokio async（`AsyncClient` + `EventLoop`） |

## 二、OPC UA 南向采集（`opcua/mod.rs`，实现 `ProtocolMaster`）

### 线程模型
`opcua 0.12` 是阻塞 API，不能直接放在 tokio 里：
- `connect`：`spawn_blocking` 建 `Client → Session`；
- **会话线程**：`Session::run` 阻塞常驻；
- **轮询线程（同步）**：按周期 read 点表 → 通过 tokio mpsc 发给**桥接任务** → 写 `received_data`；
- `refresh_all`/`refresh_counters`：经 std 通道通知轮询线程立即再读一轮；
- `disconnect`：置停止标志 + 会话断开 + 桥接 abort + 线程 join（带 12s 超时，超时则放弃等待并记录）。

### 已实现
| 项 | 说明 |
|---|---|
| 读数 | **分块读取**（每请求 ≤ 500 节点，`MAX_NODES_PER_READ`），避免超服务端 `MaxNodesPerRead` 整批失败；块内条目数不符只丢该块并计数告警 |
| 点表映射 | `nodeId = ns=2; i=<point_id>`；`YX/SOE`→MSpNa1；`YC`→MMeNc1；`KWH`→MItNa1（整型）；按 Variant 类型回退 |
| 时标 | `source_timestamp` 为 null(OPC UA 空时间=1601-01-01)或年份 <2000 → 用当前时间 |
| 写控制 | `send_control`：`single`→Boolean；`setpoint`→**先读节点当前值再按类型转换**（Boolean/SByte/Byte/Int16/UInt16/Int32/UInt32/Int64/UInt64/Float/Double） |
| 安全 | `security_policy`（默认 `None`；可选 Basic256Sha256 等）/ `security_mode`（None/Sign/SignAndEncrypt）/ `pki_dir` / `trust_server_certs`；**非 None 策略强制 pki_dir、禁用示例密钥、关闭 trust_server_certs**；运行时映射：链路 `use_tls=true` → Basic256Sha256 + SignAndEncrypt，pki_dir 取 `ca_file` 父目录 |
| 错误 | `sync_clock` 明确返回"无时钟同步命令"（不再假成功）；读失败置 `MasterState::Error` 由 supervisor 重连 |

### 已知边界（未做）
- **无 Subscription**（纯轮询）；无 browse（nodeId 固定数值 + ns=2；字符串/其他命名空间 nodeId 不支持）；
- 写控制**忽略 select**（无两阶段），无回读验证；
- 质量只按 status → good/invalid，不细分 Uncertain 子码；
- PKI 目录布局沿用 opcua crate 约定（`own/` `trusted/`），不是单文件 CA 配置。

## 三、MQTT 北向（`scada_mqtt.rs`，独立 sink，非 ProtocolMaster）

| 项 | 说明 |
|---|---|
| 主题 | `{topic_prefix}/{station_id}/{point_id}`（默认前缀 `scada`） |
| 载荷 | `EngineeredPoint` 的 JSON |
| QoS | 可配 **0/1/2，默认 1**（`MqttConfig.qos`） |
| 队列 | 有界 20,000 条 |
| 落盘补发 | 队列满 / 连接失败 / 发布失败 / 断连 → 消息**落盘**（`LineSpool`，一行 `{"t":topic,"p":payload}`；段 4MB / 总 64MB），连上 broker 后先按序补发（每批 64 条），落盘失败才计入 `dropped` |
| 统计 | `ok_publishes / err_publishes / err_connections / dropped / spooled / replayed / spool_pending / last_error / last_ok_at` |
| 落盘目录 | `SCADA_MQTT_SPOOL_DIR` 优先，否则 `<平台数据目录>/iec104sim/mqtt_spool`（明文） |
| 配置 | 存 `app_settings: mqtt_config`；`validate()` 含 SSRF 拦截（`reject_ssrf_host`）、QoS 范围 |

### 已知边界
- **无 TLS 客户端配置项**（仅明文 TCP 1883）；
- 只发布，不订阅；无 retained / 遗嘱；
- 落盘 at-least-once：崩溃恢复可能重复发布，订阅端需自去重。

## 四、测试

- `opcua` 单测 5 例：内嵌 OPC UA server 端到端（读 YX/YC/KWH、写控制）、类型适配（`coerce_numeric_variant`）、空时标回退（`map_reading_treats_null_timestamp_as_now`）。
- `scada_mqtt` 6 例：mock broker 发布端到端、broker 不可用→落盘不丢、落盘后 broker 上线自动补发、QoS 参数、配置校验。

## 五、2026-12 全盘复审计修复与兼容边界

- **OPC UA**：读请求节点数按服务器 **MaxNodesPerRead 自适应减半**（遇到 BadTooManyOperations 不再整轮 Error 死循环）；Bad 状态且无值时不再把 YX 伪造成 false（避免误发 SOE），YC/KWH 失败保留旧值并标 IV；已有 setpoint 类型转换/空时标/分块/安全策略保持。
- **MQTT**：每轮发布有界预算 + `try_publish`，避免排空 >512 条时 requests channel 满永久死锁；QoS1/2 落盘游标改为收到 PUBACK/PUBCOMP 后推进（断线可重放）；落盘缓冲加锁（跨线程安全）；热改 host/停用生效；严格旧→新顺序；非法主题不毒丸。
- **Influx**：队列满时从队首切最旧批（2000 行）落盘、恢复按序补发；停用时落盘重放；pending 增量维护（不再 O(N²)）。
- **已知边界**：OPC UA 运行时仍匿名认证（UA-3）、Basic256Sha256/PKI 无真实证书动态验证（UA-4）；MQTT 内存路径 QoS1 未写前落盘（崩溃窗口）；溢出落盘仍在采集线程同步 I/O（IF-6）；Influx 配置读锁跨 HTTP、URL 未编码/重定向（IF-5）；无 MQTT TLS/订阅。
- 测试：`audit_legacy_opcua.rs`（asyncua 2.1.0 真实服务器：MaxNodesPerRead=2、bad status）、`audit_legacy_northbound.rs` 与既有 lib 测试。

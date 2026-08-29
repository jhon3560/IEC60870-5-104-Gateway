# pi agent 编码任务 · P1 严重缺陷修复(第 2 批: 后端 14 项 P1-1..P1-14)

> 背景: workbuddy 审计(AUDIT-2026-08-29.md)的 P1 层(实际 30 项,报告误标 26)已被 dsh 逐行核实全部属实。
> 本批修复后端 14 项(P1-1..P1-14)。不破坏 104/102/Modbus/OPCUA/MQTT/存储。
> 完成后填末尾「pi 修复记录」,并把 docs/REVIEW_LOOP.md 顶部 `# STATUS` 改为 WAITING_REVIEW。
> 版本: 2026-08-29

---

## 通用要求(硬性)

- 每项(或紧密相关一组)一个独立提交,中文 commit,格式 `fix(scope): 简述(动机/影响)`。
- 修复后本地跑: `cargo test --workspace` 与 `cd master-frontend && npx vue-tsc -b && npm test`,记录结果。
- 不得改动本任务书未提及的模块;不得触碰时序库存储模式。

---

## P1-1 TLS 从站路径无 S 帧处理分支 (fix(core))

- 文件: crates/iec104sim-core/src/slave.rs(约 2196-2247)
- 问题: TLS 从站分派只有 U 帧(`ctrl1&0x03==0x03`)与 I 帧(`ctrl1&0x01==0`)分支,S 帧(`ctrl1&0x03==0x01`)被静默丢弃 → 主站只回 S 帧确认时从站 ack_ssn 永不前进,k 窗口在 TLS 上失效。
- 修复: 在 I 帧分支前补 `else if ctrl1 & 0x03 == 0x01 { observe_recv_sframe(...) }`,与明文路径(约 1714-1716)一致。
- 测试: 现有 TLS 用例保持通过;尽量补一条 TLS 下主站 S 帧确认推进 ack_ssn 的用例。

## P1-2 I 帧最小长度硬编码 12,绕过参数化 layout (fix(core))

- 文件: master.rs:1875/1908、slave.rs:1724/2247
- 问题: 四处 `data.len() >= 12` 硬编码,非默认布局(如 1/1/1 时 min_frame_len=10)的 10~11 字节合法 I 帧被丢弃。
- 修复: 四处统一改 `data.len() >= layout.min_frame_len()`(确认对应作用域内 layout 可用)。
- 测试: 现有用例保持通过。

## P1-3 未知 ASDU 类型静默伪装成 M_SP_NA_1 (fix(core))

- 文件: crates/iec104sim-core/src/master.rs:2098
- 问题: `AsduTypeId::from_u8(asdu_type).unwrap_or(MSpNa1)` 使未知类型点以单点遥信入库,与真实点互相覆盖。
- 修复: 解析失败时跳过该帧并 `log::warn!`,不要兜成 MSpNa1。
- 测试: 补未知 type id 帧被跳过(不入库)的用例。

## P1-4 从站发送队列绕过 MAX_QUEUE_BYTES 无界增长 (fix(core))

- 文件: crates/iec104sim-core/src/slave.rs(17 处 `queue.lock().await.extend_from_slice(...)`,见 1673/1686/1700/1707/1739/1774/1799/1812/1872/1902/1960/2025/2045/2098/2892/2910/2990)
- 问题: 这些直接 `extend_from_slice`,无 `bounded_extend`(约 1580)的 4MB 上限,GI 批量上送/命令应答时对端读得慢可 OOM。
- 修复: 把这些路径统一改走 `bounded_extend`(或等价的有界入队),保留丢弃计数/告警。
- 测试: 现有用例保持通过;补一条超限丢弃的用例(如可行)。

## P1-5 日志热路径每条报文完整解析 (fix(core))

- 文件: crates/iec104sim-core/src/log_collector.rs:155-163(`enrich_detail` → `format_single_object_detail` → `parse_frame_full`)
- 问题: 收包线程对每一帧同步做完整解析 + hex_of,GI 高峰期拖慢收包。
- 修复: 把 `enrich_detail` 的解析从"收包即做"改为"按需(前端拉取展示时)做",或对已解析结果做缓存。保持对外返回的 detail 语义不变。
- 测试: 现有日志用例保持通过。

## P1-6 集群 evaluate 全段同步阻塞跑在 tokio worker (fix(cluster))

- 文件: crates/iec104master-app/src/scada_cluster.rs:457-707(`async fn evaluate`,体内零 await,含 ureq 3s×N + 仲裁 3s + 配置拉取 5s + SQLite 全量导入)
- 问题: 心跳 2s 一次,单次 evaluate 可占 worker 数秒~数十秒,阻塞协议路径。
- 修复: 把 evaluate 的同步主体(心跳 HTTP、配置拉取、SQLite 导入)整体移入 `tokio::task::spawn_blocking`(或改 async reqwest),async 外壳只做状态读写。
- 测试: 现有 cluster 用例保持通过。

## P1-7 服务层同步函数被 axum handler 直接调用 (fix(gateway))

- 文件: crates/iec104master-app/src/bin/scada_gatewayd.rs 路由(约 437 `/trend`、444 `all_status`、以及 config_changed 相关)
- 问题: `trend_query`(16×10s HTTP)、`all_status`(N×5s)、`config_changed`(SQLite+序列化)同步跑在 worker 上,而写路由(423/425/430)已包 `spawn_blocking_result`。
- 修复: 所有含 SQLite/ureq 的读 handler 统一包 `spawn_blocking_result`(52 行已有该 helper)。
- 测试: 现有 REST 用例保持通过。

## P1-8 SQLite 未设 busy_timeout,并发写 SQLITE_BUSY (fix(db))

- 文件: crates/iec104master-app/src/scada_db.rs:175(及 185 的第二处 PRAGMA)
- 问题: 全库仅 WAL+foreign_keys,无 busy_timeout;SOE 归档(每 200ms 事务)与配置写/集群导入并发写直接 database is locked,SOE 静默丢批。
- 修复: 两处 PRAGMA 批加 `PRAGMA busy_timeout=5000;`。
- 测试: 现有 db 用例保持通过。

## P1-9 集群配置同步丢 protocol 与 Modbus 参数列 (fix(db))

- 文件: crates/iec104master-app/src/scada_db.rs:1496-1518(集群 import_config 的 INSERT)
- 问题: 同步 INSERT links(17 参数)缺 protocol/modbus_slave_id/modbus_baud/modbus_data_bits/modbus_stop_bits/modbus_parity;INSERT points(12 参数)缺 modbus_area/modbus_data_type/modbus_byte_order。同步后 Modbus/IEC102/OPCUA 链路回退 iec104、点表映射清空 → HA 切换后按错误协议采集。
- 修复: 补全两处 INSERT 的列与参数(参照同文件 create_link 736-738 / create_point 811-812 的完整列)。
- 测试: 补集群同步后 protocol/modbus 列保留的用例(或现有 HA 用例扩展)。

## P1-10 后台任务 panic 后无人感知 (fix(runtime))

- 文件: crates/iec104master-app/src/scada_runtime.rs:978-988(`spawn_task`)+ 411/524 调用点丢弃返回值
- 问题: JoinHandle 被丢弃,panic 的 JoinError 无人观测,任务静默死亡但链路状态仍显示在线。
- 修复: 让 `spawn_task` 内部包一层(捕获 panic / JoinError 落 `log::error!`);或统一监督任务检查 is_finished 并触发 reconcile。至少保证 panic 可见。
- 测试: 现有用例保持通过。

## P1-11 SOE 归档通道无界 + 发送失败静默 (fix(runtime))

- 文件: crates/iec104master-app/src/scada_runtime.rs:241(unbounded)+ 820(`let _ =` 吞错)
- 问题: unbounded 通道在 SQLite 持锁/磁盘慢时 SOE 内存无界堆积;归档线程 panic 后 send 全 Err 且被 `let _` 吞掉 → SOE 永久丢失无告警。
- 修复: 改 `sync_channel(20_000)` + `try_send` 并统计 dropped 计数;send Err 时 `log::error!` + 递增计数器。
- 测试: 现有 SOE 用例保持通过。

## P1-12 Influx 写入失败整批(最多 2000 行)无条件丢弃 (fix(influx))

- 文件: crates/iec104master-app/src/scada_influx.rs:421-440(`flush`)
- 问题: `buf.clear()` 先于 match result,失败即丢整批,无重试。
- 修复: 失败时保留 buf 内容(或写磁盘 spool)下次循环重试;设最大保留上限,超限按 `dropped_lines` 计数丢弃。
- 测试: 现有 influx 用例保持通过;补失败重试/丢弃计数用例(如可行)。

## P1-13 配置同步加密双向 fail-open (fix(cluster))

- 文件: crates/iec104master-app/src/scada_cluster.rs:727-761(encrypt/decrypt_sync_payload)
- 问题: 加密失败回退明文、解密失败回退原文解析(750/753/759),令牌为空时也直接明文;revision 仅时间戳×1000+随机数,无签名无重放防护。
- 修复(保守分两步,先做 fail-closed):
  1. `decrypt_sync_payload` 解密失败/base64 失败/过短时返回 `Err`(不再回退原文);`encrypt_sync_payload` 加密失败返回 `Err`;
  2. `/api/cluster/config-sync`(gatewayd.rs:490-504)在集群未启用时直接拒绝明文(不再 `unwrap_or(body)`);
  3. (可选,本批不做)完整 HMAC+nonce+时间窗,留待后续。
- 测试: 补解密失败不再回退原文的用例。

## P1-14 遥控/总召/对时未做集群归属校验 (fix(gateway))

- 文件: crates/iec104master-app/src/scada_service.rs:606-660(send_gi/send_clock_sync/send_counter_read/send_control)
- 问题: 四个运行控制函数直接取活跃链路发送,未像 station_detail/list_link_status/trend_query 那样前置 `station_is_local`/代理;HA 所有权让出窗口内可双节点同时遥控同一 RTU。
- 修复: 四个函数统一前置 `station_is_local` 校验(本节点不拥有时返回明确错误;若项目已有 `owner_peer_of` 代理则代理)。
- 测试: 现有控制用例保持通过。

---

## 完成标准

1. `cargo test --workspace` 全绿(0 失败);
2. `cd master-frontend && npx vue-tsc -b && npm test` 全绿;
3. 每项独立提交,中文 commit;
4. 末尾填「pi 修复记录」并把 REVIEW_LOOP.md 顶部 `# STATUS` 改为 WAITING_REVIEW。

---

## pi 修复记录

> 批次: P1 后端 14 项(P1-1..P1-14),模型 deepseek/deepseek-v4-flash,2026-08-29。
> 全部独立提交,中文 commit;仅改任务书指定文件,未触碰时序库存储模式。

| 项 | 修复 | commit | 测试 |
|---|---|---|---|
| P1-1 | TLS 从站分派补 S 帧分支(`ctrl1&0x03==0x01` → observe_recv_sframe),与明文路径一致;新增诊断访问器 `SlaveServer::peer_ack_ssn` | `bec72ea` | 新增 `tls_sframe_ack_opens_k_window`(k=2 下 spontaneous 批量上送,主站 S 帧确认须把 ack_ssn 推进到 ≥500,无修复时卡 0);tls_e2e 全绿 |
| P1-2 | master.rs ×2 / slave.rs 明文+TLS ×2 的 `data.len() >= 12` 统一改 `layout.min_frame_len()` | `30dbc2c` | 现有 layout/master/slave 用例全绿 |
| P1-3 | 未知 ASDU 类型不再 `unwrap_or(MSpNa1)`,改为跳过 + `log::warn!` | `82582e2` | 新增 `unknown_asdu_type_frame_is_skipped_not_stored`(type=250 帧不入库) |
| P1-4 | 从站发送队列 17 处直接 `extend_from_slice` 统一改走 `bounded_extend`(4MB 上限,含 outcome.replies 逐帧、encode_segment_and_enqueue、ACT_TERM) | `59cdfdb` | 现有 slave/控制/GI 用例全绿 |
| P1-5 | `enrich_detail` 从收包热路径移到读取路径(get_all/get_recent/export 按需解析),对外 detail 语义不变 | `2114331` | log_collector 7 用例全绿 |
| P1-6 | `evaluate` 同步主体(心跳 HTTP/仲裁/配置拉取/SQLite 导入)整体移入 `spawn_blocking`,异步外壳 `evaluate_async` 仅投递 | `dfc2eb8` | scada_cluster 5 用例全绿 |
| P1-7 | `/trend`、`/status`(local+聚合)、`/cluster/config-dump`、`/cluster/config-sync` 读/导入 handler 统一包 `spawn_blocking_result` | `ac2ce3b` | 现有 REST/service 用例全绿 |
| P1-8 | 两处 PRAGMA 批补 `PRAGMA busy_timeout=5000;`(open 与 open_in_memory) | `e353d5d` | scada_db 用例全绿 |
| P1-9 | `import_config` 的 links INSERT 补 protocol/modbus_slave_id/baud/data_bits/stop_bits/parity,points INSERT 补 modbus_area/data_type/byte_order | `397912f` | 新增 `cluster_import_config_keeps_protocol_and_modbus_columns`(export→import 往返保留;无修复时 FAILED) |
| P1-10 | `spawn_task` 内包 `catch_unwind`,panic 落 `log::error!`(含消息),不再静默死亡 | `6bffef0` | 新增 `spawn_task_catches_panic_and_completes` |
| P1-11 | SOE 归档通道 `unbounded_channel` → `channel(20_000)`;`try_send` + 丢弃计数 `soe_dropped` + Full/Disconnected 告警 | `a3f88ab` | scada_runtime 用例全绿 |
| P1-12 | Influx `flush` 失败不再 `buf.clear()` 整批丢弃:保留 buf 重试,`MAX_RETRY_LINES=20_000` 上限丢最旧计数,`RETRY_BACKOFF=5s` 防紧循环 | `7bae91c` | 新增 `sink_retries_batch_after_failure_and_counts_drops`(先败 2 次后同批重试成功,ok_lines=2,dropped=0) |
| P1-13 | `encrypt/decrypt_sync_payload` 失败返回 `Err`(不再回退明文/原文);`/api/cluster/config-sync` 集群未启用直接拒绝(不再 `unwrap_or(body)`);pull_config 解密失败丢弃 | `1fa283b` | `sync_payload_encrypt_roundtrip` 更新:令牌不符/base64 损坏/过短均 Err |
| P1-14 | send_gi/send_clock_sync/send_counter_read/send_control 前置 `ensure_local_control`(station_is_local),非本节点返回明确错误,不做代理避免双控窗口扩大 | `3e1078f` | 新增 `cluster_control_gating_tests`(standby 拒绝 / 单机放行) |

### 验证结果

- `cargo test --workspace`: 全绿,0 失败(核心 200 + 应用 86 + 全部集成套件)。
- `cd master-frontend && npx vue-tsc -b`: 0 错误。
- `cd master-frontend && npm test`: 73/73 通过。
- 未触碰时序库存储模式;未改动任务书未提及模块(仅 slave.rs/master.rs/log_collector.rs/tls_e2e.rs + app 侧任务书指定文件)。
- 说明: P1-4 任务书列 17 处行号已因 P0 修复偏移,按当前代码逐一覆盖全部 `queue.lock().await.extend_from_slice`(明文读循环 15 处 + encode_segment_and_enqueue 2 处 + ACT_TERM 1 处)。

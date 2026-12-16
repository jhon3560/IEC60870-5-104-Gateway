# 跨仓静态审计 + codegraph 调用图专题报告

> 审计员：static-codegraph-auditor（task-13；只读，不改仓库）
> 报告路径：/tmp/audit/static-codegraph.md
> 脚本/原始输出：/tmp/audit/static/scripts/、/tmp/audit/static/out/
> 快照：SCADA HEAD `894123d`、IoT HEAD `0ab9d36`；codegraph 索引建立时间 2026-12-16 23:44:44（SCADA，5184 节点/19286 边）与 23:44:51（IoT，3495 节点/15573 边）。
> 注意：审计期间其它审计员在并行修改两仓（SCADA：master.rs/slave.rs/modbus/* 等；IoT：iot-cloud acl/http/lib、iot-edge remote/provision 等）。codegraph 索引反映基线快照；未修改文件的行号与当前一致，已修改文件在文中标注“基线/当前”。每条发现均给出可复现命令。
> 行号/路径以快照时源码为准；每节末尾给出可复现命令，原始输出在 /tmp/audit/static/out/。

## 0. 方法与工具版本

- **codegraph**（/home/wjl/.local/bin/codegraph，索引 version 1.5.0 / extraction 24；SQLite 直查 + CLI 交叉验证）
  - 脚本：`/tmp/audit/static/scripts/cg_lib.py`（源码解析：#[cfg(test)] 区域、#[test]/#[tokio::test]、async fn、trait impl 区间）、`cg_analyze.py`（调用图构建、跨 crate 桥接、入口 BFS、SCC、异步阻塞、死代码候选）、`queries.sql`（可复用 SQL）、`classify_dead.py`（死候选文本复核）、`dep_graph.py`、`osv_audit.py`、`osv_detail.py`、`tauri_cmds.py`、`route_check.py`、`clippy_parse.py`。
  - 输出：`out/cg-scada.txt/json`、`out/cg-iot.txt/json`、`out/codegraph-cli/*`、`out/osv-*.txt/json`、`out/shellcheck-*.json`、`out/semgrep-*.json`、`out/*clippy*.log`、`out/npm-audit-*.json`。
- **cargo/rustc** 1.97.1；clippy 在独立 `CARGO_TARGET_DIR=/tmp/audit/target-static(-iot)` 运行。
- **semgrep** 1.188.0（p/rust、p/security-audit、p/secrets、p/typescript、p/javascript、p/owasp-top-ten；离线指标关闭）。
- **ShellCheck** 0.11.0（pip shellcheck-py）；**npm** 22.23.1；**Python** 3.10.12。
- **依赖审计**：api.osv.dev 在本环境不可达；改用 OSV 官方 GCS 数据转储 `https://osv-vulnerabilities.storage.googleapis.com/crates.io/all.zip`（3316 条）本地匹配 Cargo.lock；npm 用 `npm audit --registry=https://registry.npmjs.org --package-lock-only`（npm 全量 dump 224MB 下载超时，未用）。
- 方法要点：codegraph 的原始入度 0 / calls 图存在大量假阴性与假阳性，因此先用源码解析过滤测试区、入口（main/Tauri command/route）、trait impl，再对未解析跨 crate 调用做**受控桥接**（只桥接 crate 前缀/明确模块路径/同文件 Self::，并记录置信规则），最后用**全仓文本引用复核**（prod vs test）与 CLI 抽查确认。所有“死代码”结论都经过人工 grep 复核。
- 说明：SCADA 的 `is_async` 字段只覆盖 JS/TS/Vue（143 个），Rust async fn 全部由源码正则识别（197 个生产 async fn）；IoT 的 `is_async` 全为 0，同样按源码识别（158 个）。这是 codegraph 提取器限制，不是代码问题。

## 1. codegraph 调用图专题

### 1.1 图规模与总体结果（可复现：`python3 scripts/cg_analyze.py scada|iot`）

| 指标 | SCADA | IoT |
|---|---|---|
| 节点/边（calls/refs） | 5184 / 19286（calls 7862, references 3070） | 3495 / 15573（calls 8868, references 1807） |
| 生产 fn/method（含 build.rs/bin） | 1027 | 1285（含 iot-e2e 测试支撑） |
| 测试 fn/method | 716 | 628 |
| 入口根（main / Tauri command / route / middleware） | 84 | 64 |
| 生产入口可达 fn | 612（60%） | 897（70%） |
| 测试入口可达 fn | 1378 | 1619 |
| 未解析 calls（src，全部失败） | 8579 | 6708 |
| 桥接成功的未解析调用（crate::/自 crate/模块别名/唯一名） | 201（内部前缀 89 + 其它 112） | 410（内部前缀 195 + 其它 215） |
| 仍未解析的内部前缀调用 | 31 | 100 |
| 死代码候选（入度 0 且无测试可达、无文本引用） | 18 | 78 |
| 仅测试可达（codegraph 视图） | 44 | 53 |
| 可达性未覆盖但文本有引用 | 144 | 168 |
| 生产调用环 SCC（>1） | 1（size 4，构造链假环） | 0 |
| calls 自环 | 68 | 31 |
| 生产 async fn（源码识别） | 197 | 158 |
| 异步阻塞候选条目 | 127 | 123 |

结论先行：**未发现真实的互相递归/锁环 SCC**；**未发现成片“从 main 不可达”的旧子系统**；codegraph 直接输出的“死代码/仅测试调用”列表噪声很大（见 CG-06），必须结合宏注册与文本复核。真正高价值的问题集中在**注册/接线层（Tauri generate_handler!、分组召唤 API 未暴露）**和**异步阻塞（TLS 写路径）**，另有一批低危死 helper。

### 1.2 发现（按严重性）

#### CG-01｜medium｜Tauri 命令 `send_raw_apdu` 未注册，前端 `RawSendDialog` 成为孤立组件 —— 原始报文发送功能整体未接线
- **组件/文件**：SCADA `crates/iec104master-app/src/commands.rs:884-924`（#[tauri::command] pub async fn send_raw_apdu）；`crates/iec104master-app/src/lib.rs:49-91`（generate_handler! 列表）；`master-frontend/src/components/RawSendDialog.vue:95`（invoke('send_raw_apdu')）；`master-frontend/src/types.ts:88-96`（RawApduRequest/RawSendResult）；核心 `crates/iec104sim-core/src/master.rs:1289`（MasterConnection::send_raw_apdu，被测试 audit_iec104_live.rs 使用）。
- **问题**：命令带 #[tauri::command] 且前端组件会 invoke，但 `generate_handler![]` 中没有 `commands::send_raw_apdu`；同时 RawSendDialog.vue 没有被任何组件 import/挂载（grep 全前端 0 处引用，dist 构建产物中也没有 send_raw_apdu）。CLI 侧同样无入口。结果：该功能在桌面壳与网关/UI 都不可用；若将来挂载对话框，点击发送会得到 “command send_raw_apdu not found”。
- **证据**：
  - codegraph：`codegraph callers -p /home/wjl/scada send_raw_apdu` 只返回自身（commands.rs:885）—— 内部 `guard.send_raw_apdu(...)` 的调用被实例方法解析错误地指回 Tauri 命令自身，形成自环，掩盖了“无外部调用者”（见 out/codegraph-cli/callers-send_raw_apdu.txt）。
  - clippy（`--all-targets`）：`commands.rs:885:14: warning: function send_raw_apdu is never used`、`commands.rs:633:12: struct RawApduRequest is never constructed`、`commands.rs:936:4: function parse_hex_payload is never used`（out/scada-clippy-cap.log）。这同时证明“Tauri 宏不会让未注册命令被视为已使用”。
  - 手工核对：`grep -rn send_raw_apdu` 仅 commands.rs:885/921、core master.rs:1289、audit_iec104_live.rs:164、RawSendDialog.vue:95；`grep -rn RawSendDialog master-frontend/src frontend/src shared-frontend` 为空；`grep -o send_raw_apdu master-frontend/dist/assets/*.js` 为空。
  - 复核时间点：commands.rs/lib.rs 未被并行审计员修改，仍可复现。
- **最小修复**：二选一：(a) 在 generate_handler! 加 `commands::send_raw_apdu,` 并在 DebugConsole/工具栏挂载 RawSendDialog（同时补 Tauri IPC 单测/构建验证）；(b) 若产品决定不做原始注入，删除命令+组件+types+core 包装（保留测试可改用 MasterConnection::send_frame）。建议同时加一条静态测试：解析 commands.rs 中所有 #[tauri::command] 名字，断言均出现在 lib.rs generate_handler! 中（或处于显式 allow 名单）。
- **状态**：已报告未修（只读审计，未改仓库）。

#### CG-02｜medium｜分组召唤 QOI 21..36 的“主站 API 已实现但零生产调用”，未暴露到任何 Tauri/REST/UI 入口
- **组件/文件**：SCADA `crates/iec104sim-core/src/master.rs:1105`（send_group_interrogation）、`1123`（send_interrogation_with_qoi）、`crates/iec104master-app/src/commands.rs:398-420`（send_interrogation 调 send_interrogation_with_qoi(common_address, None, cot)）、`commands.rs:507-530`（广播 GI 同样传 None）、`crates/iec104master-app/src/scada_service.rs:698-711`（send_gi 走默认 QOI 20）、`crates/iec104master-app/src/bin/scada_gatewayd.rs:484`（/stations/{sid}/gi）。
- **问题**：从站侧已支持 QOI 21..36 分组召唤（slave.rs 按 DataPoint.group 过滤），主站也新增了 send_group_interrogation；但生产代码里所有 GI 调用点都传 None（QOI=20 站召唤），没有任何 Tauri 命令/REST/HTTP 参数可指定组号。该能力只能在 Rust 库测试（gi_group_interrogation.rs）中使用，现场/UI 无法触达，属于“功能未接线”。文档 KNOWN_LIMITATIONS 只写了“主站有 send_group_interrogation / 点表需设组号”，未说明 UI 未暴露。
- **证据**：`codegraph callers -p /home/wjl/scada send_group_interrogation` → 仅 1 个测试函数（out/codegraph-cli/callers-send_group_interrogation.txt）；`callers send_interrogation_with_qoi` 6 个调用者，commands.rs:398/507 均传 None（源码核对）；tests/gi_group_interrogation.rs:75/84/103/104。
- **最小修复**：给 send_interrogation / 广播 GI / REST 增加可选 group 参数（或新增命令 invoke('send_group_interrogation')），校验 1..=16；或在文档/功能表中明确标为“仅库 API，UI 未暴露”。
- **状态**：已报告未修。

#### CG-03｜medium（与 lead/concurrency 关注点重合，仅补充调用图证据）｜async fn `send_async_frame` 的 TLS 分支在异步上下文阻塞写 + std::sync::Mutex + thread::sleep
- **组件/文件**：SCADA `crates/iec104sim-core/src/master.rs:1483`（async fn send_async_frame）；TLS 分支 1609-1636：`let mut stream_guard = mutex.lock()...`（std::sync::Mutex<MasterStream>）→ 循环 `stream_guard.write(...)`，WouldBlock 时 `std::thread::sleep(Duration::from_millis(2))`（1629），最长 2s（write_deadline，1615）。
- **调用链（codegraph + 源码）**：
  - Tauri async 命令 `commands.rs:680 send_control_command`（以及 send_interrogation:398、send_counter_read:463、send_broadcast_gi:507、send_broadcast_counter_read:548）→ MasterConnection::send_single_command/send_interrogation_with_qoi/… → `send_frame_with_event`（callers=9，out/codegraph-cli/callers-send_frame_with_event.txt）→ `send_async_frame`（callers=3：send_frame_with_event + 2 测试）。
  - 另外自动轮询/超时重发任务（scada_runtime 的 link_supervisor/通信循环）也会走到 send_frame→send_async_frame。
- **问题**：async fn 内持 std::sync::Mutex 并做阻塞 socket 写 + std::thread::sleep，最长可占住 tokio worker 2s；期间还持有 tokio send_lock，阻塞其它异步发送者/命令。TLS 流（native-tls）若被设为非阻塞则频繁 WouldBlock 走 sleep；否则在内核缓冲满时阻塞 write。与 lead/concurrency 已记录的问题一致，此处仅补调用图可达范围：**所有异步入口（Tauri 命令 + 自动轮询）都会触达**。
- **标准/依据**：Rust async 最佳实践（async 上下文不可阻塞/不可持 std 锁跨越 await/长阻塞）；IEC 104 的 t1 超时语义本身有 t1 上限（2s 写死在 TLS 分支，未与配置 t1 对齐，由并发审计员评估）。
- **证据**：`codegraph callers send_async_frame / send_frame_with_event`；`nl -ba master.rs | sed -n 1609,1636p`；clippy 未报 await_holding_lock（std Mutex 在 async 内被手动使用，非跨 await 持有）。当前工作树仍保留上述代码（并行审计员改动了 master.rs 其它区域，未改此分支）。
- **最小修复**：把 TLS 写路径改为异步（tokio-rustls 或专用写线程 + channel），或至少 `tokio::task::spawn_blocking` 包住整个 TLS 写（注意 send_lock/序号提交与回滚语义，不能在等待期间放别的发送者插队）；禁止在 async 里 thread::sleep。补一个“TLS 慢对端不阻塞其它命令/不阻塞 runtime”的回归测试。
- **状态**：已报告（已知问题，与 lead/concurrency 重叠）。

#### CG-04｜low｜死代码/未使用 helper（人工复核后的高置信清单；非已知限制）
以下均满足：生产/测试源码中除定义外无引用（grep -w 全仓核对）、codegraph 入度 0、不属于 trait impl/入口/框架注册；未发现由此导致的功能错误，属清理项与“未来漂移风险”。

**SCADA**
| 符号 | 位置 | 说明 |
|---|---|---|
| ClusterManager::http_post_json | crates/iec104master-app/src/scada_cluster.rs:394-407 | 集群其它路径各自内联 ureq agent；该封装无调用者（codegraph CLI: No callers） |
| DataCategory::monitor_categories / control_categories | crates/iec104sim-core/src/types.rs:575-599 | 无调用者（树/召唤按 is_control/硬编码处理，未用该 helper） |
| LogCollector::add_blocking / clear_blocking / export_text | crates/iec104sim-core/src/log_collector.rs:56-63、100-102、120-137 | 均无调用者（异步版本在用；export_text 无 UI/命令导出入口） |
| Ft12Frame::has_acd / has_dfc | crates/iec104sim-core/src/ft12.rs:170-180 | 仅 ft12.rs 自带单测使用；ft12_master.rs:646-678/749 另写了 frame_dfc 与内联 ACD 判断。核对位定义一致（PRM=0 + 0x20/0x10），无行为漂移；建议统一以免日后改一处漏一处 |
| encode_frame | crates/iec104sim-core/src/ft12.rs:279-285 | public 包装，无调用者（tests 只用 encode_fixed/encode_variable） |
| MasterConnection::subscribe_control_responses | crates/iec104sim-core/src/master.rs:1294-1296（基线 1275） | 无调用者；SbO 实际用 wait_for_response(broadcast rx) |
| AuthManager::session_count；RuntimeManager::station_ids；format_ioa / format_ioa_hex；Ft12Params::max_data；Ft12Stream::buffered | scada_auth.rs:305；scada_runtime.rs:319；tools.rs:34-41；ft12.rs:127、404 | 仅测试引用或完全无引用的小 helper |
| encode_point_frame | crates/iec104sim-core/src/slave.rs:2694-2700（基线 2489） | **已确认非问题**：源码注释明确“旧 NA-only 路径，保留作为备用入口（目前没人调用）”，且标了 #[allow(dead_code)]；已被 encode_point_frame_ex 取代 |

**IoT**
| 符号 | 位置 | 说明 |
|---|---|---|
| verify_down_task_signature | crates/iot-edge/src/remote.rs:788-796 | 生产验签在 remote.rs:411-439 内联重复实现（Base64 解码 + Ed25519 verify），该 public helper 连测试都未调用（注释说“测试/诊断用”）。核对两者算法/校验点等价（均 checks signing_bytes + Ed25519 verify，内联版额外回执/日志），当前无安全绕过，但存在双实现漂移风险；建议生产路径复用 helper 或删除它 |
| parse_down_task_topic | crates/iot-contract/src/lib.rs:218-238 | 仅 iot-contract 自带单测使用；edge 用 down_task_topic 精确比较，cloud 用 down_task_topic 构造 |
| TaskAction::requires_runtime_reload | crates/iot-contract/src/lib.rs:899-906 | 无调用者；edge 按 action 分支处理 |
| describe_config_value | crates/iot-edge/src/store.rs:441-453 | 无调用者（配置历史/差异展示未用） |
| log_config_summary | crates/iot-cloud/src/config.rs:1314-1326 | 无调用者（启动日志未输出摘要） |
| bind_listener | crates/iot-cloud/src/lib.rs:514-522 | 无调用者（main/run 另走 serve_with_listener/内联绑定） |
| run_broker_sync_async；sync_broker_now | crates/iot-cloud/src/acl.rs:650-653；service.rs:1607-1613 | 无调用者（http.rs 直接调 acl::run_broker_sync） |
| list_devices_by_owner | crates/iot-cloud/src/db.rs:688-694 | 无调用者 |
| CloudState::has_publisher / clear_publisher | crates/iot-cloud/src/lib.rs:372-378、381-387 | 仅测试用 has_publisher；生产用 *_for_gen 版本，旧版无调用者 |
| Shared::record_crc_error / record_unmatched / record_filtered / record_last_frame_rx_at | crates/iot-edge/src/state.rs:525-568 | 无调用者；旁路统计实际通过 sync_bypass_counters（state.rs:541）整批同步，所以状态页计数**不会**因此恒为 0（已核对 bypass.rs:480-520） |
| 其它小 helper（info） | CloudState::runtime_device_count/on_mqtt_publish、app_error_message、is_must_change_password_error、IngestOutcome::is_accepted/is_rejected、CloudConfig::is_dev、LinkState::is_fault、is_data_stale、DataPayload::has_good_point、list_template_views、BypassMachine::pending_len、BypassPipeline::machine_mut、Logger::capacity/throttle_window、StateStore::read_provision_marker/seen_tasks_path、_noop/_unused/_clock_type 等；iot-e2e 中未用测试 helper | — | 低价值清理；其中 iot-e2e 属测试支撑，不计入生产债 |

- **证据**：`out/cg-scada.txt / cg-iot.txt`（dead suspects 段）、`classify_dead.py` 复核输出、§6 复现命令。
- **状态**：已报告未修（清理项）。

#### CG-05｜low｜私有 helper 上残留 #[tauri::command] 属性（两个 App 的 path_is_allowed）
- **文件**：SCADA `crates/iec104master-app/src/commands.rs:1193` 与 `crates/iec104sim-app/src/commands.rs:1508` 的 `path_is_allowed` 是内部递归 helper（返回 bool，不是 IPC 命令），却带 #[tauri::command] 且未注册；tauri 宏会生成未使用的 __cmd__ 包装（当前未导致编译错误/警告）。易误导后续维护者以为它是 IPC 命令（也会干扰“命令注册完整性”静态检查）。
- **证据**：`tauri_cmds.py` 输出：master 33 个 #[tauri::command]、2 个未注册（send_raw_apdu、path_is_allowed）；sim 46 个命令、1 个未注册（path_is_allowed）；前端 invoke 名称与注册表比对：sim 无缺失，master 仅 send_raw_apdu 未注册且由孤立组件调用。
- **最小修复**：删除该属性；路径白名单逻辑保留并加单测（已有测试）。
- **状态**：已报告未修（低危）。

#### CG-06｜info｜调用环/自环/可达性假象与 codegraph 局限（结论 + 具体证据）
1) **SCC**：SCADA 仅 1 个 size=4 SCC（mqtt_loop → MqttConfig::mqtt_options → MqttSink::new → new_with_spool_dir → mqtt_loop），是构造/线程闭包链被静态图误当同步互调的假环（实际 MqttSink::new_with_spool_dir 在 std::thread 里 rt.block_on(mqtt_loop)，非递归）；IoT 0 个 SCC。未发现真实互递归/回调环。
2) **自环**：SCADA 68、IoT 31，均为实例方法解析伪影（如 DataPointMap::insert/get/len、Snapshot::is_empty、CloudState::platform、RawPipeline::on_bytes、PollLink::read_exact 等把同名方法解析到自己）。不是递归问题，但也说明 calls 边不可直接用于“函数调用自己”的判断。
3) **可达性假阴/假阳典型（均有源码反证）**：
   - `main → iec104master_app_lib::run` 为跨 crate 未解析（codegraph 把 lib.rs:run 标不可达）；我们按 crate 前缀桥接后可达。
   - `handle_incoming_publish`（iot-edge/src/uplink.rs:556）：codegraph `callers` 返回 No callers；实际在 uplink.rs:711 的 `tokio::select!` 宏分支内被调用 → 宏内调用漏解析，被误列“unreachable”。
   - `StationRuntime::dispatch`（scada_runtime.rs:763）：被 codegraph 标“仅测试可达”；实际 scada_runtime.rs:1581 `st.dispatch(...)` 在生产调用，仅因跨类型同名方法未解析。
   - `Ft12Stream::reset`：被判“死代码”；实际 ft12_master.rs:426/431 `self.stream.reset()` 生产调用，codegraph 未连边。
   - `send_gi`：因 LinkRuntime::send_gi / scada_service::send_gi 同名，桥接歧义导致 scada_service::send_gi 落到“仅测试可达”；实际被 gatewayd.rs:484 路由调用。
   - `guard.send_raw_apdu`（commands.rs:921）被解析成 Tauri 命令自身（自环）而非 MasterConnection::send_raw_apdu（master.rs:1289）。
4) **未解析内部调用规模**：SCADA src 中 8579 条 failed calls（绝大部分是 std/第三方方法）；其中内部前缀（crate::/workspace crate/Self::）约 120 条，桥接 80、剩 31（多为 `.map/.map_err/unwrap` 链式方法、serde/宏内部）；IoT 6708 条，内部前缀 295 条，桥接 195、剩 100（多为同样链式调用与测试中 iot_cloud::... 调用）。样例见 `out/cg-*.txt` unresolved 段与 queries.sql Q5。
5) **Tauri generate_handler! / route 注册不被 codegraph 建模**：SCADA 路由以闭包写在 router() 内（router 可达即覆盖），但 Tauri 命令完全靠宏列表注册，必须源码解析（见 CG-01、CG-05 与 tauri_cmds.py）。
- **建议**：把 cg_analyze.py（test 过滤 + 桥接 + 文本复核 + 注册表检查）纳入 CI/审计脚本；对 “dead” 结论必须走三步：codegraph 候选 → 文本引用（prod/test）→ 人工/运行时确认。
- **状态**：方法学结论（无需修代码）。

#### CG-07｜low/info｜IoT 异步链路中的同步 I/O/SQLite（设计取舍评估，未发现可远程触发的严重阻塞）
- **iot-cloud**：所有 DB 调用都是同步 rusqlite，且在 async handler/service 里直接执行（如 post_login → service::login → db::get_account_with_hash/insert_session/append_audit；post_admin_* → service::* → conn.unchecked_transaction；post_gateway_task → ops::issue_task_inner 等）。service.rs 文件头明确写了“DB 锁只在同步短操作内持有”；Argon2 等 CPU 重活已正确放 spawn_blocking（service.rs:189/199/203，alerts.rs:1121 webhook）；未发现 MutexGuard 跨 await（clippy 5 条均在测试，见 §2.1）。
  - 另：`acl::run_broker_sync` 虽为 async fn，但内部同步做 std::fs::read_to_string/write/rename/set_permissions/remove_file（acl.rs:489、284-318、402-414）并 await 子进程 reload（tokio::process）；管理变更（http.rs:571/613/628/647/666/686/702）会 await 它。单机试点规模下影响有限（<ms 级本地文件），但严格讲应 spawn_blocking；列为低危优化项。
- **iot-edge**：本地维护 Web 的 async handler 使用 std::sync::Mutex（Shared::lock、sessions）与同步 std::fs（MaintenanceStore::open_at → create_dir/atomic_write；config 读取等），supervisor 的 async 流程也落盘 status/log；运行在 2 worker 线程上。本地 Web 仅 127.0.0.1 + 单管理员操作，低风险；若未来提高并发/放大文件应搬 spawn_blocking。
- **SCADA（已核对排除）**：mqtt_loop / influx sink_loop 中确有同步 std::fs（InfluxSpool::append/peek/ack），但它们运行在专用 std::thread 的 current_thread runtime（scada_mqtt.rs:218-245 `scada-mqtt-sink`；scada_influx.rs:425-440 `sink_loop`），不阻塞主 tokio runtime；Tauri save_logs_csv/save_config/load_config 的 std::fs 为本地小文件；SlaveServer::start 的 std::fs::read + RSA 解析只在启动阶段。均不作为缺陷计数。
- **证据**：`out/cg-*.json` blocking_paths；源码核对（scada_mqtt.rs:218-245、scada_influx.rs:418-445、service.rs:6、189-203）；`grep spawn_blocking` IoT 仅 4 处（auth 路径 + alerts）。
- **状态**：已报告（低危/设计取舍，未修）。

### 1.3 入口可达性与“只被测试调用”复核结果
- SCADA：入口 84（6 个 main/build、31 个注册 Tauri command、路由/中间件/静态守卫）。未发现整块旧子系统不可达；smoke 校验：ws/静态守卫/缓存/集群路由均挂在 router() 上可达。核心库的 public API（SlaveServer::stop、MasterConnection::disconnect/connect、Iec102*Server::start 等）在 codegraph 里显示“仅测试可达”，但实际被 Tauri 命令或 scada_runtime 调用（跨 crate/同名解析漏边），**不是死代码**；具体如 MasterConnection::disconnect 被 scada_runtime 生产调用、SlaveServer::stop 被 sim-app commands.rs 调用。
- IoT：入口 64（2 个 main、iot-cloud CLI 子命令、60 个 route 引用）。真正“孤岛”集中在测试支撑(iot-e2e)与上面列出的 helper；生产关键链路（uplink/remote/supervisor/ingest/ops/alerts/acl）均可从 main/route 经桥接或源码复核到达。
- 跨层核对：SCADA gatewayd 50 条 .route 与 master-frontend 44 个 API 路径全部能匹配（route_check.py）；IoT cloud 33 条路由，前端为内嵌 assets.rs（内嵌 JS 字符串，文本核对渲染用 textContent/DOM API，无 innerHTML 拼接，grep innerHTML 仅命中注释）。
- **spawn/句柄**：两仓分别有 35/19 处 tokio::spawn，配套 JoinHandle/abort/通道控制 52/38 处；未做完整逐任务生命周期审查（由 concurrency 审计员覆盖）。本次未从调用图发现“spawn 后句柄丢弃且无取消/无退出条件”的新证据，不单独计 finding。

## 2. 静态扫描

### 2.1 Clippy（两仓；独立 target dir）
- **SCADA 基线直接失败**：`cargo clippy --workspace --all-targets` 在本次复跑中因 2 个 deny 级 `clippy::approx_constant` 编译失败：`crates/iec104sim-core/src/decode.rs:769:34`、`:885:34`（测试数据 `3.14f32`；decode.rs 未被并行修改）。CI（.github/workflows/test.yml）用 `-- --cap-lints warn` 绕过，且注释里的存量基线（122 条）已过时。使用 cap-lints 后全仓完成：141 条 warning 行（含重复/多 target），其中多为风格（too_many_arguments 10+、type_complexity、field_reassign_with_default 8、unnecessary_cast、doc_lazy_continuation 等）。
  - **高信号**：dead_code `send_raw_apdu / RawApduRequest / parse_hex_payload`（佐证 CG-01）；`commands.rs:972 unused variable layout`（wrap_i_frame 参数未用，ASDU 布局由 build_control_asdu 处理，无功能问题）；`influx_spool.rs:129/144 size assigned never used`（段大小仅在 append 内维护，下次通过 segments() 重读，无功能问题）；`scada_mqtt.rs:439 cursor 未用`（用 advance_by 代替）；`modbus/master.rs:62 partial_warn never read`、`rtu.rs:185 variant Bytes never constructed`（小清理项）。
  - **await_holding_lock 5 条**：全部为误报（我们做了最小复现验证：clippy 对显式 drop(guard) 仍会报）。生产 `scada_mqtt.rs:389` 在 392 行显式 drop(st) 后才在 409 行 sleep().await；其余 4 条在测试（scada_runtime.rs:2140/2154、modbus/master.rs:1483、tests/audit_legacy_iec102.rs:177）。不是真实跨 await 持锁。
  - 另：`scada_cluster.rs:649 preempt_delay_s never smaller than 0`（无符号判断冗余）；`master.rs:3331 deprecated tokio TcpStream::set_linger`（tokio 已弃用，SO_LINGER 阻塞 drop 的风险，配套 disconnect 逻辑由并发审计员评估）。
- **IoT**：完成且无 error；warnings 集中在：38× large Err variant、7× deprecated `rustls::crypto::ring::default_provider`（生产 3 处：iot-edge/src/tls.rs:165、iot-cloud/src/config.rs:1276/1305；rustls 0.23.49 已弃用该 API，提示未来升级注意，不是当前缺陷）、5× await_holding_lock（全在测试：remote_ops_tests 2400/2457/2562、alerts_tests 950、mqtt_tests 931）、4× too_many_arguments、3× 字面量 bool 断言、cli_tests:541 spawned process not waited（测试）。CI 只对 iot-contract 跑 -D warnings，其余非阻断。
- **状态**：已报告（流程/清理项）；未改代码。

### 2.2 Semgrep（1.188.0）
- 运行：两仓 Rust/TS/Vue/JS/shell/YAML，配置 p/rust、p/security-audit、p/secrets、p/typescript、p/javascript、p/owasp-top-ten（IoT 无 TS/Vue）。规则集默认跳过 tests/ 目录（故 SCADA 扫描 53 个 src .rs + 46 vue + 25 ts + 脚本/YAML；IoT 58 .rs），并有 22/15 个 Internal error/Timeout（大文件超时），结果**不完整**，仅作线索。
- 结果：SCADA 31 条 = github-actions-mutable-action-tag 20 + run-shell-injection 5 + temp-dir 4 + args 2；IoT 19 条 = unsafe-usage 11 + mutable-action-tag 3 + request-host-used 3 + args 2。
- 逐项评估：
  - **run-shell-injection（release.yml:360/367/371/385/390）**：在 run: 中直接插值 `${{ github.ref_name }}`（gh release edit/upload、node scripts/...）。仅拥有 tag 推送权限者可控制；属于 CI 加固项（改为 env: REF: `${{ github.ref_name }}` 再引 "$REF"），低危。
  - **github-actions-mutable-action-tag**：actions/checkout@v4、Swatinem/rust-cache@v2、dtolnay/rust-toolchain@stable、tauri-apps/tauri-action@v0 等用浮标签；供应链加固建议 pin SHA（低危，两仓均有）。
  - **temp-dir（influx_spool.rs:309、scada_auth.rs:353、scada_influx.rs:796、scada_mqtt.rs:575）**：全部位于 #[cfg(test)] 测试辅助函数，非生产代码 → 误报。
  - **args（scada_demo.rs:258、lib.rs:95、iot main.rs:8、iot-cloud main.rs:395）**：命令行参数解析/--background 判断，不用于安全决策 → 误报。
  - **unsafe-usage（IoT 11 处）**：iot-e2e/pty.rs 6 处（测试 PTY）、iot-edge provision.rs sethostname（CString::new 检查、len 正确，失败仅提示）、serial.rs flock/kill(pid,0)（pid 来自 lock 文件，u32→i32 仅用于存在性检查）、store.rs statvfs（CString::new + zeroed statvfs，安全）。未发现可利用的 unsafe 问题。SCADA 的 unsafe 仅 `unsafe impl Sync for MasterStream`（见 §2.4）。
  - **request-host-used（nginx iot-cloud.conf:48/93/97）**：48 是注释；93/97 是标准 proxy_set_header Host $host / X-Forwarded-For $proxy_add_x_forwarded_for；iot-cloud 仅读取 X-Forwarded-For 最右一跳与 X-Forwarded-Proto，未用 Host 生成绝对 URL/重定向（grep 核对）→ 低风险/误报。
- **结论**：semgrep 未发现新的高置信 Web/Rust 注入/XSS/密钥泄露；有效项为 CI 供应链加固与“测试专用 temp_dir”误报。

### 2.3 依赖审计（OSV crates.io 全量 3316 条 + npm audit；无 cargo-audit/deny 可用）
原始输出：`out/osv-scada-crates.txt`、`out/osv-iot-crates.txt`、`out/npm-audit-*.json`。按不同 advisory 去重后：

**Rust（SCADA Cargo.lock 666 包 / IoT 220 包）**
| 严重度 | 包/版本 | Advisory（去重） | 可达性评估 | 建议 |
|---|---|---|---|---|
| 高（上下文） | zip 4.6.1（仅 SCADA） | GHSA-m665-v7pm-7grj/CVE-2026-115905（critical，ZipStreamReader 双头差异/RCE）、RUSTSEC-2026-0367/0368/0369/0429（extract 符号链接/SUID/权限/abort）、GHSA-8hxf/… 等共 9 条 | 仅由 tauri-plugin-updater 2.10.1 引入；updater 仅在 Windows 分支 extract_zip 用 ZipArchive::extract（updater.rs:899-905），且在 verify_signature（minisign，updater.rs:712）通过后才 extract（719→794）。需要签名私钥泄露或恶意签名发布才可利用；Linux/macOS 不走该路径 → 实际风险中低，但 CVSS 标 critical | 升级 tauri-plugin-updater/zip（或至少确认 Windows 更新仅在签名校验后解压 + 限制临时目录） |
| 中（SCADA 锁偏旧） | rustls 0.23.42、rustls-webpki 0.103.13、webpki-root-certs 1.0.9、webpki-roots 0.26.11→1.0.9 | RUSTSEC-2026-0285/GHSA-2mjx（TLS1.3 跨加密级别握手消息，moderate）、GHSA-c8m5（Debug 泄露会话密钥）、GHSA-h2v8（Brotli 证书解压 DoS，非默认 feature）、GHSA-w44r（ServerHello 降级）、RUSTSEC-2026-0382（webpki 0.103.13 接受被不信任的 emSign 中间证书）、RUSTSEC-2026-0381/0383（内置根含 emSign G3） | SCADA rustls 用于从站 mTLS（私有 CA，不涉 emSign；TLS1.3 跨级别问题适用，影响协议合规/有限 DoS）、Tauri updater 的 reqwest/rustls-platform-verifier→webpki-root-certs 1.0.9（更新完整性另有 minisign，故主要是元数据/可用性）、ureq 集群 HTTPS→webpki-roots 0.26.11/1.0.9。**IoT 已升级到 rustls 0.23.49/webpki 0.103.17/webpki-roots 1.0.12（已修复这些项）** | 建议只需更新 SCADA Cargo.lock：rustls ≥0.23.46、rustls-webpki ≥0.103.16、webpki-roots/root-certs ≥1.0.10（并复核 tauri/reqwest 兼容） |
| 中（SCADA） | serde_json 1.0.151 | RUSTSEC-2026-0650（$serde_json::private::RawValue 绕过 128 深度限制导致栈溢出 DoS，2026-12-06 发布）、RUSTSEC-2026-0649（Map 中 RawValue 跳过校验）、RUSTSEC-2026-0659 | SCADA 解析不可信 JSON：HTTP/WS（gatewayd 多处 Json<serde_json::Value>，如 :412/440/535；未认证 /auth/login 为结构体 LoginReq 但其它需登录路由/WS/配置导入/Tauri 命令）；触发栈溢出会使进程 abort（DoS）。IoT 已是 1.0.157（已修） | 更新 SCADA lock 到 serde_json ≥1.0.157（纯传递依赖） |
| 低 | libsqlite3-sys 0.28.0（两仓，rusqlite 0.31） | RUSTSEC-2026-0459/CVE-2026-119375（SQLite<3.54 打开恶意 DB+同目录 WAL 页大小不一致时返回未初始化内存；AV:L，需要本地写文件） | 需本地攻击者放置数据库/WAL；本应用 DB 路径固定/受控，风险低 | 评估升级 rusqlite（需 libsqlite3-sys≥0.39；可能牵动 MSRV/接口），至少记录 |
| 低 | rsa 0.9.10（SCADA） | RUSTSEC-2023-0071/GHSA-4grx/GHSA-c38w（Marvin 时序攻击） | SCADA 仅用 rsa 解析/生成密钥（tls_key.rs），无远程解密的 oracle → 实际不可利用 | 低优先；升级到 0.10 需验证 API |
| 低（已知） | url 1.7.2/idna 0.1.5（opcua 0.12 硬依赖，SCADA） | RUSTSEC-2026-0592（Url::origin 嵌套 blob 栈溢出）、RUSTSEC-2024-0421/GHSA-h97m（idna，CI 已记录 P1-29） | OPC UA endpoint URL 来自配置而非远端输入 | 维持已知项；关注 opcua 升级 |
| 低/info | tokio 1.53.1（SCADA；IoT 1.54.2 已修）、cookie 0.18.1（Tauri）、glib 0.18.5（GTK）、event-listener 5.4.1（zbus）、rustix 1.1.4 | RUSTSEC-2026-0386（AsyncFd I/O safety）、RUSTSEC-2026-0594、GHSA-wrw7、RUSTSEC-2026-0221、RUSTSEC-2026-0486 | 当前代码未见直接触发面 | 随例行更新处理 |
| info（可达性澄清） | rustls-webpki 0.102.8（两仓，rumqttc 0.25.1 直接依赖） | GHSA-82j2/RUSTSEC-2026-0104（CRL BIT STRING panic，HIGH）、RUSTSEC-2026-0382 等 | 查看 rumqttc 源码：仅用于错误类型 `WebPki(#[from] webpki::Error)`，TLS 实际走 tokio-rustls→rustls；且这些 HIGH 需启用 CRL 校验（rustls 默认不用 CRL；Mosquitto 的 CRL 是 OpenSSL 侧）。**实际不可达**，但 cargo-audit 会报 | 可忽略或等 rumqttc 升级；在 CI audit 里加 allowlist 并写明原因 |

**npm（frontend / master-frontend / scripts）**
- 全量：frontend 与 master-frontend 各 17 条（1 critical、9 high、7 moderate）；scripts 6 条（4 high、2 moderate）。--omit=dev 后 frontend/master 仍报 5 high（vue 3.5.x/@vue/server-renderer、nanoid、postcss、source-map-js），scripts 0。
- 评估：`@vue/server-renderer` 的 XSS 仅影响 SSR；本项目是 Vite SPA（无 SSR），运行时不走 server-renderer；postcss/source-map-js/nanoid 属 vue 包携带的编译链（@vue/compiler-sfc 等）与构建期工具，不打进浏览器运行时；**critical cross-spawn** 是 Windows 下 dev/build 子进程命令注入（devDependencies 链），需本机运行不受信脚本/参数；vite 8.0.x/vitest 的任意文件读/开发服务器 WebSocket 漏洞只在运行 dev server 时暴露（默认 localhost）。**运行时风险低，构建/开发链风险中**。
- 建议：升级 vue ≥3.5.42、vite/vitest 到修复版并跑 `npm audit fix`/回归单测；CI 加 `npm audit --omit=dev` 只卡生产依赖（当前 5 high 需先升级 vue 才能清零）。

### 2.4 健壮性与敏感模式
- **SCADA unsafe**：仅 `unsafe impl Sync for MasterStream`（crates/iec104sim-core/src/master.rs:191）。评审：MasterStream 含 native_tls::TlsStream（非 Sync）；代码通过 `RwLock<Option<MasterStream>>` 共享，但 TLS 变体只经 `Arc<std::sync::Mutex<MasterStream>>` 访问（&MasterStream 的 Read/Write 对 Tls 返回 Unsupported，shutdown_tcp 只取 get_ref()）。当前用法可认为成立，但这是一个靠调用约定维持的 unsafe 承诺，任何未来对 &MasterStream 的 TLS 访问都会是 UB；建议用「TLS 流包在 Mutex 内的 newtype」或去掉 Sync 需求，并加注释/文档约束。列为 info/低。
- **panic!/unreachable!**：生产路径仅启动 fail-fast（gatewayd:692 日志 appender、:774 bind 失败）与 iot-edge modbus.rs:391 的内层 match unreachable（外层已穷举 6 个 DataType，实际不可达）；其它 grep 命中均为 #[cfg(test)]。未发现用户输入直达 panic!。
- **unwrap/expect**：协议/并发路径已有上一轮加固与专项审计（task-9/10/11），本次未做全量逐条；clippy 未启用 unwrap_used（默认不报）。抽样生产新代码未发现新 panic 面。已知文件锁/毒化路径多用 unwrap_or_else(into_inner)（IOT）。
- **日志泄密/凭据**：未发现生产日志打印密码/私钥/令牌（IOT 明确脱敏；SCADA 之前已做密码脱敏）。落盘缓冲明文、MQTT 无 TLS 等属 KNOWN_LIMITATIONS 已知项，不重复计入。
- **SCADA 关键点回归抽查（与 AUDIT_2026-12 对照）**：parse_hex_string 非 ASCII 校验仍在（tools.rs:6-23）；A3 的 data_handle 仍在（scada_runtime.rs:1043/1568）；N1 enqueue_i_frames 仍在（slave.rs:1815，调用 1514/1976）；N2/N3 observe_recv_iframe/observe_peer_nr 仍在（slave.rs:709/726）；M4 wait_for_response 仍在（master.rs:1358/1425）；S3 路径白名单两 App 一致（commands.rs:1194-1226 / 1508-1540）；spawn_blocking_result 在 gatewayd 42 处；IOA 越界校验/停站清 active_link 仍在。**抽查未发现回归**（系统性回归由 task-9/10/11/12 的动态测试覆盖）。
- **已知限制对照**：SAv5 未实现、MQTT 无 TLS、无 RBAC、会话无绝对上限、反代 XFF、无 cargo-audit CI、IEC102 签名不校验、OPC UA 无 Subscription、TLS 抓包需 root 等 —— 均与 KNOWN_LIMITATIONS 一致，未作为新 bug。IoT KNOWN_LIMITATIONS 中已列的 real 设备/RAUC/site 验收、OTA、SQLite 单机等同样未重复。

### 2.5 前端 / Tauri
- **CSP（两 App）**：`default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src ipc: http://ipc.localhost http://127.0.0.1:* http://localhost:* ws://127.0.0.1:* ws://localhost:*`。无内联脚本；connect-src 限制为本地/回环 + ipc（合理，因为桌面壳连本机 gateway）。缺少 object-src/base-uri/frame-ancestors（Tauri 场景风险低，可补 `object-src 'none'; base-uri 'none'` 加固）。
- **Capabilities**：master/sim 均只有 core:default、dialog:allow-open、dialog:allow-save、opener:allow-open-url；无 fs/shell 插件权限，IPC 暴露面小。opener:allow-open-url 未配 URL scope（Tauri 2 中允许打开任意 URL）；若无 XSS 风险可控，建议评估加 https/http scope。dialog 只开放 open/save（文件路径仍由 Rust 端 ensure_path_allowed 二次校验）。
- **Updater**：endpoints 为 https；pubkey 为 minisign 公钥（非空）；updater 先验签再安装（tauri-plugin-updater 2.10.1 源码核对：updater.rs:712 verify_signature → 719 install_inner）。dev 镜像 gh.carldai.cloud 为第三方代理（第一 endpoint 走代理拉 GitHub latest JSON）——供应链/可用性信任点，建议文档说明或改官方源；不属漏洞。
- **前端注入面**：全仓（frontend/master-frontend/shared-frontend）无 v-html/innerHTML/outerHTML/insertAdjacentHTML/document.write/eval/new Function/dangerouslySetInnerHTML（grep 仅命中注释）；仅 UpdateDialog 注释说明用纯模板无 v-html。IOT cloud 内嵌 assets 亦无 innerHTML（textContent/DOM API）。**与上轮结论一致**。
- **localStorage**：master-frontend/src/api/scada.ts:21-40 存 DAEMON_URL/DAEMON_TOKEN/SESSION_TOKEN；localStorage token 是 KNOWN_LIMITATIONS/security.md 已知项，不重复。
- **Tauri 命令/IPC**：见 CG-01/CG-05；master 未注册 2 个（1 真问题 + 1 helper 属性），sim 仅 helper 属性；前端 invoke 与注册表比对无其它缺失。
- **Tauri identifier**：com.iec104master.dev / com.iec104slave.dev（.dev 开发式标识）；正式发布前建议改稳定反域名，避免后续升级/配置目录身份变化（info）。
- **npm 供应链**：见 §2.3。

### 2.6 Shell 脚本
- 文件：SCADA 6 个（scripts/*.sh + deploy-templates/db/db-manage.sh）；IoT 14 个（scripts/*.sh + os/firstboot、os/hooks、os/verify、openwrt/sysv 等）。
- **ShellCheck**（-S warning）：SCADA 0 条；IoT 45 条（原始 JSON 在 out/shellcheck-iot.json）。分类：
  - SC2034 未使用变量（22 条，测试/工具脚本的 PROG/循环变量等）—— 无害。
  - SC1111 Unicode 引号（12 条）：位于中文提示/check 文案里（如 iot-realstack-acceptance.sh:411/950、iot-broker-selftest.sh:586/623、iot-qemu-e2e.sh:207、iot-cloud-broker-sync-e2e.sh:217），不在 grep 匹配模式中，仅提示文案；cosmetic。
  - SC2128/SC2178（iot-pki.sh:877-889）：同一变量名 out 在其它函数里是数组，而 chain_fail_reason 里是标量字符串；ShellCheck 按文件作用域误判。实际调用方传标量、展开正确 → **误报**（建议改名以消警）。
  - SC2164（iot-realstack-acceptance.sh:63 cd 无 || exit）：脚本用 set -o pipefail 且为验收脚本，失败可能继续在错误目录执行；低危，建议 cd ... || exit 1。
  - SC2011/SC1010（iot-os-build.sh:333/335）：find/ls|xargs 未 -0（产物名可控）与 log 文案中字面量 done 误判；无害。
  - SC2155（firstboot-test.sh:75）：local 赋值与命令替换合并掩盖返回码；仅测试脚本。
- **set 选项**：生产脚本 iot-pki.sh（:45 set -euo pipefail）、build-iot-edge.sh、iot-broker-reload.sh、iot-os-build.sh、iot-provision-bundle.sh、Buildroot hook、SCADA make_* / review_loop 均有 set -euo pipefail。自测/验收脚本（broker-selftest、cloud-sync-e2e、nginx-selftest、qemu-e2e、realstack）故意先 set -uo pipefail 收集失败后再 set -e；可接受。**低危提示**：deploy-templates/iot/os/firstboot/iot-firstboot.sh 仅 set -u（无 -e，首启生产脚本，失败可能继续）；deploy-templates/db/db-manage.sh 仅 set -e；scripts/test-update-proxies.sh 仅 set -u。建议生产脚本补齐 -euo pipefail。
- **危险模式扫描**：未发现 rm -rf 变量未校验（rm 目标为固定 OUT/test 路径或 mktemp 目录）；临时文件均用 mktemp（iot-broker-reload 用 mktemp 于目标目录 + 原子 mv）；无 curl|sh、chmod 777；eval 仅出现在自测脚本的 check "$2"（断言字面量，非外部输入）；PKI/私钥权限有 0600 检查；iot-provision-bundle 拒绝符号链接/绝对路径/..（Rust 侧亦有）。**未发现高危脚本问题**。
- **状态**：已报告（低危/信息项）。

## 3. Top 列表（按优先级）
1. **CG-01 medium**：Tauri `send_raw_apdu` 未注册 + RawSendDialog 孤立 → 原始报文发送功能完全未接线（clippy dead_code 独立佐证；可复现）。
2. **CG-02 medium**：分组召唤 QOI 21..36 主站 API 仅测试调用，Tauri/REST/UI 全未暴露。
3. **SEC-01 medium**：SCADA serde_json 1.0.151 栈溢出 DoS（RUSTSEC-2026-0650，解析不可信 JSON）。
4. **SEC-02 medium**：SCADA rustls/webpki/roots 依赖偏旧（RUSTSEC-2026-0382 emSign、rustls 0.23.42 多项；IoT 已修，SCADA 未跟进）。
5. **CG-03 medium（已知/重复）**：async fn send_async_frame TLS 分支持 std Mutex 阻塞写+sleep 2s，所有异步命令入口可达。
6. **SEC-03 中低（上下文）**：zip 4.6.1（tauri-plugin-updater，Windows 更新解压；9 条 advisory 含 critical，但受 minisign 前置校验约束）。
7. **CG-04 low**：死 helper/重复实现清单（SCADA 12+、IoT 15+；含 verify_down_task_signature 与内联验签双实现、ft12 has_dfc 与 frame_dfc 双实现）。
8. **SEC-07 info/流程**：SCADA `cargo clippy --all-targets` 基线本身失败（approx_constant deny），CI cap-lints 掩盖且基线注释过时。
9. **SEC-06 low**：npm 供应链（dev/build 链 17/6 条；critical cross-spawn 仅 Windows 构建期；vue SSR XSS 不适用 SPA）。
10. **SEC-04/05/09/10 low/info**：libsqlite3-sys 本地 CVE、rsa/tokio/cookie/glib 等、scripts 低危项、Tauri CSP/opener 加固、MasterStream unsafe Sync 约定。
11. **CG-06 info（方法论）**：codegraph 原始调用图不能直接当结论；Tauri 宏注册、tokio::select!、同名方法/跨 crate 调用需额外桥接与源码复核。

## 4. 建议修复顺序
1. 注册/挂载或删除 send_raw_apdu 功能（CG-01），加“所有 #[tauri::command] 必须注册”的静态测试。
2. 更新 SCADA Cargo.lock：serde_json ≥1.0.157；rustls ≥0.23.46；rustls-webpki ≥0.103.16；webpki-roots/root-certs ≥1.0.10；tokio ≥1.53.3（纯 lock 变更先验证兼容；若需改 manifest 由 lead 决定）。
3. 暴露分组召唤参数（CG-02）或明确文档降级。
4. 修复 TLS 发送异步阻塞（CG-03，与 concurrency 修复合并）。
5. 评估 tauri-plugin-updater/zip 升级（SEC-03）；npm 升级 vue/vite/vitest（SEC-06）。
6. 清理死 helper/统一 ft12 ACD/DFC 判断与任务验签实现（CG-04）；删除 path_is_allowed 的 #[tauri::command]（CG-05）；补 firstboot/db-manage set -euo、pin GHA action SHA（低危）。
7. 将 cg_analyze.py/tauri_cmds.py/OSV 脚本纳入 CI 或例行审计（CG-06）。

## 5. 未覆盖 / 局限
- 只读审计：未改任何仓库文件；所有“修复建议”未实施（除并行审计员另行修复的项）。
- 并发/锁序/取消/资源泄漏的系统性动态验证由 task-11（scada-concurrency）与 task-12（iot）覆盖；本报告仅从调用图角度补充可达链与静态证据。
- 协议标准符合性（104/102/Modbus/OPC UA/MQTT/Influx）由 task-9/10/12 专项覆盖；本报告不重复评估。
- semgrep 规则跳过 tests、且大文件超时（SCADA 22 / IoT 15 个 error），结果不完整；未运行浏览器 E2E 或 Tauri 运行时 IPC 动态验证。
- OSV crates 数据为 2026-12-16 左右转储；npm 使用官方 registry 的 audit API（未用 OSV npm dump）；SCADA/IoT 锁文件在审计期间未变。
- 行号：codegraph 索引建于 23:44（基线），部分文件被并行审计员修改后行号漂移；未修改文件的引用可直接复现，已修改文件在文中已标注“基线/当前”。
- 动态验证由协议/并发/IoT 审计员执行；本报告中的 clippy 基线失败来自复跑（decode.rs 未修改）。

## 6. 复现命令
```bash
# 1) 重新生成调用图分析（两仓）
python3 /tmp/audit/static/scripts/cg_analyze.py scada  > /tmp/audit/static/out/cg-scada.txt
python3 /tmp/audit/static/scripts/cg_analyze.py iot    > /tmp/audit/static/out/cg-iot.txt

# 2) 死代码候选文本复核
python3 /tmp/audit/static/scripts/classify_dead.py

# 3) codegraph CLI 抽查
codegraph callers -p /home/wjl/scada send_raw_apdu
codegraph callers -p /home/wjl/scada send_group_interrogation
codegraph callers -p /home/wjl/scada send_frame_with_event
codegraph callers -p /home/wjl/iot-gateway verify_down_task_signature
codegraph callers -p /home/wjl/iot-gateway handle_incoming_publish   # 0（实际 uplink.rs:711 有调用，宏内漏解析）
codegraph node   -p /home/wjl/scada send_raw_apdu

# 4) Tauri 命令注册/前端 invoke 对照
python3 /tmp/audit/static/scripts/tauri_cmds.py
python3 /tmp/audit/static/scripts/route_check.py

# 5) clippy（独立 target dir）
cd /home/wjl/scada && CARGO_TARGET_DIR=/tmp/audit/target-static cargo clippy --workspace --all-targets -- --cap-lints warn
cd /home/wjl/iot-gateway && CARGO_TARGET_DIR=/tmp/audit/target-static-iot cargo clippy --workspace --all-targets
#   -> SCADA 无 cap-lints 时在 decode.rs:769/885 因 approx_constant deny 失败

# 6) 依赖审计
python3 /tmp/audit/static/scripts/osv_audit.py crates /home/wjl/scada/Cargo.lock /tmp/audit/static/osv/crates-all.zip scada-crates
python3 /tmp/audit/static/scripts/osv_audit.py crates /home/wjl/iot-gateway/Cargo.lock /tmp/audit/static/osv/crates-all.zip iot-crates
python3 /tmp/audit/static/scripts/dep_graph.py
cd /home/wjl/scada/frontend && npm audit --registry=https://registry.npmjs.org --package-lock-only --json
cd /home/wjl/scada/master-frontend && npm audit --registry=https://registry.npmjs.org --omit=dev --package-lock-only --json
# 升级验证（不修改仓库时可在临时 clone 验证）：
#   cargo update -p serde_json --precise 1.0.157; cargo update -p rustls --precise 0.23.46 ...

# 7) shellcheck
cd /home/wjl/scada && shellcheck -f gcc -S warning scripts/*.sh deploy-templates/db/*.sh
cd /home/wjl/iot-gateway && shellcheck -f json -S warning scripts/*.sh deploy-templates/iot/os/*.sh deploy-templates/iot/os/*/*.sh > /tmp/audit/static/out/shellcheck-iot.json

# 8) 关键静态证据
grep -n 'send_raw_apdu' /home/wjl/scada/crates/iec104master-app/src/lib.rs /home/wjl/scada/crates/iec104master-app/src/commands.rs /home/wjl/scada/master-frontend/src/components/RawSendDialog.vue
grep -rn 'RawSendDialog' /home/wjl/scada/master-frontend/src /home/wjl/scada/shared-frontend
grep -n 'async fn send_async_frame\|thread::sleep(std::time::Duration::from_millis(2))' /home/wjl/scada/crates/iec104sim-core/src/master.rs
grep -rn 'verify_down_task_signature' /home/wjl/iot-gateway/crates --include='*.rs'
```

## 7. 产物清单
- 脚本：/tmp/audit/static/scripts/{cg_lib.py, cg_analyze.py, queries.sql, classify_dead.py, dep_graph.py, osv_audit.py, osv_detail.py, tauri_cmds.py, route_check.py, clippy_parse.py}
- 数据：/tmp/audit/static/out/cg-{scada,iot}.{txt,json}；out/codegraph-cli/*；out/osv-*；out/npm-audit-*；out/shellcheck-*；out/semgrep-*；out/*clippy*；out/cg-*.txt
- 本报告：/tmp/audit/static-codegraph.md

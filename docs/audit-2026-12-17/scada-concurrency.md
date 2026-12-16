# SCADA 并发 / 竞态 / 生命周期审计报告

- 审计员：concurrency-auditor（task-11；只读，未修改仓库源码 / Cargo.lock；脚本与证据全部在 `/tmp/audit/concurrency/`）
- 审计范围：`/home/wjl/scada` 全部 crate（`iec104sim-core`、`iec104master-app`、`iec104sim-app` 及其运行时/协议/北向/集群/鉴权/更新/Tauri 命令）
- 快照时间：2026-12-17 00:17（Asia/Shanghai）。**注意：审计期间其他审计员正在并行修改工作树**（`git status` 显示 master.rs / slave.rs / scada_runtime.rs / scada_mqtt.rs / scada_influx.rs / modbus / iec102 等 29 项改动，其中部分修改正好覆盖本报告复现的旧行为）；本报告在“状态”列与 第3节 明确区分“仍存在”与“工作树已并行修复（未提交）”。
- 方法：静态阅读 + codegraph（SQLite 直接查 nodes/edges/unresolved_refs，并用 CLI 交叉核对）+ 真实动态复现（gatewayd 进程、真实 TCP 模拟从站、外部 Rust harness、并发脚本）。未运行 TSAN/loom（环境成本高，见 第8节）；所有动态命令/输出脚本可重跑。
- 基线：`/tmp/audit-scada-test.log`（2026-12-16 23:48，32 个测试二进制）**493 passed / 0 failed / 2 ignored**；A3 回归（`data_flow_not_blocked_while_conn_lock_held`）、分组召唤、重连、TLS/mTLS 等基线通过。
- 复现环境：Linux x86_64 16 核；`target/debug/scada_gatewayd` 为 2026-12-16 08:01 构建。**由于并行审计员 00:07–00:13 修改了 master/slave/runtime/mqtt/influx，gatewayd 端到端测试跑的是修改前二进制**：对 C1/C2/C3/C4/C5 这些相关代码未改（或仅加 `require_startdt_con` 字段）的发现仍然有效；对 C6/C7/C8 另用 harness/当前源码核对；对已并行修复项单列 第3节。

---

## 1. 结论摘要（按风险排序）

| ID | 级别 | 状态 | 位置 | 问题（一句话） | 动态复现 |
|---|---|---|---|---|---|
| C1 | **high** | 未修 | `scada_auth.rs:163-221`、`scada_gatewayd.rs:355-357` | 登录限速 check-then-act 竞态：并发请求全部先通过限速检查再跑 Argon2，5/60s 与 30/60s 两级限速被放大 4–9 倍；Argon2 同步跑在 tokio worker 上，40 并发登录把 `/api/status` 延迟打到 1.1–3.8s | ✅ `login_probe.py` |
| C2 | **high** | 未修 | `scada_cluster.rs:692-718`、`scada_db.rs:1660-1664,1704`、`scada_service.rs:881-899` | 集群配置拉取用**网络调用之前**的 `local_rev` 做版本比较，慢拉取返回旧配置后无条件覆盖期间已同步的新配置；且 revision 非单调（并发修改时 24 次中出现 5 次回退） | ✅ `cluster_pull_race.py`、`cluster_probe.py` |
| C3 | **high** | 未修 | `scada_service.rs:319-327`、`scada_runtime.rs:324-350,436-495,543-691` | `delete_station` 先 `remove_station` 后删 DB，与并发的 `reconcile`（配置写/启停/集群）竞态：产生 UI 可见的幽灵 StationRuntime（DB 已无此站）和/或不可见的孤儿运行站（链路/仲裁任务继续连从站、发 GI、继续向 SOE/Influx/MQTT 分发） | ✅ `ghost_station_probe.py`、`ghost_points_probe.py`、`orphan_loop.py` |
| C4 | **high** | 未修 | `master.rs:674-706,940-1010`、`scada_runtime.rs:1507` | IEC104 主站建连在 async fn 内做阻塞 `std::net::TcpStream::connect_timeout` + 阻塞 TLS 握手；不可达链路会占死 tokio worker（20 条链路把 `/api/health` 阻塞 6.1s，单线程 runtime 心跳冻结整个 t0），且 `stop()` 不能取消在途连接（t0=10 时 stop 后仍“connecting” 9.4s） | ✅ `blocking_connect_probe.py`、`master_block_connect` |
| C5 | **medium** | 未修 | `scada_runtime.rs:584-614` | 活跃链路切换时发送首次 GI，同一 tick 又因 `last_gi=None` 命中周期 GI，启动/重连且 `gi_interval>0` 时同一毫秒连发两条 `C_IC_NA_1`；现有测试只断言“≥2 次/3s”，会被该重复掩盖 | ✅ `gi_probe.py` |
| C6 | **medium** | 未修（理论） | `master.rs:642-687,1013-1066` | 主站 teardown 只等 receiver 2s 即放弃，随后 `connect_inner` 把共享 `shutdown_flag` 复位为 false；若旧 receiver 超时后仍存活，可污染新一代共享 `ProtocolState`/`state_tx`（需 receiver 卡 >2s，未能构造触发） | ⚠️ 未复现（静态/时序推理） |
| C7 | **medium** | 未修 | `iec104sim-core/src/slave.rs:1572-1626` | 从站 accept 循环内联执行 TLS 握手（10s 超时）；一个只建 TCP 不发 ClientHello 的客户端可让所有正常 TLS/mTLS 客户端握手被阻塞 ~8s，可反复利用 | ✅ `tls_hol` |
| C8 | **medium** | 未修 | `iec104sim-core/src/slave.rs:1432-1540,1735-1770`、`iec104sim-app/src/commands.rs:179-221` | 对端不 ACK 时，周期上送任务在每点 `wait_window` 最长 1s；`SlaveServer::stop()` 等待 cyclic task，80 点即挂起 >4s（理论上 ~68s）；`stop()` abort 读任务还会把在途 GI JoinHandle 直接 drop（detach，不 abort），GI 任务继续跑且 `started` 未清 | ✅ `slave_stop_hang` |
| C9 | **medium/low** | 未修 | `iec102/ft12_master.rs:290-323,372-392` | FT1.2 主站串口直开，不接入 Modbus RTU 的进程级共享总线注册表；同物理串口被 2 条 102 链路或 102+Modbus RTU 同时使用时无互斥、字节交错且无告警；`cmd_tx` 为无界通道，慢表计/手动总召可无限积压 | ❌ 静态（无真实串口） |
| C10 | **medium/low** | 未修 | `commands.rs:276-284,309-327,350-388,680-873` | Tauri 命令层持 `connections` 读写锁等待 per-connection `tokio::Mutex`（`list_connections`、CAS flush 任务）；`connect_master` 持连接锁做阻塞 connect（t0 最长 30s），期间 list 占读锁、delete/create 等写锁全部阻塞 | ❌ 静态（需 Tauri 壳） |
| C11 | **low** | 未修 | `update.rs:61-126` | `install_update` 无互斥/进行中标志，两个并发调用可同时下载/安装/重启；`check_for_update` 先写 last_check 再联网（并发双查 + 失败也节流 6h） | ❌ 静态（需更新源） |
| C12 | **low** | 未修 | `scada_runtime.rs:556-562,652,674-691` | `ensure_arbiter` 只看 `arbiter_handle.is_some()`，任务因 panic 被 `spawn_task` 捕获退出后不会重建；与 `stop_all_links` 的 take/abort/notify 存在 mini 竞态，可能留下停止后仍运行的仲裁任务（叠 C3 使 StationRuntime 无法释放） | ❌ 静态 |
| C13 | **low** | 未修 | `scada_runtime.rs:780,867-896` | `dispatch` 持 `snapshot.write()` 做整段工程变换/未匹配记录，持 `soe_ring.write()` 期间调用 `push_soe`/`try_send`/`emit`；并行修复后 `push_soe` 满队列会同步落盘 I/O，阻塞 `all_status/station_detail` 读者与同站其他链路 | ❌ 静态（锁范围审计） |

**并行工作树已修复（不要重复计为新 bug，见 第3节）：**
- MQTT `LineSpool` 跨线程并发写坏段/游标（本报告 C-F5，旧二进制复现；当前工作树 `scada_mqtt.rs` 已加 `Mutex<LineSpool>` + PUBACK 后推进游标 + PUBLISH_BUDGET，并新增 `audit_legacy_northbound.rs` 用例）。
- Influx 满队列直接丢弃（C-F6，旧二进制复现 `droppedLines=39999`；当前工作树 `scada_influx.rs:486-520` 已改为满队列落盘，并新增用例）。
- 明文 TCP 控制帧/STOPDT 绕过 `plain_write_lock`（C-F10；当前工作树 `master.rs:1683-1705,1737-1750,1037-1045` 已用 `PlainWriter` 统一加锁）。
- `wait_for_response` 未匹配 CA（多 CA 单连接遥控确认串扰；当前工作树已加 `ca` 字段/匹配）。
- 但并行修复自身引入/残留了两条并发/顺序问题，见 第3.1节（R1 MQTT 新旧消息越序；R2 Influx 满队列落盘越序 + 采集任务同步盘 I/O）。

---

## 2. 详细发现

> 每条格式：位置 → 机制 → 依据/影响 → 证据（静态/codegraph/动态）→ 复现 → 最小修法 → 状态。
> 动态复现脚本都在 `/tmp/audit/concurrency/`，输出存 `/tmp/audit/concurrency/evidence/`。

### C1 [high] 登录限速 check-then-act 竞态 + Argon2 阻塞 tokio worker

- **位置**：`crates/iec104master-app/src/scada_auth.rs:163-221`（限速检查 164-184、Argon2 校验 185-203、失败记账 205）；`crates/iec104master-app/src/bin/scada_gatewayd.rs:355-357`（async handler 直接调用同步 `auth.login`）；`scada_auth.rs:242-284`（`change_password` 同样同步跑 Argon2 且无独立限速）。
- **机制**：
  1. `login` 在 `fails.read()`/`fails_by_ip.read()` 下只做“是否已达上限”检查，检查后释放锁，再执行 ~0.5–2s 的 Argon2 校验，失败后才在 `note_failure` 中 `write()` 递增。并发请求都在首次失败落账前通过检查，形成 classic TOCTOU 限速绕过（每个 (ip,user) 5 次/60s、单 IP 30 次/60s 都被突破）。
  2. `login` 是同步 CPU 密集函数，却在 axum async handler 里直接调用（没有 `spawn_blocking`/信号量），每个登录请求独占一个 tokio worker ~0.6s（默认 Argon2id 参数；现场低配网关更慢），并发登录即可把 HTTP/WS/协议任务全部饿死。
- **证据（静态/codegraph）**：
  - codegraph：`AuthManager::login` 的 caller 为 `router`（`scada_gatewayd.rs:353` 的 login 闭包）+ 单测；callee 含 `verify_password`/`verify_password_dummy`/`note_failure`；`note_failure` 唯一业务 caller 是 `login`，且只接受已失败的调用。
  - 限速检查与失败落账之间隔着 `verify_password`（无锁）；`change_password` 亦在 async handler 同步执行（`scada_gatewayd.rs:412-423`）。
- **证据（动态，旧二进制；auth 文件 12-15 后未改）**：`python3 /tmp/audit/concurrency/login_probe.py`（输出 `evidence/login_probe.out`）：
  ```text
  SEQUENTIAL same-user wrong logins:
    401 用户名或密码错误 x5 (每条约 0.57–0.62s)
    401 登录失败次数过多,请 60 秒后再试 x2   ← 串行基线下 6th 被限速
  CONCURRENT 40 same (ip,user) wrong logins elapsed=2.07s:
    20 (401, '{"error":"用户名或密码错误"}')
    20 (401, '{"error":"登录失败次数过多,请 60 秒后再试"}')
    Argon2-processed count (not rate-limited): 20     ← 应为 5
    /api/status latency samples: ... max=1.1463s       ← 基线 2–4ms
  CONCURRENT 50 distinct usernames same IP elapsed=4.58s
    45 (401, '{"error":"用户名或密码错误"}')
    5  (401, '{"error":"该来源登录失败过于频繁,请 60 秒后再试"}')
    processed: 45 limited: 5                           ← 单 IP 上限 30，被突破到 45
  ```
  另一次更重负载下（40 并发 + 40 次状态探测）`/api/status` 最大延迟 3.84s、40 次登录耗时 5.72s，证明 worker 被 Argon2 占死；`/api/status` 是 HTTP/WS 共用 runtime 的路径，真实网关上的协议任务/WS 心跳同样会被拖慢。
- **标准/影响**：OWASP ASVS 2.2.1/2.2.3 一类登录限速要求；并发绕过使暴破/CPU DoS 成本大幅下降。也解释了现场“多人同时登录时控制台卡住”的可能性。
- **最小修法**：
  1. 在锁内“预留一次尝试”（例如以 `fails` + `fails_by_ip` 的写锁内先做 check+increment，或维护 in-flight 计数），成功后再回滚/清零；单 IP 检查应先于 (ip,user) 检查。
  2. 把 `verify_password`/`verify_password_dummy`/`hash_password` 放进 `spawn_blocking`，并用全局 `Semaphore`（例如按 CPU 数 1–2 倍）限制并发 Argon2 数，避免饿死 reactor；`change_password` 同样处理并加限速。
- **状态**：已报告未修（`scada_auth.rs`、`scada_gatewayd.rs` 当前工作树未改）。

---

### C2 [high] 集群配置拉取用过期版本比较，慢拉取覆盖更新的 config-sync；revision 非单调

- **位置**：`crates/iec104master-app/src/scada_cluster.rs:692-718`（`local_rev` 在 692 读取；703 网络拉取 `pull_config`；704 用旧 `local_rev` 比较；705 调 `import_config`）；`scada_db.rs:1704`（`import_config` 无条件 DELETE 全部配置表并写入 dump）；`scada_db.rs:1660-1664`（revision 生成）；`scada_service.rs:881-899`（`apply_config_sync` 先读 `local` 再 import，存在窄窗口）；`scada_cluster.rs:224-231`（`update_config` 无串行化地 spawn `evaluate_async`，可与 `loop_run` 的周期 evaluate 并发）。
- **机制**：
  1. `evaluate()` 在 692 行读 `local_rev`，之后 `pull_config(&url)` 走同步 HTTP（ureq 5s 超时，可慢至数秒）。期间若有 `/api/cluster/config-sync`（或另一次 evaluate/配置同步）把更高 revision 的配置导入，等慢拉取返回时仍用**旧的** `local_rev` 比较（`dump.revision > local_rev` 成立），于是 `import_config` 无条件清空并写回旧 dump，**把更新配置覆盖**，DB revision 也回退到旧值。
  2. `bump_config_revision` = `timestamp_millis()*1000 + rand::random::<u16>()%1000`，同一毫秒内的并发 bump 可随机倒序（且跨节点时钟偏斜也会破坏顺序）；`config_changed` 里 bump 与 `export_config` 不原子，广播又是每个变更各 spawn 一个 `std::thread`，到达顺序不可保证。低 revision 的 dump 会被对端 `apply_config_sync` 或 `evaluate` 忽略，造成集群配置不收敛。
  3. `evaluate` 无互斥：`update_config` 每次配置保存都 spawn 一个 evaluate，可与心跳循环的 evaluate 同时跑；两个 evaluate 各自 pull/import 时也无“最新版本优先”保护。
- **证据（codegraph）**：
  - `ClusterManager::evaluate`（scada_cluster.rs:482）→ caller `evaluate_async`；`evaluate_async` 的 callers：`start`（211）、`update_config`（224）、`loop_run`（464）。
  - `ClusterManager::pull_config`（271）的 caller 只有 `evaluate`；callee 含 `decrypt_sync_payload`。
  - `Database::import_config`（1704）的 callers：`evaluate`、`apply_config_sync`（service:881）+ 测试；`config_revision`（1666）的 callers：`report`、`evaluate`、`export_config`、`apply_config_sync`；`bump_config_revision`（1660）的 caller 只有 `config_changed`（service:21）。
  - `unresolved_refs` 里 `cm.update_config` 来自 `save_cluster_config scada_service.rs:860`、`svc::apply_config_sync` 来自 `router scada_gatewayd.rs:557`（闭包未解析成 calls）；另注意 codegraph 同符号名 `update_config` 把 `save_influx_config/save_mqtt_config` 误连到 `ClusterManager::update_config`，已用源码核对，未采用该错误边。
- **证据（动态）**：
  1. **旧配置覆盖新配置**：`python3 /tmp/audit/concurrency/cluster/cluster_pull_race.py`（输出 `evidence/cluster_pull_race.out`）。节点 A rev=`1797437382975584`（A_STATION）、节点 C rev=`1797437384039076`（C_STATION）；B 的 peer 指向延迟 2.5s 才返回 A dump 的代理。B 在拉取进行中收到 C 的 config-sync 并应用，随后慢拉取返回 A 旧 dump 并覆盖：
     ```text
     A rev 1797437382975584 C rev 1797437384039076
     proxy saw config-dump pull: True
     config-sync C -> B: (200, None) local rev after sync: 1797437384039076 tree: ['C_STATION']
     AFTER slow pull: B configRev= 1797437382975584 (A rev= rA, C rev= rC) STALE_OVERWRITE= True
     B tree stations: ['A_STATION']
     B log tail:
       ... 配置落后(本地 0 < 对端 1797437382975584),从 http://127.0.0.1:59599 追赶
       ... 应用集群配置同步: rev 0 -> 1797437384039076
       ... config_synced: 应用同步配置 rev 1797437384039076
       ... config_synced: 配置同步自 http://127.0.0.1:59599 (rev 1797437382975584)
     ```
     最终 B 的 DB revision 回退到 rA、站点从 C_STATION 变回 A_STATION —— 旧配置覆盖新配置，且新配置的变更丢失。
  2. **revision 非单调**：`python3 /tmp/audit/concurrency/cluster/cluster_probe.py` Part 1（24 个并发 point create 时轮询 sqlite `config_rev`）：
     ```text
     point creates ok: 24 observed config_rev values: 25 distinct: 25
     observed sequence: [1797437313771802, 1797437313937087, 1797437313967595, 1797437313953430,
       1797437314123224, 1797437314182056, 1797437313994650, ...]
     DECREASES observed: [(...967595,...953430), (...182056,...994650), ...] count: 5
     final configRev: 1797437314479276 max observed: 1797437314479276
     ```
     其中 5 次出现 revision 严格回退（同一毫秒内随机尾数倒序）。
  3. **apply_config_sync 的 check-then-import 窄窗口**：6 轮 × (12×D2 + 12×D1) 并发 POST 未复现旧覆盖（DB `conn` 锁使两次锁之间仅几条指令）；仍属 TOCTOU，只是概率远低于 evaluate 的网络窗口（见 第7节）。
- **标准/影响**：HA 集群配置一致性 / 防脑裂的配置同步基础。覆盖发生后，节点间长期处于不同配置（甚至采集到已删除/旧站点），直到下一次配置变更或手工同步；与 revision 回退叠加会“越同步越旧”。
- **最小修法**：
  1. 在 DB 层增加原子接口 `import_config_if_newer(&dump, min_rev) -> bool`：在同一 `conn` 锁 + 事务中读取当前 revision、比较后要么导入要么忽略；`evaluate`、`apply_config_sync`、所有 import 路径统一走它（不用调用方传入的旧 `local_rev`）。
  2. revision 改为严格单调：在 DB 事务内 `new_rev = max(current_rev + 1, now_ms * 1000 + ...)` 或 SQLite AUTOINCREMENT/独立序列；`bump` 与 `export_config` 在同一锁/事务内取快照；广播改单线程/有序队列或带 revision 重试。
  3. 给 `evaluate` 加互斥（例如 `tokio::Mutex` 或 DB 侧 lease），避免 update_config/loop_run/start 重叠执行。
- **状态**：已报告未修（`scada_cluster.rs` 8 月后未改；`scada_db.rs`/`scada_service.rs` 当前工作树未改）。

---

### C3 [high] 删除子站 vs reconcile 竞态：幽灵 StationRuntime / 不可见孤儿链路继续采集

- **位置**：`crates/iec104master-app/src/scada_service.rs:319-327`（`delete_station` 先 `remove_station` 再 `db.delete_station`）；`scada_runtime.rs:324-336`（`get_or_create` 在 map 中插入/复用 StationRuntime）；`340-343`（`reconcile` 先同步 `get_or_create` 再 spawn 异步任务）；`436-495`（`reconcile` 任务读 DB、start/stop link）；`543-553`（`start_link` 插入新 LinkRuntime、spawn supervisor、ensure_arbiter）；`556-653`（arbiter 任务持 `Arc<StationRuntime>`）；`674-691`（`stop_all_links` 只停当前快照里的链路，保留 map 条目）。
- **机制**：`delete_station` 的顺序是“先从运行 map 移除并停旧链路 → 再删 DB”；任意并发的配置写/启停/集群 reconcile 会在此时调用 `RuntimeManager::reconcile` → `get_or_create` 把 StationRuntime **重新插入 map**（即使 DB 行随后被删），并 spawn reconcile task。两种坏结果：
  1. reconcile task 读 DB 时行已删 → `stop_all_links()`，但不会把已重新插入 map 的条目移除 → **幽灵站**：`/api/status`、`/api/stations/{sid}/detail` 有它，`/api/tree`（DB）没有，永不清理。
  2. reconcile task 在 DB 删除前读到行并执行 `start_link`（或 `start_link` 发生在 `remove_station` 取 links 快照之后）→ 新建的 `LinkRuntime`+supervisor+arbiter 未被停止；`ensure_arbiter` 任务持有 `Arc<StationRuntime>`，于是该站对象永远不释放，supervisor 继续连从站、收数据、经 `dispatch` 写入 SOE/Influx/MQTT；而它已不在 `stations` map 中 → **不可见孤儿正在采集**。
  - 旧的 `remove_station` 也只 `stop()`（置 flag/notify）而不 join supervisor/arbiter，新链路可与旧 supervisor 短暂并存，增加窗口。
- **证据（codegraph）**：
  - `RuntimeManager::remove_station`（346）caller 仅 `delete_station`（service:319）；callee `stations.write().remove` → `stop_all_links`。
  - `RuntimeManager::get_or_create`（324）callers：`reconcile`（340）、`start_all`（354）。
  - `RuntimeManager::reconcile`（340）callers（16 个业务入口）：`create_station`、`set_station_enabled_by_id`、`set_station_enabled`、`create_link`、`update_link`×2、`delete_link`、`set_link_enabled`、`create_point`、`update_point`、`delete_point`、`bulk_create_points`、`save_params`、`apply_config_sync`、`import_points_csv`、`delete_station_points`；+`StationRuntime::reconcile`（436）被 `ClusterManager::evaluate` 调用 3 处。
  - `StationRuntime::start_link`（543）caller `sync_link_entries`（501）→ `reconcile`；callee `spawn_task(link_supervisor)`、`ensure_arbiter`；`ensure_arbiter` 唯一 caller `start_link`（它在任务里 `st.clone()` 持强 Arc）。
- **证据（动态）**（均使用旧二进制；runtime 仅新增字段，逻辑未变）：
  1. `python3 /tmp/audit/concurrency/ghost_station_probe.py`（最简：16 个并发 `POST /api/stations/{rowid}/start` + `DELETE`）：
     ```text
     SCENARIO1 sequential delete: (200, None) status: [] tree stations: []
     SCENARIO2 concurrent start x16 + delete: delete=(200,None) start200=15 start errs=[(500,'{"error":"记录不存在: 子站 2"}')]
     after 3s: /api/status = [('GHOST', True, None, [('LGHOST','stopped')])]
     /api/tree stationIds = []
     /api/stations/GHOST/detail = 200 ok
     ```
     即 DB 已删、tree 为空，但 status/detail 仍显示 GHOST（enabled=true、link 状态 stopped）。
  2. `python3 /tmp/audit/concurrency/orphan_loop.py`（24 并发 start + delete，逐轮检查从站连接/GI 事件）：
     ```text
     ITER 1..4: ghost_ui=[] live_orphan=False
     ITER 5: ghost_ui=['G5'] live_orphan=False
     ITER 6: ghost_ui=['G5'] live_orphan=False
     ITER 7: ghost_ui=['G5'] live_orphan=True late_GI=2 open=[]
       LIVE ORPHAN EVIDENCE:
        /api/status entry: []
        DB tree stationIds: []
        /detail status: 500 activeLink= {"error":"子站 G7 未在运行"}
        events after delete: [(0.28, 'accept', 8), (1.28, 'GI', 8), (1.28, 'GI', 8)]
     ```
     删除后 0.28s 从站仍收到新连接、1.28s 收到两条 GI（该孤儿站对 status/detail 完全不可见，继续采集）。
  3. `python3 /tmp/audit/concurrency/ghost_points_probe.py`（更贴近现场：8 个并发 `POST /api/points` 写点表 + `DELETE` station）：
     ```text
     ITER 1..3: clean/ghost_ui=[] live_orphan=False
     ITER 4: delete=200 points_ok=5 ghost_ui=['P4'] live_orphan=True late_GI=1 open=[5]
       events after delete: [(1.88, 'GI', 5)]
       /detail: 200 {'stationId': 'P4', 'name': '', 'activeLink': None, ...}
     ```
     即普通“保存点表同时删除子站”就能触发：幽灵站 + 删除后 1.88s 仍收到孤儿链路 GI + 连接 5 仍打开。
     - `evidence/ghost_points.out` 重跑：**10/10 轮全部留下幽灵站**（P1…P10 累积出现在 `/api/status`，DB tree 始终为空；该轮未触发 live_orphan）。`evidence/orphan_loop.out` 重跑：ITER4 复现 live orphan —— 删除后 `/api/status` 显示 `G4 enabled=true activeLink=LG4(online)`、DB tree 为空、`/detail` 200；删除后从站 +0.97s/+0.97s/+1.97s 收到 3 条 GI，连接 9 打开。
  - 说明：单线程顺序删除是干净的（SCENARIO1：1.5s 内连接关闭、status=[]）；触发条件是并发配置变更（多管理员/集群 reconcile/批量导入/启停）与删除重叠。同一根因也解释了第一步 gw3 首轮即触发（status_len=1、open_conns=[(2,2)]、late_GI=2）。
- **影响**：已删除站仍在采集并向 Influx/MQTT/SOE 落数据（现场“删了子站还有数据/告警”）；幽灵站让 UI 无法自愈；孤儿 StationRuntime/arbiter/supervisor 持有 Arc 直到进程重启；若重新创建同 station_id，会复用幽灵对象，参数/点表状态可能残留。
- **最小修法**：
  1. 引入 tombstone/代际：`remove_station` 先把 station_id 记入 `removed` 集合并从 map 移除，再在 DB 删除**之后**停止并清理；`get_or_create` 若发现 tombstone 或 DB 无行则不注册/直接返回空。
  2. 用每站生命周期锁（`reconcile_lock` 同时保护 remove）串行化：`delete_station` 持有该站 `reconcile_lock` 做 remove+DB delete，或 DB 先删再 `remove_station`，并让所有 reconcile 在锁内重新检查 DB 行存在性；`reconcile` 任务结束前若发现 DB 无行，应显式从 map 移除自己（仅当 map 中仍是同一 Arc）。
  3. `start_link`/`ensure_arbiter` 记录 supervisor/arbiter JoinHandle；`stop_all_links` abort+join（或至少 abort supervisor 并清空 handle），确保 stop 后的新启动不会逃逸；arbiter 使用 `CancellationToken`/stop flag 且检查 `stop_all_links` 代际。
- **状态**：已报告未修（`scada_service.rs`、`scada_runtime.rs` 相关逻辑当前未改）。

---

### C4 [high] IEC104 主站 connect 阻塞 tokio worker，且 stop 不可取消（含 TLS 握手阻塞）

- **位置**：`crates/iec104sim-core/src/master.rs:674-706`（`async fn connect_inner` 内直接 `std::net::TcpStream::connect_timeout`）、`940-1010`（`create_tls_stream` 同步 `native_tls` 握手）、`crates/iec104master-app/src/scada_runtime.rs:1507`（`link_supervisor` 里 `conn.connect().await`，`1510-1516` 才进入 `stop` select）、`1179-1182`（`stop()` 只置 flag+notify，不 abort supervisor）。
- **机制**：
  1. `TcpStream::connect_timeout` 与 `TlsConnector::connect` 都是阻塞 API，却被包在 `async fn` 里在 tokio worker 上执行。每个不可达/慢握手的链路会独占一个 worker 最长 `t0` 秒（`StationParams` 默认 `t0=30`！）；多条链路或全站断网时 16 个 worker 很快被占满，HTTP/WS/鉴权/北向/其它协议任务全部排队（“事件循环冻结”）。
  2. `link_supervisor` 在 `conn.connect().await` 期间不 select `stopped_signal`，`stop()` 无法打断阻塞 connect：停用/改配置/删除子站后旧 supervisor 仍卡在 connect（最多 t0），链路状态停在 Connecting；反复改配置还会叠加新的阻塞任务。
  3. `send_async_frame` 的明文写也在 async 内做阻塞 `write_all`；TLS 分支在 async 内锁 `std::sync::Mutex` 并 `std::thread::sleep(2ms)` 重试（最多 2s 写截止），与同 worker 的任务争用；`disconnect`/`teardown_streams` 里也可能同步等锁/写 STOPDT。
- **证据（codegraph）**：
  - `MasterConnection::connect_inner` caller `connect`；callees 含 `teardown_streams`、`create_tls_stream`；`unresolved_refs` 明确记录 `TcpStream::connect_timeout from connect_inner master.rs:680`（当前行 694，旧树行号 680）。对比 codegraph 对 `ClusterManager::evaluate_async` 正确识别了 `tokio::task::spawn_blocking`（scada_cluster.rs:479），说明该处是显式阻塞业务却未 offload。
  - `MasterConnection::create_tls_stream` caller `connect_inner`；其 `connector.connect`、`std::fs::read` 均为同步；`receive_loop`/`receive_loop_mutex` 已是 `spawn_blocking`（connect_inner 内部），但 connect 本身不是。
  - `LinkRuntime::stop` 仅由 `stop_link/remove_link/stop_all_links` 调用；`link_supervisor` 由 `start_link` spawn，handle 未保存（`spawn_task(link_supervisor(...))` 返回值丢弃），无法 abort。
- **证据（动态）**：
  1. `python3 /tmp/audit/concurrency/blocking_connect_probe.py`（gatewayd 旧二进制；master connect 逻辑当前相同）：
     ```text
     PhaseA create link: 200 ok
     PhaseA state before stop: [('LBLK1','connecting','连接中')]
     PhaseA stop returned in 0.013s -> 200 None
     PhaseA state timeline after stop: [(0.0,'connecting','连接中'), (9.4,'stopped','已停止')]   ← t0=10；stop 后 9.4s 才真正停止
     PhaseB created 20 stations w/ t0=8; firing 20 concurrent create_link + health probes...
     PhaseB 20 create_link completed in 6.40s; latencies=[6.37, 6.35, ..., 0.1, ...]
     /api/health probe: [(0.01,200,0.0), (6.4,200,6.14)]   max health latency: 6.14s
     ```
     即 20 条指向黑洞 10.255.255.1 的 IEC104 链路把 HTTP 服务冻住 6.14s（/api/health 基线 0.0s）；t0=8 也足以冻住全部 16 worker；默认 t0=30 时更严重。
  2. 外部 harness `master_block_connect 2 10.255.255.1`（`current_thread` runtime，源码级隔离）：
     ```text
     t0=2s ip=10.255.255.1 connect_elapsed=2.005s heartbeats_queued_during_connect=0 first_heartbeat_after_connect=Some(2.005s)
     （对照本地拒绝连接：connect_elapsed=395µs，first_heartbeat_after_connect=99ms）
     ```
     心跳任务在整个 connect 期间一次都没执行。
- **影响**：现场“网络闪断/多条 RTU 不可达 → 整个网关 Web/API/WS 无响应”；停止/删除子站/改配置不能及时生效；重连风暴叠加放大；小核数网关（现场 ARM/x86 低配）尤甚。也与 C6（teardown 依赖共享 flag）相关。
- **最小修法**：
  1. 改用 `tokio::net::TcpStream::connect` + `tokio::time::timeout`；TLS 握手用 `tokio-native-tls`/`tokio-rustls`，或至少整段 `connect_inner` 的阻塞部分放进 `spawn_blocking`（但需可取消令牌）。
  2. `LinkRuntime` 保存 supervisor 的 `JoinHandle`，`stop()` 里 abort（并让 connect 阶段也 select `stopped_signal`，或使用可取消的 connect future）；`stop_all_links` join 后再清理。
  3. 限制并发重连（全局重连信号量/退避抖动），避免几十条链路同时阻塞。
- **状态**：已报告未修（`connect_inner` 当前仍用 `TcpStream::connect_timeout`；其他审计员只改了明文写锁/STARTDT 兼容开关，未动 connect 模型）。

---

### C5 [medium] 活跃切换 + 周期 due 同 tick 双发总召（启动/重连/切换）

- **位置**：`crates/iec104master-app/src/scada_runtime.rs:584-614`。`was_active != active` 分支（584-594）在 `is_initialized()` 时立即 `send_gi()`；同 tick 随后（608-613）`p.gi_interval>0` 且 `last_gi=None`（`unwrap_or(true)`）又发一次 `send_gi()`；`last_gi` 只在周期分支赋值，首召/手动 GI（service `send_gi`）不更新。
- **证据（动态）**：`python3 /tmp/audit/concurrency/gi_probe.py`（`giInterval=60`，假从站在 STARTDT 后回 M_EI_NA_1）：
  ```text
  after 4s: connections=1 open=1 GI frames=2 at offsets=[0.974, 0.974]   ← 同一毫秒两条 C_IC_NA_1
  manual gi: (200,'null') → GI total after manual: 3 offsets: [0.974, 0.974, 4.008]
  ```
  （另一次输出：`[0.988,0.988]`，同样双发。）
- **影响**：对标准/严格子站，重叠总召通常会被当作新的激活（或被拒/忽略），造成重复 ACT_CON/重复全量上送、增加 RTU 与网络负担；从站模拟器会 abort 前一次 GI 任务只保留第二次；主站无“在途 GI”状态，重叠 GI 的数据与 ACT_TERM 可能交错。现有回归测试 `periodic_gi_repeats_with_gi_interval_1`（scada_runtime.rs:2767-2892）只断言 3s 内 `>=2` 条 `C_CI_NA_2`，会被首轮双发满足，存在假阴性（不能证明周期总召真的在重复）。
- **最小修法**：把首召/周期/手动 GI 统一到一个“发送并记录 `last_gi`”路径（发送首召时也更新 `last_gi`，或周期 due 用独立 `next_gi_at`）；维护每站/每 CA 在途 GI（或至少在 `gi_interval` 内去重）；测试改为“去除首召后仍按周期增长”或断言相邻 GI 间隔。

---

### C6 [medium，未动态复现] TLS/明文主站 teardown 超时后的代际竞态

- **位置**：`crates/iec104sim-core/src/master.rs:642-671`（`teardown_streams` 等 receiver 仅 2s，超时后 JoinHandle drop 而任务 detach）、`687`（`connect_inner` 复位共享 `shutdown_flag=false`）、`1013-1066`（`disconnect` 同样 2s 超时；state 已是 Disconnected 时提前返回，不清 `shutdown_flag`/不 join）、`1801-1900`（TLS receiver 与 send 共用 `Arc<Mutex<MasterStream>>`、共享 `protocol`/`state_tx`）。
- **机制**：旧 receiver 若因竞争 `tls_stream_mutex`（发送侧写截止 2s 的 sync 写）或慢 TLS 读而在 2s 内未退出，teardown 会放弃等待并清空 `stream`/`tls_stream_mutex`，随后 `shutdown_flag` 被新一次 `connect_inner` 复位为 false。旧 receiver 仍持有旧 stream Arc 与**同一个** `protocol`/`state_tx`：其退出路径 `state_tx.send_replace(Disconnected/Error)` 可覆盖新连接的 Connected 状态，或把旧连接残帧写入新 `ProtocolState`（N(S)/N(R) 错乱），触发 supervisor 误判断链/重连循环。`LinkRuntime` 每次重连会 new 一个 `MasterConnection`（限制影响面），但 Tauri 的 `connect_master/disconnect_master/delete_connection` 复用同一实例，且 `interrogate_period_s>0` 时可同时存在 periodic poller 持 `tls_mutex`。
- **为何未动态复现**：TLS receiver 已在 socket 上设 nonblocking + 5ms sleep，正常 shutdown_tcp 后立即读错退出；需构造 receiver 在 2s 内拿不到 `tls_mutex` 且发送侧 hold 2s 的极端组合；已在日志/代码上审核无更直接触发。标记为**理论风险/待复现**。
- **最小修法**：给每次连接加 generation/epoch（receiver 在写 `state_tx`/`protocol` 前校验 epoch；或在 teardown 超时后仍设置旧 epoch 失效），不要复用共享 `shutdown_flag`；disconnect/teardown 确保 abort+join receiver；状态通道/ProtocolState 按连接代际新建。
- **状态**：未修；未动态复现。

---

### C7 [medium] 从站 TLS 握手内联在 accept 循环：单个慢/恶意客户端阻塞所有 TLS 客户端

- **位置**：`crates/iec104sim-core/src/slave.rs:1548-1630`（accept 循环内 `handshake`，TLS 路径 `tokio::time::timeout(10s, handshake).await` 后才回到 `listener.accept()`；`1572-1626`）。当前工作树此段未改（只改了协议处理/cyclic started 等）。
- **证据（动态）**：`/tmp/audit/concurrency/tls_hol_probe.py` + harness `tls_hol`（PKCS12 自签证书，TLS 从站）：
  ```text
  raw stalling client connected at t=0, sending nothing
  legit TLS handshake completed after 7.85s (tcp_connect=0.000s)
  STARTDT response bytes: 68040b000000680e0000000046010400010000000000
  ```
  正常 TLS 握手应 ~毫秒级；一个只建 TCP 不发 ClientHello 的客户端让第二个合法客户端握手等了 7.85s。攻击者每 ~9s 重连一次即可让 TLS/mTLS 从站长期拒绝服务。
- **影响**：模拟器从站/演示环境开启 TLS（尤其双向 mTLS 现场调试）时，被单个异常 TCP 连接卡住所有主站；与主站侧连接超时叠加造成误判。
- **最小修法**：accept 后立即 `tokio::spawn` 每连接任务做握手（保留 10s 超时 + 并发握手数上限/信号量），accept 循环只负责 accept/登记；或使用 `TlsAcceptor::accept` 的异步任务队列。

---

### C8 [medium] 从站 stop() 等待 cyclic 任务（不 ACK 对端可挂起数分钟）；GI 任务随读任务 abort 被 detach

- **位置**：`crates/iec104sim-core/src/slave.rs:1432-1540`（cyclic task 每点 `wait_window(&seq, cyclic_k).await`，1s 超时才放行；仅 select 顶部检查 shutdown flag）、`1735-1770`（`stop()` 先 `notify_one`，abort server_handle/readers，然后 `if let Some(h)=self.cyclic_handle.take() { let _ = h.await; }`）、`1996-2000 / 2597-2601`（在途 GI `interrogation_tasks` 只在正常退出/STOPDT 时 drain abort；`stop()` abort 读任务时局部 map 直接 drop，JoinHandle 被 detach；`started` 仅在 STOPDT 清）。
- **证据（动态）**：harness `slave_stop_hang 80`（当前 `slave.rs` 源码构建，80 点、cyclic enabled 100ms、客户端只发 STARTDT 不回 ACK）：
  ```text
  STOP_HUNG: slave.stop() did not return within 4s (npoints=80, client never ACKs, cyclic sender stuck in per-point wait_window 1s)
  ```
  80 点 × ~1s ≈ 68s；现场点数更多时可达数分钟。模拟器 Tauri `stop_server` 在 `servers.write()` 锁内 await `stop()`（`iec104sim-app/src/commands.rs:179-203`，`delete_server` 208-221 同样），期间列表/启停/点表/配置等所有 IPC 被冻结；`stop()` 返回后端口才能重建。
  - 相关：`stop()` abort 读任务 → 读循环末尾的 `for (_,h) in interrogation_tasks.drain() { h.abort(); }`（2597）不会执行；在途 GI 任务（`run_interrogation`）在 `started` 仍为 true 时继续跑 `wait_window`/enqueue 到已无 writer 的旧队列（最长每帧 1s），直到走完所有点；旧队列上限 4MB 才开始丢弃；任务持有 Arc 直到结束。当前并行修复在 `enqueue` 里加了 `conn_started` 二次检查（1515-1520），能防“STOPDT 后新帧入队”，但不阻止已 detach 的 GI 任务继续空转以及 stop 等待 cyclic。
- **最小修法**：`wait_window` 接受 shutdown/stop 通知（或 cyclic 内层循环每点检查 `shutdown_flag` 并 break）；`stop()` 使用 `tokio::select!`/带超时的 join，或在 abort 后不等待内层长循环；把每连接 `interrogation_tasks` 提升到 server 级可取消集合，`stop()` 时全部 abort；stop 时把各连接 `started` 置 false。

---

### C9 [medium/low，静态] IEC102 FT1.2 串口未接入共享总线；命令队列无界

- **位置**：`crates/iec104master-app/src/iec102/ft12_master.rs:290-316`（`tokio_serial::SerialStream::open` 直开，无进程级注册表、无跨链路互斥）、`372-392`（`enqueue_read` 写入 `mpsc::unbounded_channel`）、`319-323`（per-connect unbounded channel）。对照 `modbus/rtu.rs:216-245` 的 `open_bus` 注册表（路径+参数→Weak<RtuBus>；每事务独占总线）。
- **机制/影响**：
  - 同一个 `/dev/ttyS*` 被两条 `iec102_ft12` 链路（或 102 与 `modbus_rtu`）同时配置时，各自 open 同一个串口并独立写帧；RS-485 半双工总线上无仲裁/互斥，字节流会交错，且没有任何告警；`validate_link_args` 无法感知跨链路冲突。Modbus 侧已专门实现进程级共享总线（B4/B5），FT1.2 没有同等保护，属于同类问题的遗漏。
  - `cmd_tx` 无界：人工/周期总召、REST 触发都向通道塞 ASDU；poll_loop 串行处理（每次请求可能因 `timeout=15s`、`max_retries=3`、`max_frames=32` 在慢表计/断链上耗时很久），积压的旧总召命令不会合并/过期，恢复后依次执行一批过期请求，内存无上限。
- **建议修法**：把 FT1.2 串口打开并入 `modbus::rtu::open_bus` 同一注册表（或抽出通用 `SerialBus` 注册表，key=路径+参数，事务级 `tokio::Mutex`）；`cmd_tx` 改为有界（如 32）并做“同 CA/类型只保留最新”的合并；`validate_link_args` 无法跨链路检查时至少在启动/注册表冲突时拒绝并告警。
- **状态**：已报告未修（当前并行修改只修了 FT1.2 协议细节，未加共享串口总线；无真实串口，动态未验证）。

---

### C10 [medium/low，静态] Tauri 命令层持全局 connections 锁等待连接锁；connect 持连接锁阻塞

- **位置**：`crates/iec104master-app/src/commands.rs:276-284`（CA debouncer flush 任务：`state.connections.write().await` 内 `c.connection.lock().await`）、`371-388`（`list_connections`：持 `connections.read()` 遍历并 `conn_state.connection.lock().await`）、`1286-1295 / 1378-1385`（save/load config 同样）、`309-327`（`connect_master` 持 per-conn 锁执行阻塞 `connect()`，最长 t0=30s）、`350-367`（`delete_connection` 需 `connections.write()`）。
- **机制**：所有路径的锁序都是 `connections → connection`（未发现反向，因此不是 ABBA 死锁），但把“等待 per-conn 锁”放在全局锁内：
  - 某连接正在阻塞 connect（t0 最长 30s，见 C4）或执行 SbO（连接锁持有最长约 10s，commands.rs:791-865 直接 `conn.lock().await.send_control_with_sbo_event(...)`）时，前端周期轮询 `list_connections` 会占住 `connections.read()` 等连接锁 → 之后 `delete_connection`/`create_connection`/CA flush 的写锁全部排队；用户想删除卡住的连接也删不掉（需等 connect 超时）。
  - `connect_master`/`disconnect_master` 本身不持 connections 锁（已修过），但 `connect()` 的 blocking 行为让 per-conn 锁长时间不可用，放大上述问题。
- **最小修法**：任何路径都先在 `connections` 锁内 clone `Arc<Mutex<MasterConnection>>`/状态快照，释放后再 `lock().await`；`list_connections` 可先取 `info` 快照或 try_lock 跳过忙连接；`connect` 移入 `spawn_blocking`/异步 socket；`delete_connection` 先移除 map（已做）再异步 disconnect，不等待 connect。
- **状态**：已报告未修（`commands.rs` 当前未改）。

---

### C11 [low，静态] 更新检查/安装无互斥（并发 install、TOCTOU 节流）

- **位置**：`crates/iec104master-app/src/update.rs:61-96`（`check_for_update`：先 `write_str(KEY_LAST_CHECK)` 再 `updater.check().await`）、`98-126`（`install_update` 无进行中标志/互斥，直接 check→download_and_install→`app.restart()`）；`84-88`（`install_id` 读-改-写）。
- **机制**：两个并发 `install_update`（前端双击/重试/其他 IPC 调用）都会各自下载并安装，可能互相覆盖安装包、同时触发重启；`check_for_update` 的 last_check 写在前、网络检查在后，两个并发检查都通过节流，且检查失败也会被记录为已检查（随后 6h 自动检查被节流）。`snooze_update` 两次独立写 key，读到一半状态可能不一致（低影响）。
- **建议**：安装用 `tokio::sync::Mutex` 或 `AtomicBool` 做单飞（失败可重置）；last_check 在检查成功（或明确结果）后写；snooze 两 key 合并为一个 JSON。
- **状态**：已报告未修（静态；需更新服务器，未动态验证）。

---

### C12 [low，静态] 仲裁任务句柄不感知“已退出/panic”，且 stop 与 ensure_arbiter 有赋值竞态

- **位置**：`crates/iec104master-app/src/scada_runtime.rs:556-562`（`ensure_arbiter` 仅判断 `handle.is_some()`）、`652`（spawn 后写 handle）、`674-691`（`stop_all_links` take handle→abort→notify→清 active_link）。
- **机制**：
  1. `spawn_task` 用 `catch_unwind` 捕获任务 panic 后结束任务（日志记录），但 `arbiter_handle` 仍保留一个已完成 JoinHandle；之后 `start_link`/`reconcile` 调 `ensure_arbiter` 会直接 return，站的总召/对时/计数量/周期快照永久停止，而链路仍显示 Online。触发需要 arbiter 内 panic（如某把 std 锁被毒化后 `.unwrap()`），属低频但一旦发生不可自愈。
  2. 并发 `start_link`→`ensure_arbiter` 与 `remove_station`/`reconcile`→`stop_all_links`：stop 可能在 ensure_arbiter 完成 `spawn` 之前/之后 take 到旧/空 handle；由于 notify_waiters 不存储 permit，若新任务尚未进入 select 等待就 notify，随后 handle 被写入且不再被清理 → stop 之后仍有一个 arbiter 运行，并持有 `Arc<StationRuntime>`（与 C3 的孤儿叠加）。
- **建议**：`ensure_arbiter` 在锁内检查 `handle.is_finished()` 并在任务退出时清 handle；stop/ensure 用同一把锁或 generation 编号；arbiter 首行检查 stop flag/代际，避免 stop 后重生。
- **状态**：已报告未修（低概率；与 C3 同源修复可一并覆盖）。

---

### C13 [low，静态] dispatch 持锁范围过大（snapshot / soe_ring），叠加北向落盘 I/O 会阻塞状态查询

- **位置**：`crates/iec104master-app/src/scada_runtime.rs:763-924`（`snapshot.write()` 780-863；循环中取 `unmatched.write()` 799/811；`soe_ring.write()` 867-896 内调用 `soe_tx.try_send`、`influx.push_soe`、`emit`；之后才 `push_point`/emit Data）。
- **机制**：`dispatch` 在 `snapshot.write()` 内做 30k 点工程变换 + 未匹配记录；`soe_ring.write()` 内做广播/北向 `push_soe`。并行修复后 Influx 满队列的 `push_soe` 会在调用线程同步 `append` 落盘（文件 open/write/目录扫描），于是持 `soe_ring` 写锁做磁盘 I/O；同时 `all_status`/`station_detail` 需要读 `snapshot`/`soe_ring`，会被拖慢；同站其他链路 dispatch 也需等 `snapshot.write()`。未发现 ABBA（`station_detail` 先 snapshot→point_table 后释放再读 soe_ring；dispatch 先 snapshot 后释放再 soe_ring；`all_status` 顺序 stations→links→snapshot/point_table），但属于可观测的锁持有过长。
- **建议**：`snapshot` 复制/分批处理或缩短临界区；`soe_ring` 只做内存入队，把 `soe_tx.try_send`/`influx.push_soe`/`emit` 移到锁外；北向落盘改为异步/专用线程或批量（见 R2）。
- **状态**：已报告未修（低；静态锁范围审计）。

---

## 3. 并行工作树已修项与复核（防止重复计数 / 发现回归）

> 以下项目在本审计动态复现时使用的是修改前二进制/源码，但截至快照时间，其他审计员已在**未提交工作树**中修复。对每条给出：旧行为证据 → 当前实现位置 → 并发复核结论/残余风险。

### 3.1 R1 [medium，当前工作树新引入/残留] MQTT 修复中“spool 批次未确认期间仍发布内存新消息”，破坏旧消息优先顺序

- **位置**：`crates/iec104master-app/src/scada_mqtt.rs:488-570`（当前未提交版本）。`let mut spool_more = false` 每 tick 重置（490）；只有 `pending_spool_cursor.is_none()` 才取下一批 spool（494）；`pending_spool_cursor` 在 QoS1/2 或 `TryRequest` 时被设置（562-564）；随后下一步 `if !spool_more && failed.is_none()`（575）会从内存 `rx` 取**更新的**消息用 `try_publish` 发出。
- **机制**：当盘上积压 > PUBLISH_BUDGET（256）或 `try_publish` 撞到 requests channel 满（`rate_limited`），本 tick 只发出部分旧 spool 行并设 `pending_spool_cursor`、`spool_more=true`；下一 tick `pending_spool_cursor` 非空跳过 spool，且 `spool_more` 重新为 false → 立即发布内存队列里的新消息。结果：**新消息先于尚未补发的旧 spool 消息到达 broker**，违背函数注释“旧消息先出”和文档“恢复后按序补发”；且 QoS1/2 的 `outstanding_acks` 把新旧消息混在一个计数里，若新消息确认先到/断连，spool 游标推进时机会被推迟或误判（不会丢，但重复/顺序乱）。
- **复核建议**：只要 `pending_spool_cursor.is_some()` 或盘上仍有未发完批次（`spool_more` 跨 tick 保持），就不要进入内存队列发布分支；或把内存新消息在 spool 未清空时统一落盘（append 到 spool 尾部）。补一个“盘上积压 300 行 + 内存 100 行，broker 逐条 PUBACK”的测试，断言 broker 收到顺序严格按旧→新，且 PUBACK 计数与游标匹配。
- **动态**：未动态验证（需重新构建当前工作树 master-app；避免占用共享 target 影响其他审计员）。属于并行修复的并发/顺序残余，非旧 bug 重复。

### 3.2 R2 [low/medium，当前工作树残余] Influx 满队列落盘导致的写序反转 + 采集线程同步磁盘 I/O

- **位置**：`crates/iec104master-app/src/scada_influx.rs:486-520`（`try_send` Full 时把**当前最新一条** `item_to_line` 后 `spool.append`；此时通道里还有更早的 20k 条未消费）、`539-615`（sink_loop 每轮先 `replay_batch` 盘上积压，再 `recv_timeout` 新数据）。
- **机制**：
  1. 队列满时落盘的是“比通道中旧数据更新”的条目；恢复后 sink 先补盘上 spool（新），再从通道取旧 → 写入 Influx 的行时间序/到达序反转；注释也承认“严格时序无法保证”。对依赖 Influx 时间序的查询/补发语义有影响（虽带 ts，通常按时间查询可自洽，但“按序补发”承诺不成立）。
  2. `try_send` 现在在**调用方线程**（`StationRuntime::dispatch`，即每条链路 supervisor 的 async 任务内）同步执行 `spool.append`（每次 open/write/flush + `segments()` 目录扫描 + `enforce_cap()`），30k 点大 GI + 后端慢时每条溢出都走盘；实测旧版 40k 溢出即造成明显停顿，修复后会把链路 supervisor 卡在同步文件 I/O 上（期间不处理新数据 tick/stop 信号），并持有通常用于 `push_point/push_soe` 的 spool 锁（竞态窗口短，但会阻塞同站/其它站 dispatch 的溢出路径）。
- **建议**：满队列只做内存标记/快速入队到一个“溢出通道”，由 sink 线程批量落盘，保持生产者无盘 I/O 且顺序正确；或在 `dispatch` 批量收集后一次 append。命中容量上限时确保 pending 计数由 sink 对账（当前增量加减可漂移，靠 periodic `refresh_pending` 修正）。
- **注**：旧版“满队列直接丢”已由 N-5 修复，本报告旧二进制动态证据（`influx_full_probe.py`：`droppedLines=39999, spooledLines=20001, raw=20001/60000`）证明修复必要性；不将 N-5 计为新 bug。

### 3.3 已修项清单（本审计旧版本复现 → 当前工作树修复）

| 项 | 旧行为动态证据 | 当前工作树修复 | 并发复核 |
|---|---|---|---|
| MQTT 落盘缓冲并发损坏（原 C-F5） | `spool/spool_test.rs`（include 真实 `influx_spool.rs`）：8 线程 × 400 行，仅 1984–2559 行完整；323–628 空行、318–588 合并行/次；并发 append+ack 另有 48–168 次重复投递、27–31 次 `ack err: No such file or directory` | `scada_mqtt.rs:219-225,293-315,494,669-690` 加 `Mutex<LineSpool>`；`mqtt_loop` 持锁只做 peek/ack，发布在锁外；新增 PUBACK/PUBCOMP 后推进游标 | 锁序 `spool→stats` 一致，无 ABBA；原 spool 单写者假设已由锁覆盖。残余见 R1。 |
| Influx 满队列直接丢（原 C-F6） | `influx_full_probe.py`（旧二进制）：30k GI 点 + 30k SOE = 60k push，HTTP 后端阻塞 5s；`droppedLines=39999, spooledLines=20001, spoolRaw=20001`，2/3 数据丢且未落盘（与 KNOWN “满队列时落盘” 矛盾） | `scada_influx.rs:486-520` Full 落盘；`new_with_backend_in` 加 `Arc<Mutex<InfluxSpool>>`；新增 `influx_full_queue_spills_to_spool_instead_of_dropping` | 锁序 `spool→stats` 一致、无跨网络持 spool 锁（replay 在 send 外 peek/ack）；残余见 R2。 |
| 明文 TCP 定时/STOPDT 帧绕过写锁（原 C-F10） | `harness/plain_write_race`（旧版 master）：8MiB raw 帧 + 慢读对端，Linux loopback 上未出现字节交错（S 帧在 payload 之后），但代码上定时器/STOPDT 与发送任务不在同一锁；跨平台/部分写风险存在 | `master.rs:1683-1705` 新增 `PlainWriter`（tick_timers 持 `plain_write_lock`）；`1737-1750` receive_loop 用它；`1037-1045` disconnect STOPDT 持锁；`wait_for_response` 增加 CA 匹配 | 锁序 `send_lock→plain_write_lock`、`stream.read→plain_write_lock`、receiver `plain_write_lock→protocol`（protocol 不在持锁下等发送锁）；未发现 ABBA。我们旧的 Linux 大帧复现仍可作回归脚本（预期 RACE_DETECTED=false）。 |
| `wait_for_response` 忽略 CA（多 CA 单连接 M4 残余） | 源码：只匹配 `(ioa,cot,type)`；同一 `MasterConnection` 可配置多 CA（`configured_cas`） | `master.rs` 加 `ControlResponse.ca` 并参与匹配；`audit_iec104_master_compat.rs::sbo_response_from_wrong_ca_is_not_accepted` | 符合预期；未发现新并发问题。 |
| 非标从站忽略 STARTDT（兼容） | 旧行为 t1 超时报错 | `MasterConfig.require_startdt_con`（默认 true；runtime 传 true）；`audit_iec104_master_compat.rs` 两例 | 不涉及并发。 |

> 并行修复带来的回归观察：`PlainWriter` 的加锁粒度是“整帧 write_all”（257B 上限 255B+2），不会在帧内让出；receiver 在持 `plain_write_lock` 的 `process_received_frame` 内不发 await（M3 保持）；未见死锁。建议在合并时跑完整 `cargo test --workspace` 与 `tls_*` 回归。

---

## 4. codegraph 调用链证据（实际查到的 symbol/caller/callee）

> 工具限制：codegraph 不建“锁/await/宏”节点；`tokio::spawn` 的闭包内调用偶有漏边（如 `link_supervisor` 数据 tick 调 `dispatch`、`execute` 闭包里调 `auth.login`），同方法名会跨模块误连（典型：`update_config`）。以下均为实际 SQL + 源码核对后的结论，不把误连当证据。

1. **登录路径**：`AuthManager::login`（scada_auth.rs:163）← caller `router`（scada_gatewayd.rs:353 的 login 闭包）；callees `read/get`、`verify_password` / `verify_password_dummy`、`note_failure`、`write/remove`、`using_default_password`、`insert`。`note_failure`（132）← caller 仅 `login`；其 callee 两个写锁（`fails` / `fails_by_ip`）。→ 证明限速检查（read）与失败落账（write）不在同一临界区，中间是 Argon2。
2. **集群配置同步**：`ClusterManager::evaluate`（482）← `evaluate_async`（477）；`evaluate_async` ← `start`(211)、`update_config`(224)、`loop_run`(464)。`evaluate` → `pull_config`(271)→ `decrypt_sync_payload`；`evaluate` → `import_config`(1704)；`apply_config_sync`(881) → `config_revision`→`import_config`。`bump_config_revision`(1660) ← `config_changed`(21)。`unresolved_refs`：`cm.update_config` from `save_cluster_config`(860)、`svc::apply_config_sync` from `router`(gatewayd:557)。→ 证明 `local_rev` 读取与 import 之间隔着 `pull_config` 网络调用，且 `evaluate` 可被 `update_config` 与 `loop_run` 并发触发。
3. **子站删除/重建**：`delete_station`(service:319) → `remove_station`(runtime:346) → `stop_all_links`(674)；`RuntimeManager::reconcile`(340) → `get_or_create`(324) + `spawn_task`；`reconcile` 16 个业务 caller（`create_point`/`update_point`/`import_points_csv`/`save_params`/`set_station_enabled*`/`update_link`/`apply_config_sync`...）；`StationRuntime::start_link`(543) ← `sync_link_entries`(501) ← `StationRuntime::reconcile`(436) ← 3 处 `ClusterManager::evaluate`；`ensure_arbiter`(556) ← 仅 `start_link`；`start_link` callee `spawn_task(link_supervisor)`、`ensure_arbiter`。→ 证明移除 runtime 与并发 reconcile/start_link 无共同串行化，且 arbiter 强持有 StationRuntime。
4. **主站阻塞 connect**：`MasterConnection::connect_inner`(674) ← `connect`；callees `teardown_streams`(642)、`create_tls_stream`(940)；`unresolved_refs`：`TcpStream::connect_timeout from connect_inner master.rs:680`（旧行号）、`native_tls` 握手（源码 1006）；对比 `evaluate_async` 的 `tokio::task::spawn_blocking from evaluate_async scada_cluster.rs:479`。`connect_inner` 另 spawn `receive_loop`/`receive_loop_mutex`（spawn_blocking）——真正阻塞的 connect 反而没 offload；`link_supervisor` ← `start_link`，其 `spawn_task` 返回的 JoinHandle 未保存。
5. **明文写锁（修复前）**：`tick_timers`(1906) callers `receive_loop`(1717)/`receive_loop_mutex`(1801)；callees `RawWrite::write_raw`(1649) / `TcpStream::write_raw`(1653)；`process_received_frame` callee 同样 `write_raw`；`send_async_frame`(1483) ← `send_frame_with_event`(1430) ← 各 `send_*` / `send_control_with_sbo_event`。修复前 receive_loop 在 1738 才锁 plain_write_lock、tick_timers 在其外直接写；当前工作树已改成 `PlainWriter`（见 §3.3）。
6. **从站**：`handle_client_read_loop`(1906) ← `SlaveServer::start`(1360) 内 tokio::spawn；`run_interrogation`(2731) ← `handle_client_read_loop`（两处 spawn）；`wait_window`(2659) callers：`start`(1360 的 cyclic 闭包)、`encode_segment_and_enqueue`(2679)、`run_interrogation`、`do_queue_spontaneous`；`SlaveServer::stop`(1735) 的 `cyclic_handle.await` 与 `stop_all_links` 无关；`interrogation_tasks` 为读循环局部 map（1927），清理只在 1996（STOPDT）与 2597（正常退出）。→ 证明 stop abort 读任务不会执行 2597 的 abort 循环。
7. **北向/调度**：`StationRuntime::dispatch`(763) ← 测试函数（codegraph 漏边；源码 link_supervisor 数据 tick 调用，当前 scada_runtime.rs:1584）；`dispatch` callees 含 `InfluxSink::push_point`(457)、`InfluxSink::push_soe`(464)、`MqttSink::push_point`(260)（后两处 codegraph 因同名/技巧漏边，源码 888-916 核对）；`MqttSink::push_point` → `spill`(280) → `LineSpool::append`(122)；`mqtt_loop`(367) → `append`/`peek_batch`/`ack`；`advance_by`(550)→`peek_batch`/`ack`。→ 证明旧版 push_point（任意链路线程）与 mqtt_loop 线程并发操作同一个无锁 LineSpool（现已加锁）。
8. **锁方法调用链**：codegraph 无法区分同名 `lock/read/write`（大量误连到 `ft12_master/push` 等），故锁序结论来自 §5 的源码级人工核对，不以 codegraph 的 `read/write` callee 为准；这部分已在报告注明。

---

## 5. 锁图 / 锁序 / 持锁过久审计

> 收集方式：`grep -rnE 'Mutex|RwLock|Notify|Semaphore|Atomic|try_lock|lock\(\)\.await|read\(\)\.await|write\(\)\.await|select!|spawn|spawn_blocking|channel|broadcast' crates` + 逐文件源码核对；codegraph 用来验证调用者/被调用者。未发现可证明的 ABBA 环，但存在大量“持锁跨 await/阻塞 I/O”和锁范围问题。

### 5.1 锁/同步原语清单（摘要）

| 模块 | 同步原语 | 用途/风险 |
|---|---|---|
| scada_runtime | `stations` std RwLock、`links/active_link/snapshot/point_table/unmatched/soe_ring/params/name/detail/stats/healthy_since` per-station std RwLock、`reconcile_lock` tokio Mutex、`arbiter_stop` Notify、`conn` tokio Mutex、`stop_notify` Notify、`stop_flag` Atomic、`last_seq` Atomic、`api_token` std RwLock、`cluster` std RwLock、`events` broadcast(2048)、`soe_tx` mpsc(20k) | 见 C3/C5/C12/C13；`conn` 跨命令 await（最长 t1 的 k 窗口等待） |
| scada_auth | `sessions`/`fails`/`fails_by_ip` std RwLock | C1 check-then-act；validate 每请求写锁续期 |
| scada_cluster | `cfg`/`peers`/`events`/`role`/`owned`/`eligible_since` std RwLock、`eligible/dissolved/was_enabled/stop_flag` Atomic、evaluate spawn_blocking | C2；evaluate 无互斥；`mark_unhealthy` 持 peers 写锁调 push_event（events 写锁） |
| master.rs | `send_lock` tokio Mutex、`plain_write_lock` std Mutex、`stream` tokio RwLock、`tls_stream_mutex` std Mutex、`protocol` std Mutex、`control_locks` std Mutex+per-key tokio Mutex、`ack_notify` Notify、`control_tx` broadcast(64)、`shutdown_flag` Atomic | 锁序检查见 §5.2；C6；TLS 下 std 锁跨 async 写；k 窗口等待 200ms 轮询 |
| slave.rs | `seq`/`queue` tokio Mutex、`connections` tokio RwLock、`stations` tokio RwLock、`remote_ops`/`protocol_timing` tokio RwLock、`point_mutation_handles` tokio Mutex、`shutdown_flag/shutdown_notify`、`started/conn_closed` Atomic、per-conn `reader_handle` std Mutex | `queue→seq` 固定；C7/C8 |
| scada_influx | `conf` RwLock、`stats` RwLock、`spool` Mutex（并行修复后）、sync_channel(20k) | 旧版满队列丢；新版 R2；`send_body` 持 conf 读锁跨 HTTP |
| scada_mqtt | `cfg`/`stats` RwLock、`spool` Mutex（并行修复后）、mpsc(20k)、独立 current_thread runtime | 旧版 spool 无锁；新版 R1；PUBACK 计数 |
| modbus | `transport` tokio Mutex（单请求粒度）、RTU 全局 `registry` std Mutex(Weak)、`RtuBus.port` tokio Mutex、`needs_quiet` Atomic | 未发现 ABBA/refcount 问题；见 §6 |
| opcua | `value_tx/refresh_tx/session/session_thread/poll_thread/bridge_handle` std Mutex、watch、mpsc(256)、std mpsc refresh | disconnect 12s+12s join 超时；旧线程 detach 风险；connect 超时阻塞线程 |
| iec102/Ft12 | `write` tokio Mutex、`recv_handle`/`protocol`/`unacked_since`/`cmd_tx`/`poll_handle` std Mutex、`stop_flag` Atomic、unbounded cmd | 旧 IEC102 锁序 write→protocol；FT1.2 串口无注册表（C9） |
| Tauri commands / update | `connections` tokio RwLock、per-conn tokio Mutex、`next_connection_id` RwLock、updater 无锁 | C10/C11 |
| gatewayd | `WS_ACTIVE_CONNECTIONS` Atomic、WS slot Drop、broadcast events | WS 槽位无泄漏；auth 并发 C1 |
| auth/sessions | 会话 GC 10min；WS 30s validate | 无锁序环 |

### 5.2 关键锁序链（静态核对）

- **Runtime**：`all_status`：`stations.read` → 每站 `links.read` → 读各 link(`cfg`/`detail`/`stats`/`healthy_since`) → `name`/`active_link`/`snapshot`/`point_table`/`cluster.read`；`dispatch`：`active_link.read`(克隆后释放) → `point_table.read`(克隆后释放) → `links.read`(取 CA 后释放) → `snapshot.write` → 循环内 `unmatched.write` → 释放 snapshot → `soe_ring.write` → 调 `influx/mqtt/events`。`reconcile`：`reconcile_lock` → `name.write` → `params.write` → `point_table.write` → `unmatched.write` → `cluster.read` → `links.read/write` → `cfg.write`；`reevaluate_active`：`links.read` → `active_link.read/write`；`stop_all_links`：`links.read`(clone 后释放) → `arbiter_handle.write` → `active_link.write`。未发现 `active_link → links`、`point_table → snapshot`、`soe_ring → snapshot` 的反向嵌套（`station_detail` 先 snapshot 后 point_table 且顺序释放；`remove_station` 持 stations 写锁调 stop_all_links 不含 stations 锁）。
- **Cluster**：`evaluate` 不持锁跨网络/DB；`apply_peer_heartbeat/mark_unhealthy` 持 `peers.write` → `push_event` 取 `events.write`；`report` 先 peers 拷贝释放再 events.read；`owns` `cfg.read → role/owned.read`；`update_config` 仅 `cfg.write`。无 `events→peers` / `role→cfg`。
- **Auth**：`login` 的 `fails.read` 与 `fails_by_ip.read` 是嵌套读（允许）；之后释放再 DB/Argon2；`note_failure` 先 `fails.write` 块结束再 `fails_by_ip.write`；`validate_session` 仅 `sessions.write`；`change_password` 先 DB 锁（语句内释放）再 hash 再 DB 锁再 sessions.write。无 ABBA。
- **Master**：`send_async_frame` 持 `send_lock`（tokio）→ 等 k 窗口（`ack_notify`；receiver 不取 send_lock）→ 取 `protocol` 快速释放 → 明文：`stream.read` → `plain_write_lock`；TLS：`tls_stream_mutex`（std）。receiver：`plain_write_lock` → `process_received_frame`（`protocol` 短暂）→ 写 S 帧（已持锁；`PlainWriter` 修复后 tick_timers 也在锁内）；TLS receiver 通过 `TlsWriter` 取 `tls_stream_mutex`，tick_timers/process 都先释放 `protocol` 再取锁。`teardown_streams`：`tls_mutex`（shutdown）→ `stream.read/write` → wait receiver；`disconnect`：`stream.read` → `plain_write_lock`（修复后）→ shutdown flag → 等 receiver → `stream.write` 清空。未见 `plain_write_lock→send_lock` 或 `stream→plain_write_lock` 的反向持有（receiver 的 `PlainWriter` 不取 `stream` 锁；sender 取 `stream.read` 后取 `plain_write_lock`，与 receiver 只取 plain 不冲突）。**结论：修复后的 master 锁序无环**；残留 C6 是“超时 detach + 共享状态代际”而非常规死锁。
- **Slave**：`enqueue_i_frames` 固定 `queue → seq`；`wait_window` 只取 `seq`；writer 只取 `queue`；`maybe_send_t2_ack` 先 `seq` 释放再 `queue`；无反向。`connections`：cyclic `write` 仅 clone 后释放；`do_queue_spontaneous` `read` clone 后释放；accept 插入/设置 handle 短锁；read loop 退出才 remove；未见跨 await 持 `connections`。`stations`：cyclic/do_queue 先 read 快照释放再 `wait_window`；`process_control_command` read 释放后 write 同步块；`start_point_mutation` 持 write 仅本地同步块；FRZ/FCB 等同步块。**无 ABBA**；C8 是 await 过久 + detach 而非锁环。
- **MQTT/Influx（当前工作树）**：`spool(Mutex) → stats(RwLock)`；已核对 `try_send` 先释放 spool 再写 stats，`ack` 分支释放 spool 再写 stats，`refresh_pending`/`spill_to_spool`/`spill_messages`/`MqttSink::spill` 为 spool→stats 顺序；无 stats→spool 嵌套。`conf` 读锁跨 HTTP（Influx `send_body`）不与其它锁嵌套，只阻塞 `update_config` 写锁。**未发现 ABBA**；残留 R1/R2 是顺序/阻塞范围。
- **RTU/OPC UA/FT1.2**：RTU registry 仅包 open，bus port 锁无嵌套；OPC UA std Mutex 都只做字段 swap/take，不持锁跨 await（`refresh_all` 持 refresh_tx 锁仅 send）；FT1.2 `send_user_data` 不在持 proto/write 锁时 await 另一锁（write 锁仅 `send_sframe/send_command` 内部短暂，协议锁在 write 内），未见反向。**无 ABBA**。
- **明显跨 await 持锁/长临界区**：
  - `LinkRuntime::with_conn` 持 `conn`（tokio Mutex）跨越整个 `f(conn).await`：104 命令在 `send_async_frame` 内可能等 k 窗口/STARTDT 到 t1（默认 15s）→ 期间 `is_initialized`、其它命令、supervisor 拆链（`link.conn.lock().await.take()`）都等待；Tauri 的 SbO 最长约 10s（两次 5s 超时）。
  - `MasterConnection::disconnect/teardown_streams` 在 async 里 `timeout(2s, receiver_handle)` 与 `stream.write().await`；TLS `send_async_frame` 在 async 内持 `std::sync::Mutex` + `std::thread::sleep(2ms)` 循环最长 2s。
  - `InfluxSink::send_body` 持 `conf.read()` 跨 `ureq` HTTP（最长 5s）；`save_influx_config` 的 `update_config` 需 `conf.write()` → 配置保存等 5s。低。
  - `dispatch` 持 `snapshot.write`/`soe_ring.write` 跨北向 push/emit（C13）。
  - `scada_gatewayd` login handler 同步 Argon2（C1）；`scada_gatewayd` `/cluster/config-dump` 的 `spawn_blocking` 正确。
  - `random_mutate_data_points`（sim-app commands.rs:1569-1660）持 `servers.read()` 跨 pacing sleep + `queue_spontaneous`（可能每批等 k 窗口）；同类 `start_server/stop_server` 持 `servers.write()`（与 C8 叠加冻结 IPC）。— 低（模拟器）。
- **try_lock / 丢 tick 审计**：A3 修复后运行时不再有 `conn.try_lock`；现存非阻塞路径仅：`LogCollector::try_add`（try_write 竞争时丢日志，KNOWN 已列，10k 上限）、`soe_tx.try_send`（满/失败计数+告警，非静默）、Influx/MQTT `try_send`（已改为满/满队列落盘）。基线 `data_flow_not_blocked_while_conn_lock_held` 通过，未发现 A3 回归。
- **锁中毒**：大多数用 `.unwrap()`；一旦持锁线程 panic 会 poison，运行时不恢复（后续 `.unwrap()` 连锁 panic；master 部分路径用 `poison.into_inner` 或 `unwrap_or(false)`）。`spawn_task` 只捕获 panic 日志，不能防 poison；C12 是其中一种表现。无动态 panic 触发，仅静态风险。

---

## 6. 已核实非问题 / 设计取舍（不计数）

- **Modbus RTU 共享总线引用计数/关闭**：`modbus/rtu.rs:216-245` `registry` 为 `Mutex<HashMap<String, Weak<RtuBus>>>`；`open_bus` 在 registry 锁内 upgrade/打开/插入，`retain(strong_count>0)` 清失效弱引用；`Arc<RtuBus>` 最后释放时 `port` drop 关闭串口；每事务持 `port` 锁。未发现 Weak 竞态/refcount 泄漏/关闭后仍写入（`open_bus` 锁内 upgrade 原子）。B4/B5 修复有效；仅提示同物理串口不同参数会因 key 不同而各开一份（配置错误，不是并发 bug，已在 KNOWN 语义内）。并行修复新增 `needs_quiet` 对迟到应答的 250ms 静默窗口，逻辑在 port 锁内，未见竞态。
- **A3 回归**：`LinkRuntime` 的 500ms 数据 tick 使用 `data_handle` + `received_data`，不拿 `conn`；基线测试通过；`with_conn` 用 `lock().await` 而非 try_lock（源码注释）。未发现旧 try_lock 丢 tick 回归。
- **SOE 归档线程**：独立 std 线程 + 有界 mpsc(20k) + 重试 3 次；`try_send` 满计数告警；未见锁问题；丢弃上限为设计（KNOWN）。
- **WS 连接计数**：`WS_ACTIVE_CONNECTIONS` fetch_add/fetch_sub + Drop 守卫；正确。WS 每 30s 校验会话；广播 lagged 有处理。
- **RTU/Modbus TCP 轮询并发**：单请求粒度 transport 锁（B5）；Modbus 新实现 self-framing/CONNECT_TIMEOUT/响应超时由其他审计员并行修复，源码未见额外锁序问题。
- **IEC102 旧方言**：`Iec102Master` 的锁序 `write→protocol→unacked_since` 与 `process_frame`/`tick_idle` 一致；`disconnect` abort 读任务；未发现新的 ABBA（并行审计员已补 t1/TESTFR/S 帧等协议修复）。
- **已知的 KNOWN_LIMITATIONS 项**（如 SOE 只值变、日志 try_add 丢、MQTT TLS 缺失、会话无绝对上限等）未作为新 bug 计数。

---

## 7. 未验证假设 / 工具与快照限制

1. **C6 主站 TLS receiver 代际竞态**：未动态复现；需要 receiver 在 teardown 2s 内无法退出。建议合并前用 `--release` + 注入 `tls_mutex` 慢发送/慢握手专门验证。
2. **apply_config_sync 窄 TOCTOU**：6 轮 × 24 并发未复现旧覆盖（DB mutex 使窗口极窄）；C2 的 evaluate 网络窗口已复现，修复应统一在 DB 层。
3. **C9 FT1.2 串口共享、C10 Tauri 锁、C11 update 竞争、C12 arbiter panic、C13 锁范围**：静态确认代码路径，但受限于无真实串口/Tauri 壳/更新服务器/故障注入，未做端到端动态复现。
4. **原始明文写锁竞态**（并行修复前）：Linux loopback 8MiB 慢读测试未观察到字节交错（S 帧在 payload 之后到达）；这是内核阻塞写语义/大帧测试的限制，不代表跨平台/部分写不存在；当前工作树已加 `PlainWriter`，建议保留我们的脚本作回归。
5. **未运行 TSAN/loom**：Rust nightly+TSAN 需重编全部依赖且对 tokio 支持有限；loom 需对核心锁模型抽取（工作量大）。改用真实多线程压测/barrier/慢对端/黑盒 E2E；因此部分窄窗口（C6、C2 apply_config_sync）只能给静态/推理结论并明确标注。
6. **动态证据时间点**：C1/C2/C3/C4/C5/C7 的证据来自 00:07–00:16 的旧 `scada_gatewayd` 二进制与 23:59 构建的 `tls_hol`；这些相关代码在 00:07–00:13 的并行修改中未被改动（已逐文件 diff 核对）；C8 用 00:13 构建的 harness（基于 mtime 00:07 的 slave.rs），有效。并行修复仍在进行，合并前请以最新工作树重跑 §8 脚本。
7. **codegraph 局限**：不识别宏/锁/async/跨闭包调用；同名方法有误连（update_config、push_point、read/write 等）。报告只采用经源码核对的边，并标出未解析路径。

---

## 8. 复现脚本与证据清单（/tmp/audit/concurrency/）

| 文件 | 用途 | 关键观察 |
|---|---|---|
| `login_probe.py` / `evidence/login_probe.out` | C1：串行基线 + 40 并发同用户 + 50 并发不同用户；同时探测 /api/status 延迟 | 5→并发 20 Argon2；30→45；/api/status 1.1–3.8s |
| `gi_probe.py` / `evidence/gi.out` | C5：gatewayd + 假 104 从站，`giInterval=60` | 启动即两条 GI（0.974s×2） |
| `ghost_station_probe.py` | C3：顺序删除干净 vs 16×start+DELETE → 幽灵站 | status/detail 有 GHOST、tree 为空 |
| `orphan_loop.py` | C3：24×start+DELETE 多轮 → 不可见孤儿链路（新 accept + 双 GI） | iter7：删除后 +0.28s accept、+1.28s GI×2 |
| `ghost_points_probe.py` / `evidence/ghost_points.out` | C3：8×点表写入 + DELETE | iter4：幽灵 P4 + 删除后 GI + 连接保持 |
| `blocking_connect_probe.py` / `evidence/blocking_connect.out` | C4：单链路 stop 延迟 + 20 不可达链路冻结 /api/health | stop 后仍 connecting 9.4s；health 阻塞 6.14s |
| `harness/src/bin/master_block_connect.rs` | C4：current_thread runtime 心跳被 connect 冻结 | t0=2s 心跳 2.005s 后才恢复 |
| `cluster/cluster_probe.py` | C2：24 并发配置修改下 config_rev 回退；并发 config-sync 尝试 | 5 次 revision 下降 |
| `cluster/cluster_pull_race.py` / `evidence/cluster_pull_race.out` | C2：慢 peer 拉取覆盖新 config-sync | B 从 C_STATION/rC 回退到 A_STATION/rA |
| `harness/src/bin/tls_hol.rs` + `tls_hol_probe.py` | C7：裸 TCP 占坑阻塞 TLS 握手 | 正常握手延迟 7.85s |
| `harness/src/bin/slave_stop_hang.rs` | C8：不 ACK 客户端 + cyclic，stop 挂起 | 80 点 stop >4s 未返回 |
| `harness/src/bin/plain_write_race.rs` | 旧明文写锁竞态复现（现作回归） | 8MiB 慢读下 Linux 无 mid-frame 交错（RACE_DETECTED=false） |
| `spool/spool_test.rs` + `evidence/spool_test.*` | 旧 MQTT 并发 spill 证据（`include!` 真实 `influx_spool.rs`） | 3200 行仅 1984–2559 完整；ack 错误/重复投递 |
| `influx_full_probe.py` / `evidence/influx_full_probe.out` | 旧 Influx 满队列丢弃证据 | 60k push → dropped 39999 / spooled 20001 |
| `collect_evidence.sh` | 后台重跑上述部分脚本 | 输出在 `evidence/` |
| `/tmp/audit-scada-test.log` | 既有基线（其他审计员运行） | 493 passed / 0 failed / 2 ignored |

**快速回归命令（合并最新工作树后）**：
```bash
# C1
python3 /tmp/audit/concurrency/login_probe.py
# C2
python3 /tmp/audit/concurrency/cluster/cluster_pull_race.py
python3 /tmp/audit/concurrency/cluster/cluster_probe.py
# C3
python3 /tmp/audit/concurrency/ghost_points_probe.py
python3 /tmp/audit/concurrency/orphan_loop.py
# C4
python3 /tmp/audit/concurrency/blocking_connect_probe.py
# C5
python3 /tmp/audit/concurrency/gi_probe.py
# C7/C8（重新编译 harness 后）
cd /tmp/audit/concurrency/harness && cargo build --release --bin tls_hol --bin slave_stop_hang --bin plain_write_race
./target/release/tls_hol 19443 /tmp/audit/concurrency/certs &
python3 /tmp/audit/concurrency/tls_hol_probe.py
./target/release/slave_stop_hang 80
# 基线
cargo test --workspace --lib && cargo test -p iec104master-app --tests && cargo test -p iec104sim-core --tests
```

---

## 9. 给 lead 的合并/修复优先级建议

1. **先修 C2 + C3**（配置一致性/幽灵站均可造成“错误数据继续上送”），其修法都在 DB/生命周期边界，改动集中、可加确定性测试（并发 start/delete、慢 peer pull + config-sync）。
2. **C4 与 C7/C8 一并修**（都是阻塞/串行生命周期：主站 connect offload+可取消；从站握手/stop/cyclic 可取消），补“不可达 IP + 多链路 /api/health 延迟”、“慢 TLS 握手”、“不 ACK 客户端 stop 限时”回归测试。
3. **C1** 优先修安全限速（原子预留 + spawn_blocking + Semaphore），补并发登录单测（模拟多线程 barrier；避免依赖真实 0.6s Argon2，可用较低参数或注入 verify）。
4. **C5** 修“首召即记 last_gi/在途 GI”，并把 `periodic_gi_repeats_with_gi_interval_1` 改为真正验证周期（发首召后清除计数或断言时间间隔）。
5. **并行修复合并前检查 R1/R2**：MQTT 在 `pending_spool_cursor.is_some()` 期间禁止发布新内存消息；Influx 满队列溢出不要在 dispatch 线程同步落盘且保持顺序；并跑 `audit_legacy_northbound.rs` + 新加并发/顺序测试。
6. 低优先级：C9–C13 可排入后续迭代（FT1.2 串口注册表、Tauri 锁粒度、update 单飞、arbiter 生命周期、dispatch 锁范围）。

*报告生成：2026-12-17 00:2x；所有动态脚本可独立重跑，未修改 /home/wjl/scada 源码与 Cargo.lock。*

---

## 10. 补记：evidence/ 最终重跑结果（00:16–00:21，旧 gatewayd 二进制）

§10 中列出的脚本在收尾时统一重跑并把输出落到 `/tmp/audit/concurrency/evidence/`；与正文首轮输出存在数值波动（并发时序/系统负载导致），行为结论一致，以 evidence 文件为可复核版本：

- `ghost_points.out`（C3）：**10/10 轮全部留下幽灵站**（P1…P10 累积出现在 `/api/status`，DB tree 始终为空）；该轮未捕获到 live_orphan（首轮捕获到 P4 的 live orphan + late GI + 连接保持）。=> 幽灵站稳定复现，活动孤儿链路是同一竞态下概率触发；两轮合计证据充分。
- `blocking_connect.out`（C4）：PhaseA stop 0.027s 返回，但链路 9.53s 后才 Stopped（t0=10）；PhaseB 20 条不可达链路创建耗时 8.18s，`/api/health` 阻塞 7.93s（首轮 6.40s / 6.14s）。
- `cluster_pull_race.out`（C2）：rA=1797437820234287、rC=1797437821070682，B 先同步 C_STATION（rC）后又被慢拉取覆盖为 A_STATION（rA），STALE_OVERWRITE=True。
- `spool_test.out / spool_test.err`（旧 MQTT spool 并发）：8 线程 × 400 行仅 1088 行完整、空行 1288、合并行 824；并发 append+ack 轮次 ack_errors=2、重复投递 0（首轮 48–168、27–31；波动大但均非零/存在损坏）。
- `tls_hol.out`：正常 TLS 握手被延迟 7.83s（首轮 7.85s）。
- `slave_stop_hang.out`：80 点、不 ACK 客户端，`slave.stop()` >4s 未返回。
- `plain_write_race.out`：8MiB 慢读下 Linux 未出现帧内交错（RACE_DETECTED=false）；仅作旧锁缺失的探针及修复后回归脚本。
- `codegraph_evidence.out`：复现 §4 的全部 callers/callees/unresolved 查询。
- `orphan_loop.out`（C3，evidence 重跑）：ITER4 再次复现 live orphan —— 删除后 `/api/status` 仍显示 `G4`、`enabled=true`、`activeLink=LG4(online)`，而 DB tree 为空、`/detail` 200 activeLink=LG4；删除后从站于 +0.97s、+0.97s、+1.97s 收到 3 条 GI，连接 9 仍打开。与首轮 ITER7 的 live orphan（status 为空、不可见采集）合并说明：幽灵站与孤儿活动链路均在同一并发删除竞态下稳定/概率出现。

> 说明：上述 evidence 运行都使用 2026-12-16 08:01 构建的 `target/debug/scada_gatewayd`（不含并行审计员 00:07–00:13 的未提交修复），因此 `evidence/influx_full_probe.out`、`ghost_station_probe.py` 等旧行为证据与当前工作树已修复项的关系见 §3；C1/C2/C3/C4/C5 相关代码在快照时仍未变。

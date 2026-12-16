# SCADA 非 104 协议审计报告：IEC102/FT1.2 · Modbus · OPC UA · 北向 Influx/MQTT

- 审计员：legacy-proto-auditor（task-10）
- 时间：2026-12-16 ~ 2026-12-17
- 仓库：/home/wjl/scada（基线 894123d；工作树含其他审计员在途改动，本报告只统计本角色写范围内的改动）
- 写范围：crates/iec104sim-core/src/{iec102.rs,iec102_std.rs,iec102_slave.rs,iec102_ft12_slave.rs,ft12.rs}；crates/iec104master-app/src/{modbus/**,opcua/**,iec102/**,scada_influx.rs,influx_spool.rs,scada_mqtt.rs,reconnect.rs}；新增测试 crates/iec104sim-core/tests/audit_legacy_*.rs、crates/iec104master-app/tests/audit_legacy_*.rs。
- 约束遵守：未改 Cargo.lock / 未加外部依赖 / 未 git commit / 未改共享文件（data_point.rs、scada_runtime.rs、scada_db.rs、scada_service.rs、scada_gatewayd.rs 等）；需要共享文件配合的缺陷写在 §8 建议中。未触碰 /home/wjl/iot-gateway 与 SCADA 的 IoT 文档/Git 状态。

---

## 0. 结论摘要

| 主题 | 结论 |
|---|---|
| IEC102（旧 APCI 方言） | 发现并修复 4 个主站链路状态机缺陷（TESTFR CON 被忽略导致空闲误判断链、S 帧 N(R) 不释放 k 窗口、已发 I 帧无 t1、断链后 is_initialized 残留 true）。**旧方言仍是非标准私有实现**（仅兼容自家模拟器，见 KNOWN_LIMITATIONS）。 |
| 标准 IEC102 / FT1.2 | 主站：修复重试翻转 FCB（重复执行）+ 丢弃非标表计直接数据应答 + 超时残帧污染；从站模拟器：补 FCB 重复帧保护（重发上次应答而非重复执行/误取下一帧）与广播不应答。 |
| Modbus | 修复 5 个高危/中危：TCP 无任何超时（从站不回包 → 轮询/遥控永久挂起、链路假在线不重连）、部分区/分块失败丢弃全部好数据且无 invalid 质量、非标从站错事务号/Unit ID 被 tokio-modbus 每请求判 HeaderMismatch、RTU 迟到应答被下一事务误认（数据串点）、遥控 IOA 16 位截断发错寄存器。 |
| OPC UA | 修复：固定 500 节点分块遇小 MaxNodesPerRead 整批 BadTooManyOperations → 链路 Error 死循环（现自适应减半）；Bad 状态且无值把 YX 伪造成 false（下游可能误发 SOE）、YC 读失败后旧值仍保持 good quality（现标 IV）。用真实 **asyncua 2.1.0** 服务器做了互通/非标动态验证。 |
| 北向 MQTT | 修复：突发 >512 条时 publish().await 排空队列不 poll eventloop → requests channel 满永久死锁；QoS1 落盘补发在入队即推进游标 → 断线丢确认时丢数据；热改 host/停用不生效；落盘缓冲跨线程无锁；盘上旧消息与内存新消息乱序；非法主题毒丸卡死补发队列；断链同批次已到达 PUBACK 未消费导致的误判。 |
| 北向 Influx | 修复：队列满直接丢（与 KNOWN/G3 描述不符）→ 改为有序溢出落盘；溢出顺序反转；停用时静默清空内存批；补发期间 O(N²) 全盘统计扫描。 |
| 动态验证 | 新增 4 个 Rust 集成测试文件 + 1 个 asyncua Python 非标服务器；修复后 **30 个审计用例全绿**（另有 1 个 #[ignore] 已知缺陷复现用例，显式运行时通过=复现成立）。既有回归：app --lib **132 passed / 0 failed**（含其他审计员新增用例）、Modbus lib 30/30、core ft12 19/19、IEC102 e2e 8/8 全绿。 |
| 残余风险 | 4 字节累计量 > i32::MAX 回绕（共享类型限制，未修）；部分 FT1.2 标准细节（固定帧 ACD/DFC、镜像强制）；OPC UA 用户名认证未接线、安全策略路径未有 PKI 动态验证；MQTT 极端溢出/配置切换窗口；Influx 溢出并发窄窗口；见 §8。 |

**质量口径**：凡标注“已修复+测试”的条目，都有自动化用例（修复前为动态红，或修复前代码路径明确 + 修复后动态绿）；标注“已报告未修/残余”的条目不计入修复数。

---

## 1. 基线与动态环境

- Rust：stable（rust-toolchain.toml），独立构建目录 CARGO_TARGET_DIR=/tmp/audit/target-legacy（避免与并行审计冲突）。
- IEC102/FT1.2 对端：iec104sim_core 自带从站 + 测试内自写原始 FT1.2/APCI 异常对端（NACK、静默丢确认、重复 FCB、广播、直接数据应答）。
- Modbus 对端：测试内原始 Modbus TCP 从站（Rust，逐字节可控：错事务号/错 Unit ID/额外字节/分片/短响应/异常码/MBAP 长度异常/不回包/ECHO 篡改/慢响应）+ tokio::io::duplex 模拟 RTU 串口慢从站。
- OPC UA 对端：**Python 3 + asyncua 2.1.0** 真实 OPC UA 服务器（脚本内嵌于 tests/audit_legacy_opcua.rs 的 PY_SERVER，副本 /tmp/audit/legacy/opcua_audit_server.py）；三种模式 normal / limit2 / badstatus 通过 monkeypatch InternalSession.read 实现非标行为。
- MQTT 对端：测试内严格 MQTT 3.1.1 原始 TCP broker（CONNECT/CONNACK、QoS0/1/2 PUBLISH、PUBACK/PUBREC/PUBREL/PUBCOMP、PINGREQ/PINGRESP；可按连接注入“收到第 n 条不等 PUBACK 直接断链”）。本机未安装 Mosquitto，未使用 pymodbus（Modbus 用原始协议实现，更能覆盖畸形帧）。
- 最终回归（/tmp/audit/legacy/final-regression2.log）见 §10 实测数字；分项日志 /tmp/audit/legacy/test-*.log。说明：final-regression2.log 的 core 段曾因其他审计员在途编辑 crates/iec104sim-core 出现瞬时编译错误；随后复跑 core ft12（19 passed）与 audit_legacy_ft12（4 passed）全绿（/tmp/audit/legacy/core-rerun.log）。

---

## 2. 发现总表

> 状态：✅ 已修复+测试；📝 已报告未修；ℹ️ 确认非问题/设计取舍；⚠️ 修复但无独立动态用例（静态/加固）。

| ID | 级别 | 协议 | 问题 | 状态 |
|---|---|---|---|---|
| IEC102-1 | high | 102 旧方言 | 忽略 TESTFR CON → 空闲 t3+t1 后误判断链 | ✅ |
| IEC102-2 | high | 102 旧方言 | S 帧 N(R) 未处理 → pending_acks 不释放，k 窗口满后所有召唤被拒 | ✅ |
| IEC102-3 | medium | 102 旧方言 | 已发 I 帧无 t1 超时（仅 TESTFR 有） | ✅ |
| IEC102-4 | medium | 102 旧方言 | 链路断开后 is_initialized 仍为 true | ✅ |
| FT12-1 | high | FT1.2 主站 | 重试同一报文时再次翻转 FCB，标准从站会重复执行 | ✅ |
| FT12-2 | medium | FT1.2 主站 | 非标表计直接以可变数据帧应答 SEND_CONFIRM 被当 ACK 丢弃 | ✅ |
| FT12-3 | high | FT1.2 从站 | 无 FCB 重复帧保护（重复入队/误取下一帧）+ 广播帧被应答 | ✅ |
| FT12-4 | low | FT1.2 主/从 | 固定帧 ACD/DFC 未处理；应答镜像只记日志；slave class2 队列无上限；SQ=1 累计量不兼容 | 📝 |
| X-1 | medium | 102/Modbus/OPC UA | 4 字节累计量 ≥2^31 在共享 DataPointValue::IntegratedTotal{value:i32} 回绕为负 | 📝（需共享类型改动） |
| MB-1 | high | Modbus TCP | 无任何响应/连接超时 → 轮询/遥控永久挂起、链路假在线不重连、占死 transport 锁 | ✅ |
| MB-2 | medium | Modbus TCP | tokio-modbus 严格校验事务号/Unit ID（非标网关每请求 HeaderMismatch）；写命令不校验回显 | ✅ |
| MB-3 | high | Modbus 全传输 | 任一区/分块失败即丢弃整轮已读数据；无 quality=invalid（与文档不符）；3 次后判 Error 重连循环 | ✅ |
| MB-4 | medium | Modbus RTU | 超时事务的迟到应答被下一事务误认（同从站号+功能码）→ 数据写到错误地址 | ✅ |
| MB-5 | medium | Modbus 遥控 | 服务层 IOA 可到 16M，ioa as u16 截断 → 遥控写错寄存器；双寄存器跨 65535 未拒绝 | ✅ |
| MB-6 | low | Modbus RTU | port.write 无超时，串口写阻塞会永久占住共享总线 | ⚠️（已加固） |
| MB-7 | low | Modbus UDP/RTU | UDP 不校验写回显、严格事务号（非标 tx=0 永久超时）、不支广播；RTU 不支持广播写；超时不可配 | 📝 |
| MB-8 | low | Modbus master | 直接 API 重复 connect 会再起 poll_loop（已加 AlreadyConnected）；超时未暴露到站点参数/UI | ⚠️/📝 |
| UA-1 | high | OPC UA | 固定 500 节点/读，小 MaxNodesPerRead 服务端整批 BadTooManyOperations → Error/重连死循环、永远无数据 | ✅ |
| UA-2 | medium | OPC UA | Bad 且无值时 YX/SOE 伪造成 false（下游误发 SOE）；YC/KWH Bad 无值整条丢弃，旧值仍 good quality | ✅ |
| UA-3 | low | OPC UA | 网关运行时硬编码匿名认证（username/password 恒 None），需用户名认证的服务器无法配置 | 📝 |
| UA-4 | low | OPC UA | Basic256Sha256 安全路径（PKI/主机名校验）未做真实 PKI 动态验证；pki_dir 取 ca_file 父目录 | 📝（验证缺口） |
| UA-5 | low | OPC UA | setpoint 读类型+写非原子（无按节点串行）；disconnect 线程 join 超时后 detach | 📝 |
| MQ-1 | high | MQTT 北向 | 单分支 publish().await 排空队列/积压，>512 条永久死锁 | ✅ |
| MQ-2 | high | MQTT 北向 | QoS1 落盘补发在 publish 入队时即推进游标 → 断线丢 PUBACK 时丢数据（违反宣称的 at-least-once） | ✅（内存路径残余见 §8） |
| MQ-3 | medium | MQTT 北向 | 连接期间热改 host/凭据/停用不生效；停用时静默丢弃管道消息 | ✅ |
| MQ-4 | medium | MQTT 北向 | 落盘缓冲被 push_point 与 sink 线程无锁并发 append/ack/游标写 | ✅ |
| MQ-5 | medium | MQTT 北向 | 盘上旧批次未确认/未完时抢先发布内存新消息 → 顺序反转 | ✅ |
| MQ-6 | low | MQTT 北向 | 非法主题（如 station_id 含 #/+）→ 落盘后重放永久失败，队头毒丸卡死整个 sink | ✅ |
| MQ-6b | medium | MQTT 北向 | 同批到达的 PUBACK 与 EOF 在同一次 readb 中：rumqttc 返回 Err 前已入队 events 不交付 → 已确认批次被误判未确认 | ✅ |
| MQ-7 | low | MQTT 北向 | 极端溢出+积压顺序、配置切换/断连时在途请求丢失、dispatch 线程同步落盘 I/O、QoS0/clean_session 语义 | 📝 |
| IF-1 | medium | Influx 北向 | 队列满直接 dropped（G3/KNOWN 称“满队列落盘”） | ✅ |
| IF-2 | medium | Influx 北向 | 溢出落盘顺序反转（新条目先于通道旧条目补发） | ✅（窄窗口残余） |
| IF-3 | medium | Influx 北向 | 停用时 buf.clear()+排空通道，已采数据静默丢失且不计数 | ✅ |
| IF-4 | low | Influx 北向 | 补发每批后全盘扫描统计 → 大积压 O(N²) 读盘 | ✅（增量维护） |
| IF-5 | low | Influx 北向 | 配置读锁跨 HTTP 写（最长 5s）；database 未 URL 编码；SSRF 仅配置时校验（ureq 跟随重定向） | 📝 |
| IF-6 | low | Influx 北向 | 溢出时采集线程同步落盘 I/O（每批 2000 行） | 📝（已显著降低频率） |

---

## 3. IEC 60870-5-102（旧 APCI 方言 + 标准 FT1.2）

### 3.1 旧 APCI 方言（iec102，私有，仅自家兼容）

> 标准依据：IEC 60870-5-104 §5.2–§5.4（APCI、I/S/U 帧、STARTDT/STOPDT/TESTFR、t1/t2/t3、k/w）。docs/IEC102_FT12.md 已明确该方言不是标准 102（链路层复用了 104 APCI，ASDU 为私有布局），本次只按 104 链路状态机与内部文档核对。

#### IEC102-1 [high] 忽略 TESTFR CON：空闲链路必被误判断链
- 位置：crates/iec104master-app/src/iec102/master.rs:331-385（process_frame）、:474-540（tick_idle）；旧版 process_frame 只处理 0x0B(STARTDT CON) 与 0x43(TESTFR ACT)。
- 问题：t3 空闲后主站发 TESTFR ACT（0x43），对端按标准回 TESTFR CON（0x83）；旧 process_frame 不识别 0x83，既不刷新 last_rx 也不清 test_pending_deadline。t1 到点后 tick_idle 判“TESTFR ACT 后对端无响应” → MasterState::Disconnected，**任何空闲超过 t3+t1 的链路都会周期性掉线重连**（默认 t3=20s、t1=15s → 约 35s 一次）。
- 标准：IEC 60870-5-104 §5.4.5（TESTFR 过程：TESTFR act → TESTFR con），§5.4.6 t1。
- codegraph 证据：process_frame 的 callees 仅 store_frame（calls -> [('store_frame', 'master.rs', 343)]），send_sframe 只被 store_frame/tick_idle 调用；旧图中不存在任何 U 帧 0x83/S 帧分支。
- 动态证据（修复前）：
~~~
test legacy_iec102_testfr_con_keeps_link_alive ... FAILED
left: Disconnected / right: Connected  (testfr_acts=1)
~~~
  修复后：同用例通过（对端回 CON 后 3.2s 仍 Connected）；另有 legacy_iec102_testfr_timeout_disconnects_and_resets_initialized 验证无 CON 时仍正确判 Disconnected。
- 修复：process_frame 对任意合法帧刷新 last_rx、清 test_pending_deadline；处理 0x83、0x23(STOPDT CON)、0x13(STOPDT ACT)；新增 observe_peer_nr 供 S 帧与 I 帧共用。
- 状态：✅ 已修复+测试。

#### IEC102-2 [high] S 帧 N(R) 未处理 → k 窗口满后所有召唤被拒
- 位置：master.rs:331-385（旧版 S 帧 ctrl1 & 0x03 == 0x01 无分支）、:429-459（send_command 用 pending_acks.len() >= k 拒绝）。
- 问题：主站发出的 I 帧只有在后续收到对端 **I 帧** 时通过 store_frame 里的 N(R) 出队；标准里对端可用 S 帧确认（无数据上送时尤其常见）。旧实现完全忽略 S 帧，pending_acks 只增不减 → 第 k+1 次召唤恒返回 k 窗口已满，且无自愈（除非断链重建）。
- 标准：IEC 60870-5-104 §5.2（S 帧携带 N(R) 确认 I 帧）、§5.3 k 窗口。
- codegraph 证据：send_sframe called by store_frame/tick_idle，process_frame 无 S 帧处理路径；send_command called by refresh_all/refresh_counters。
- 动态证据（修复前，k=2，对端只用 S 帧确认）：
~~~
test legacy_iec102_s_frame_ack_releases_k_window ... FAILED
第 3 次召唤应成功(S 帧已确认前序 I 帧),实际 Err(SendError("k 窗口已满(2 帧未确认)"))
~~~
  修复后：4 次连续召唤全部成功（i_frames=[0,1,2,3], s_frames_sent=4）。
- 修复：S 帧解析 N(R)（15 位）→ observe_peer_nr 弹出已确认序号；pending_acks 清空时清 unacked_since。
- 状态：✅ 已修复+测试。

#### IEC102-3 [medium] 已发 I 帧无 t1 超时
- 位置：master.rs:474-540；ProtocolState 注释称“t1 已移到 TESTFR 看门狗”，但 pending_acks 从不过期。
- 问题：对端若持续回 TESTFR CON 却从不确认 I 帧（或半开连接只丢业务帧），链路不会断，直到 k 窗口卡死；send_command 永远报 k 满，supervisor 不会触发重连。
- 标准：IEC 60870-5-104 §5.4.6 t1 = 发送 I 帧后等待确认的超时。
- 动态证据（修复前，t1=1s、t3=60s、对端不确认 I 帧）：
~~~
test legacy_iec102_unacked_i_frame_hits_t1 ... FAILED
left: Connected / right: Disconnected (i_frames=[0])
~~~
  修复后通过。
- 修复：Iec102Inner 增加 unacked_since: Mutex<Option<Instant>>（锁序 protocol → unacked_since，全仓一致）；send_command 在 pending_acks 由空变非空时记录；store_frame/S 帧清空时复位；tick_idle 优先检查“未确认最老 I 帧 ≥ t1” → 判 Disconnected。
- 状态：✅ 已修复+测试。

#### IEC102-4 [medium] 断链后 is_initialized 残留 true
- 位置：master.rs:103（is_initialized 读 startdt_acked）、:263-312（receive_loop 退出只改 state）、:203-218（disconnect 不改 startdt_acked）。
- 问题：t1 超时/TCP EOF/用户断开后 is_initialized() 仍返回 true；LinkRuntime::is_initialized（scada_runtime.rs:1210）被首次总召等逻辑使用，语义失真。
- 动态证据（修复前）：test legacy_iec102_testfr_timeout_disconnects_and_resets_initialized 在 state 已 Disconnected 后断言 !is_initialized() 失败。
- 修复：receive_loop 退出统一复位 startdt_acked；disconnect 复位；STOPDT 收/发复位。
- 状态：✅ 已修复+测试。

### 3.2 标准 FT1.2（iec102_ft12，接真实电表用）

> 标准依据：IEC 60870-5-1 §6.2.4.2（FT1.2 三种帧、FCB/FCV、PRM/DIR/ACD/DFC、链路地址 0/1/2 字节、广播地址）、IEC 60870-5-2 表 1/3（FCV 必需功能码）、IEC 60870-5-102（ASDU/记录地址/time a/time b）。docs/IEC102_FT12.md 的参考实现结论未发现回归。

#### FT12-1 [high] 发送用户数据重试时再次翻转 FCB
- 位置：crates/iec104master-app/src/iec102/ft12_master.rs:458-481（旧版在 for 0..retries 循环内每次调用 next_fcb_ctrl(fc::SEND_CONFIRM)，注释却写“重试同一报文时 FCB 不变”）。
- 问题：标准从站用 FCB 识别重复帧；重试翻转 FCB 会被当作**新报文**重复执行（重复读命令/重复入队应答），重复帧保护完全失效；若首帧其实已被对端接收、仅确认丢失，会得到两轮数据。
- 标准：IEC 60870-5-2 §5.2/表 1（FCB 交替，重发保持不变，对端重发上次应答）。
- codegraph 证据：send_user_data callees 含 next_fcb_ctrl（ft12_master.rs:469），旧源码中该调用位于重试循环体内；send_user_data called by run_request。
- 动态证据（修复前；对端首次回 NACK/静默，记录两次 SEND_CONFIRM 控制域）：
~~~
test ft12_master_retry_keeps_same_fcb ... FAILED
test ft12_master_timeout_retry_keeps_same_fcb ... FAILED
超时重发同一报文 FCB 必须保持不变: 0x73 / 0x53   (FCB 0x20: 32 vs 0)
~~~
  修复后两用例通过（两次控制域 FCB 位一致）。
- 修复：进入循环前用 next_fcb_ctrl 取一次控制域并编码一次，循环内重发同一帧；对端 NACK/静默都会以同 FCB 重试。
- 状态：✅ 已修复+测试。

#### FT12-2 [medium] 非标表计“直接以数据帧应答 SEND_CONFIRM”被吞
- 位置：ft12_master.rs:479-513（旧 is_ack 把 PRM=0 的 Variable USER_DATA 也判为 ACK；send_user_data 收到后直接 return true，帧被丢弃）。
- 问题：部分非标表计/ERTU 对读命令直接回数据帧（不回 E5）；旧实现丢弃数据后继续轮询 2 级，数据永久丢失；同时 is_ack 注释说“部分表计直接回链路状态”，但 Fixed LINK_STATUS 实际不被接受。
- 标准/兼容：标准应答为 E5；这是**不标准对端兼容**修复，不改变标准路径。
- 动态证据（修复前，对端对 SEND_CONFIRM 直接回 M_IT_TA_2(value=4242)，随后 class2 回 FC=9）：
~~~
test ft12_master_accepts_direct_data_reply_to_confirm ... FAILED
直接以数据帧应答 SEND_CONFIRM 时数据应入库, 实际 None
~~~
  修复后通过。
- 修复：send_user_data 返回 SendOutcome{Ack,Data(Ft12Frame),NoAck,EncodeFailed}；数据帧交 handle_asdu 入库（若为终止/拒绝则直接结束）；is_ack 仅认 E5 与固定帧 ACK/LINK_STATUS；NoAck 仍继续尝试 2 级（保留对“不回 E5 但回数据”的表计宽容），EncodeFailed 直接放弃不空轮询。
- 状态：✅ 已修复+测试。

#### FT12-3 [high] 标准从站模拟器无 FCB 重复帧保护 + 应答广播
- 位置：crates/iec104sim-core/src/iec102_ft12_slave.rs:205-390（handle_conn）。
- 问题：
  1. 重复的读命令（同 FCB）被再次执行 → class2 队列多出一轮 [数据, 终止]；
  2. 重复的“请求 2 级数据”（同 FCB，主站没收到应答时的标准重试）被当成新请求 → **取走队列下一帧（终止帧）**而不是重发上次数据；
  3. 地址 0xFF/0xFFFF（标准广播）仍回 E5/数据，RS-485 总线上多表同时应答会冲突；
  4. 复位链路未清 FCB 状态。
- 标准：IEC 60870-5-2（FCB 重复帧保护；广播地址不应答）、docs/IEC102_FT12.md §2（“重发同一报文时 FCB 不变(对端按重复帧处理,重发上次应答)”）。
- codegraph 证据：handle_conn callees 含 is_primary/fc/max_addr 等，旧图无 FCB 状态节点；next_frame 由测试/从站使用。
- 动态证据（修复前，tests/audit_legacy_ft12.rs）：
~~~
test ft12_broadcast_frames_get_no_response ... FAILED  广播复位链路不得应答
test ft12_duplicate_send_confirm_is_acked_but_not_reprocessed ... FAILED
  重复读命令不应再产出数据帧, 实际 Variable { user: [2,2,5,...,111,222,...] }
test ft12_duplicate_class2_request_retransmits_last_response ... FAILED
  left: Variable { user: [104,0,10,1,0,1] }  // 终止帧
  right: Variable { user: [2,2,5,...,111,222,...] } // 应重发上次数据帧
~~~
  修复后 4/4 通过（含 ft12_reset_link_resets_fcb_state）。
- 修复：在连接内维护 last_fcb/last_fc/last_resp；仅 FCV=1 的非广播帧参与 FCB 状态机（FCV=0 兼容简单主站，按新帧处理）；同 FCB+同功能码 → 重发上次应答字节（E5 / 数据帧 / FC=9 / 固定帧），不重复执行；广播地址只处理命令不应答、不取队列、不更新 FCB；复位链路清空队列与 FCB 状态。
- 状态：✅ 已修复+测试（原单元测试 2 处手工帧未交替 FCB，已按标准改为交替）。

#### FT12-4 [low] 未覆盖/残余的标准细节（已核对，未修）
- 固定帧（FC=9/11）上的 **ACD/DFC** 未处理：poll_class2_once/run_request 只在可变帧上检查 ACD/DFC；标准允许从动站以“无数据固定帧 + ACD=1”提示有 1 级数据（102 数据均 2 级，实际影响小），DFC=1 固定帧被当“无数据”直接结束本轮。
- 应答“镜像”匹配在 handle_asdu 中仅记 debug 日志，不强制：非镜像终止帧也会 Ended，非镜像数据帧照常入库（设计上是宽容，但与 docs/IEC102_FT12.md “靠镜像匹配认领”表述不一致）。
- 从站 class2 为无界 VecDeque：恶意/错误主站连续发读命令而不取 2 级数据可让模拟器内存增长（仅模拟器风险）。
- SQ=1 打包累计量：iec102_std::decode 对 vsq_sq 直接返回 Raw，iec102.rs 私有方言仍按逐对象解析 → 不支持打包对象（非标/少见）。
- 修复建议（低优先）：固定帧上补 ACD→1 级轮询/DFC→退避；class2 设上限（如 256 帧）；mirrors 不匹配时记 warn 并可选严格开关。

#### X-1 [medium] 4 字节累计量 ≥ 2^31 回绕为负（102 / Modbus / OPC UA 共同）
- 位置：
  - IEC102：ft12_master.rs:187-215（旧 value: t.value as i32）；
  - Modbus：modbus/master.rs:329-340 map_value（val as i32）；
  - OPC UA：opcua/mod.rs:599-612 variant_int（UInt32/UInt64/Int64 as i32）。
- 问题：三协议的电度/累计量字段标准上为无符号 2/3/4 字节（102）或 UInt32/Int64（OPC UA）/u32（Modbus），而共享 DataPointValue::IntegratedTotal { value: i32, ... } 只能存 i32。值 ≥ 0x8000_0000 时回绕为负数（如 2147483648 → -2147483648），趋势/SOE/显示出现负电度；连续累计在 2^31 处“跳水”。
- 证据（动态复现，#[ignore] 用例显式运行通过=复现缺陷）：
~~~bash
cargo test -p iec104master-app --test audit_legacy_iec102 -- --ignored
test repro_iec102_counter_above_i32_max_wraps_negative ... ok
# 断言: 0x8000_0000u32 -> i32 = -2147483648 (位模式保留, 数值为负)
~~~
  静态：iec104sim-core/src/data_point.rs IntegratedTotal { value: i32, ... } 为共享类型（不在本角色写范围）。
- 最小修复建议（需 lead 决定）：把 DataPointValue::IntegratedTotal.value 改为 i64（或 u64+signed 标志），同步 raw_value/engineer/scada_db/前端序列化与测试；过渡期可在三处 saturating 处理避免负数。**未修**（跨共享文件/前后端契约）。

---

## 4. Modbus（RTU/TCP/UDP 主站 + 共享串口总线）

> 标准依据：Modbus Application Protocol V1.1b3（FC 01/02/03/04/05/06/16、异常码、MBAP、数量上限 2000 位/125 寄存器/123 写寄存器）、Modbus over Serial Line V1.02（RTU 帧、CRC-16/MODBUS、t3.5、广播）。docs/MODBUS_SPEC.md 既有 B1–B5 修复核对无回归。

### MB-1 [high] TCP 传输无任何超时（轮询/遥控永久挂起、链路假在线）
- 位置：旧 crates/iec104master-app/src/modbus/tcp.rs：TcpTransport::connect 直接 tokio_modbus::client::tcp::connect_slave，方法直接 .await；modbus/master.rs:550 poll_loop 直接 catch_unwind(poll_once(&inner))，无外层 timeout；send_control 持 transport.lock().await。
- 问题：从站 TCP 可连但永不回 Modbus 响应（半开/死机/网关丢包）时：
  - poll_once 永久阻塞在 read_*，且持有 transport 锁；
  - poll_loop 无法累计失败 → 状态永远 Connected（supervisor 只在 Error/Disconnected 重连；只有 500ms data tick 的陈旧判定会把链路标 Degraded，但**不会拆链/重连**）；
  - refresh_all/send_control 等锁 → 遥控/刷新永不返回；
  - is_initialized() 恒 true。
- 标准/工程依据：Modbus 规范无强制客户端超时值，但主站必须能恢复半开连接；UDP/RTU 实现已有 1s 超时，TCP 路径缺失属实现缺陷。
- codegraph 证据：poll_loop → poll_once，poll_once 直接 read_bits_area/read_regs_area；send_control 在 modbus/master 内持 transport 锁（ProtocolMaster::send_control 由 scada_runtime::LinkRuntime 经 trait 调用，codegraph 对 trait-object 分发未解析，见 §7）。旧 TcpTransport 无 timeout 字段。
- 动态证据（修复后）：tests/audit_legacy_modbus.rs
  - modbus_tcp_hung_slave_times_out_and_link_errors：从站接受连接但永不回包，配置 with_request_timeout(250ms)：睡眠 100ms 后发起遥控，3s 内返回超时错误（不挂起）；随后连续 3 次超时 → MasterState::Error。
  - 修复前该路径即 lead 的 tests/audit_probe_modbus_tcp_stall.rs 量化场景（旧实现无限等待）；旧源码可直接对照（无 timeout）。
- 修复：
  - 重写 modbus/tcp.rs 为自实现 MBAP 成帧（与 UDP/RTU 同风格）：DEFAULT_RESPONSE_TIMEOUT = 2s（TcpTransport::with_timeout 可配）、建连超时 10s；每个请求按 MBAP 长度读满 len-1 字节，整帧超时返回明确 Modbus TCP 响应超时；
  - ModbusMaster::with_request_timeout（默认 2s；运行时暂用默认值，见 MB-8）；
  - 超时计入 fail_count，3 次 → Error → supervisor 按 t0 重连。
- 状态：✅ 已修复+测试（tcp_transport_timeout_bounds_slow_response 覆盖“超时内成功/超时报错”；modbus_tcp_hung_slave... 覆盖链路 Error 与遥控不挂死）。

### MB-2 [medium] 非标事务号/Unit ID 被严格拒绝；写回显不校验
- 位置：旧 tcp.rs 委托 tokio-modbus 0.17；其 service/tcp.rs:112 调 verify_response_header 严格要求事务号/Unit ID/协议号相等；tcp.rs 写方法仅透传结果。
- 问题：顺序请求-应答模型下，很多非标 PLC/网关回事务号 0 或自己的 Unit ID；tokio-modbus 每请求报 HeaderMismatch，3 次后链路 Failed 并循环重连。另 FC05/06/10 未校验回显（从站回错值也当成功，RTU 路径已有回显校验）。
- 动态证据（修复后，tests/audit_legacy_modbus.rs）：
  - tcp_transport_tolerates_wrong_tx_unit_and_extra_bytes：从站固定回 tx=0、unit=0x11、PDU 额外 2 字节 → 主站读出 [1100,1101]；
  - tcp_transport_reassembles_fragmented_response：逐字节分片到达 → 拼齐正确；
  - tcp_transport_rejects_malformed_and_mismatched_replies：短响应→“字节数不足”；异常码 2→“异常码 2 (Illegal Data Address)”；错功能码→“功能码不匹配”；MBAP len=300→“MBAP 长度非法”；FC06 回显被篡改→“回显…不一致”；均不 panic、不误当成功。
- 修复：自实现 TCP 传输：
  - 容忍且仅 debug 记录：应答事务号 ≠ 请求、Unit ID ≠ 配置（顺序单请求模型下无并发事务，不会拿错响应）；容忍 PDU 额外字节；
  - 严格拒绝：协议号 ≠ 0、MBAP 长度 <2 或 >254、非期待功能码、异常响应（透出标准异常码名）、短响应/声明长度矛盾、FC05/06/10 回显不一致；
  - 保留 2000 位 / 125 寄存器 / 123 写寄存器上限校验。
- 状态：✅ 已修复+测试。

### MB-3 [high] 部分区/分块失败丢弃整轮数据；失败点无 invalid；一个坏区拖死整条链路
- 位置：旧 modbus/master.rs:387-500（read_bits_area/read_regs_area 返回 Result<Vec<_>, String>，任一失败即 ? 向上）、:503-544（poll_once 在写 received_data 之前整轮失败）、:550-583（poll_loop 连续 3 次 Err → Error 退出）。
- 问题：
  1. 点表同时含线圈与保持寄存器时，从站不支持某功能码（异常 01/02）→ 每个周期都失败，**好区数据也永远不写入**（连已读到的前面分块也丢）；
  2. 3 次后 Error，supervisor 重连 → 再次失败 → 永久重连循环，链路无数据；
  3. docs/MODBUS_SPEC.md 写“读失败记 quality=invalid，链路不立刻断”，实现完全没有 quality=invalid。
- codegraph 证据：poll_once callees = read_bits_area/read_regs_area（旧源码带 ?）；poll_loop → poll_once；send_control 与 poll 共用 transport 锁。
- 动态证据（修复后，tests/audit_legacy_modbus.rs）
  - modbus_partial_area_failure_keeps_good_points_and_marks_invalid：线圈区回异常 1、保持寄存器正常 → 三个点先都读到；线圈开始失败后，寄存器 100/101 仍持续更新且 quality good，线圈 0 保留旧值 true 且 quality.iv=true，链路持续 Connected；线圈恢复后 quality.iv 回到 false。
  - 修复前旧路径：任一区 Err → poll_once 返回 Err（不写任何点）→ 3 次后 Error（测试设计上必然失败）。
- 修复：
  - read_bits_area/read_regs_area 改为按块容错（AreaOutcome{mapped, failed, errors}）：单块失败/短响应只把该块点记 failed，继续后续块与其它区；地址越界/宽度越界点单独 failed+error，不牵连全表；
  - poll_once：写入全部成功点；对 failed 点保留旧值仅把 quality 置 QualityFlags::invalid()（不伪造值，不会误发 SOE；没有历史值的点不凭空创建）；只有“0 个成功点且有失败点”才返回 Err（全部失败）计入 3 次 → Error；部分失败返回 PollReport，链路保持在线并节流告警（第 1/100/200… 轮）。
- 状态：✅ 已修复+测试（既有 30 个 modbus 单测同步适配并全绿）。

### MB-4 [medium] RTU 迟到应答被下一事务误认（数据写到错误地址）
- 位置：modbus/rtu.rs:96-181 旧 RtuBus::transact：每事务开始只排空 2ms 内残留；超时返回后不隔离在途迟到帧。
- 问题：慢从站（响应 > RTU_TIMEOUT=1s，或刚好在超时后到达）的同从站号+同功能码迟到应答，会被下一事务（典型：MB-3 容错后紧接的下一分块/下一地址）当作自己的响应读走 → 上一地址的值写进下一地址的点（数据串点）。原实现“整区失败即中止”会少一些窗口，但仍会在下一轮 poll 中发生。
- 动态证据（修复后，tests/audit_legacy_modbus.rs rtu_late_response_not_misattributed_to_next_transaction）：
  - 假从站：请求 1（addr=0）1.05s 后才回 0xAAAA（>1s 超时）；请求 2（addr=100）立即回 0xBBBB；
  - 修复前（逻辑上）第二次事务会读到 0xAAAA；修复后断言第二次返回 [0xBBBB]（通过）。
- 修复：RtuBus 增加 needs_quiet: AtomicBool；事务失败（超时/CRC/帧错/异常）置位；下一事务发请求前在总线锁内做“静默排空”：读到的迟到字节丢弃并重计 250ms 静默窗口（RTU_POST_ERROR_QUIET），有字节到达则继续排空，至多 RTU_TIMEOUT；静默窗口无字节才发新请求。
- 状态：✅ 已修复+测试。残余：若从站迟到超过 1s+250ms 仍可能碰撞（建议把 RTU 超时做可配，见 §8）。

### MB-5 [medium] 遥控 IOA 16 位截断 / 双寄存器跨 65535
- 位置：modbus/master.rs:192-295 旧 send_control：let addr = ioa as u16;（服务层只按 104 ioa_len 校验，3 字节布局可到 16777215）；setpoint/f32 在 65535 写 2 个寄存器未校验。
- 问题：点表存在 point_id=70000（或调用方传 >65535 的 IOA）时，send_control 先按 point_id as u32 == ioa 找到点，再截断成 4464 → **遥控写到另一个真实寄存器**（即便后续读回校验报错，错误写入已发生）；addr=65535 的 f32 会写 65536 越界。
- 动态证据（修复后，tests/audit_legacy_modbus.rs modbus_send_control_rejects_address_truncation_and_width_overflow）：IOA 70000 / 65535+f32 均返回 Err，且原始从站记录到的写请求列表为空（修复前会记录 FC06 addr=4464 / FC10 addr=65535）。
- 修复：send_control 校验 ioa <= 65535 与 addr + width - 1 <= 65535，越界直接报错不触碰 transport。
- 状态：✅ 已修复+测试。

### MB-6 [low] RTU 写无超时（已加固，无独立动态用例）
- 问题：transact_inner 的 port.write(req).await 无超时；串口输出阻塞（流控/驱动卡死）会永久占住 RtuBus 锁，所有共享该总线的链路饿死。
- 修复：tokio::time::timeout(RTU_TIMEOUT, port.write(req)) → 超时返回 RTU 串口写超时 并置 needs_quiet。状态：⚠️ 已加固（tokio::io::duplex 无法稳定模拟写阻塞，未加动态用例）。

### MB-7 [low] 其他兼容/健壮性缺口（已核对未修）
- **UDP**：写单线圈/寄存器/多寄存器只校验功能码，不校验回显（RTU/TCP 已校验）；request() 对事务号严格相等 → 回 tx=0 的非标 UDP 设备永久超时；收到不匹配数据报会消耗一次重试并重发相同 tx（可接受但会浪费重试）；无广播支持。
- **RTU 广播（slave=0）**：无广播 API（写命令总是等应答），不支持广播写；Modbus 规范广播无应答。
- **RTU 时间参数**：超时硬编码 1s、字符间隔未显式建模（RS-485 换向交内核/转换器，KNOWN）；慢从站 >1s 仍超时。
- **Modbus TCP 超时**：默认 2s 未暴露到站点参数/UI（ModbusMaster::with_request_timeout 仅 API/测试）；慢网关 >2s 会被判失败。
- **UDP 响应严格性**：寄存器响应要求 byte_cnt == cnt*2（RTU/TCP 改为容忍额外字节），非标 UDP 多返回会被拒。
- **MB-8**：ModbusMaster::connect 已加 AlreadyConnected 防重复启动 poll_loop（同 104/102/OPC UA 行为）；但直接 API 在 Error 态重连仍不清理旧 handle（supervisor 会先 disconnect，正常路径无问题）。

---

## 5. OPC UA 客户端

> 标准依据：OPC UA Part 4（Services: Read/Write/ServiceFault、StatusCode、TimestampsToReturn）、Part 6（DataValue/空时间 1601、Variant）、Part 2/Part 6 安全策略。docs/OPCUA_MQTT_SPEC.md 既有 O1/O2/O3/O5/O6/O7 修复核对无回归；其中 O7 分块本次进一步增强。

### UA-1 [high] 固定 500 节点/读：小 MaxNodesPerRead 服务端整批失败 → 链路 Error 循环
- 位置：旧 crates/iec104master-app/src/opcua/mod.rs:492-578（points.chunks(MAX_NODES_PER_READ=500)；任一 Read 服务级错误 → read_err → MasterState::Error 并退出轮询线程）。
- 问题：OPC UA 服务端按规范可声明较小 MaxNodesPerRead（如 100、10、2）；对超过上限的 Read 请求，服务端返回服务级 BadTooManyOperations（ServiceFault）。旧实现固定 500，只要点表数 > 服务端上限，**每一轮整批失败 → 链路 Error → supervisor 重连 → 再失败**，永远读不到任何点（O7 只解决了 >500 的分块，未解决服务端上限 <500）。
- 标准依据：OPC UA Part 4 §5.11.2 Read / OperationLimits MaxNodesPerRead；服务端返回 BadTooManyOperations。
- 动态证据（真实 asyncua 2.1.0，服务端 monkeypatch：单次 Read >2 节点抛 ServiceError(BadTooManyOperations)）：
  - Python 原始客户端 5 节点读 → EXC “Unhandled exception while sending request to OPC UA server”（ServiceFault），证明服务端确实施加限制；
  - 修复后 Rust 用例 opcua_adapts_to_small_server_max_nodes_per_read：5 个点全部读到且值 1.0..5.0、状态 Connected（旧逻辑下第一轮 5 节点整批被拒 → Error/无数据）。
- 修复：chunk_limit 初始 500；遇到 StatusCode::BadTooManyOperations 且当前块 >1 时将块大小减半（take/2）并对同一位置重试，成功后的更小上限跨轮次保留（后续轮次直接小块读）；其它读错误仍按会话级失败处理。日志记录降级动作。
- 状态：✅ 已修复+测试。

### UA-2 [medium] Bad 状态且无值：YX 伪造成 false（下游可能误发 SOE）；YC/KWH 读失败后旧值仍 good
- 位置：旧 opcua/mod.rs:634-711 map_reading（variant_bool(&r.value) 对 None 返回 false；YC/KWH 用 ? 返回 None）、:581-587 bridge_loop（map 为 None 直接丢弃）。
- 问题：
  1. 节点读回 Bad 且无值（如 BadSensorFailure、Variant 为空）：YX/SOE 被映射为 SinglePoint{value:false}, quality=IV 写入 received_data；scada_runtime::dispatch 按值变化生成 SOE → **一次读失败会产生“1→0”假变位事件**（并推 Influx/MQTT）；同时快照值被改成 false。
  2. YC/KWH 读失败且无值：map_reading 返回 None → 不更新；旧的好值继续保持 good quality，上层无法区分“测点失效”与“正常旧值”。
- 标准依据：OPC UA Part 4 DataValue.StatusCode（Bad 表示值不可用）；Part 6 空时间/空 Variant。
- 动态证据（真实 asyncua，badstatus 模式：节点 100=Bad+无值、210=Bad+旧值 77.0、200=Good 25.5）：
  - 原始客户端读到节点 100/210 均为 BadSensorFailure（无值/带值），200 为 Good 25.5；
  - 修复后 opcua_bad_status_does_not_fabricate_false_and_marks_existing_invalid：100 不入库（不再伪造 false）；200 good；210 保留 77.0 且 quality.iv=true；状态 Connected。
  - 修复前路径：variant_bool(None)=false 必然写入 SinglePoint{false}（单元测试 map_reading_bad_status_without_value_does_not_fabricate_false 也由红转绿）。
- 修复：
  - 新增 has_meaningful_value（None 与 Variant::Empty(≡Null) 均视为无值）；YX/SOE 无有效值直接返回 None；
  - bridge_loop：map_reading 返回 None 且 status 为 Bad 时，若该点已有历史值 → 保留旧值仅置 quality=IV；无历史值不建点（避免假 SOE）；YC/KWH 带值但 Bad 仍保留值并标 IV（quality 映射同时修正/保持）。
- 状态：✅ 已修复+测试（含内嵌 rust-opcua server 的既有测试与 asyncua 动态测试）。

### UA-3 [low] 运行时硬编码匿名认证（功能缺口）
- 位置：crates/iec104master-app/src/scada_runtime.rs:1488-1489（username: None, password: None）；opcua/mod.rs:415-428 支持 Some/Some 用户名密码（用户名有而密码无会静默匿名）。
- 影响：真实 OPC UA 服务器要求 UserName token 时无法从网关配置（仅匿名）。OpcUaConfig API 层已支持，但 DB/前端未接线。修复需共享 scada_db.rs/scada_runtime.rs/前端（不在写范围）。状态：📝 已报告未修。

### UA-4 [low] 安全策略路径未做真实 PKI 动态验证（验证缺口）
- 现状：security_policy/security_mode/pki_dir/trust_server_certs 映射正确（use_tls=true → Basic256Sha256+SignAndEncrypt；非 None 策略强制 pki_dir、trust_server_certs(false)、禁用示例密钥；ca_file 父目录作为 pki_dir，空则报错）。没有在本次用真实证书做端到端 Basic256Sha256/mTLS/主机名不匹配/证书过期/策略降级动态测试（需要生成 PKI 并确认 rust-opcua 0.12 的证书校验细节）；trust_server_certs(true) 仅 None 策略生效（符合设计）。状态：📝 验证缺口（建议后续用自签 CA + asyncua 安全端点补测）。

### UA-5 [low] 其他（已核对未修）
- send_control setpoint“先读当前类型再写”非原子且无按节点串行（与 104 的 control_key_lock 不同）；并发写同一节点可能互相覆盖/类型竞态；无回读验证（KNOWN）。
- disconnect：spawn_blocking 调 Session::disconnect 无超时（受 rust-opcua 内部请求超时约束，约 10s 级）；poll/session 线程 join 12s 超时后 detach（KNOWN 取舍）。
- ContinuationPoint：OPC UA 的 ContinuationPoint 只用于 Browse/HistoryRead 等，Read 服务不使用；本审计已核对，无需实现（避免误报）。
- nodeId = ns=2;i=<point_id>；字符串/其他命名空间/负 point_id 不支持（KNOWN）。
- 4 字节/大整数累计量回绕见 **X-1**。

---

## 6. 北向：MQTT / Influx

> 标准依据：MQTT Version 3.1.1（CONNECT/CONNACK、PUBLISH QoS0/1/2、PUBACK/PUBREC/PUBREL/PUBCOMP、clean session、keepalive、topic 合法字符）；InfluxDB 1.x line protocol + HTTP /write。docs/OPCUA_MQTT_SPEC.md、docs/KNOWN_LIMITATIONS.md、docs/security.md 的 G1–G3 修复核对无回归（G2 单锁保持；G3 落盘在本次进一步增强）。

### MQ-1 [high] 突发 >512 条永久死锁
- 位置：旧 scada_mqtt.rs:431-523：select! 定时分支内 loop { peek_batch(64); for line { client.publish(...).await } } 与 while let Ok(msg)=rx.try_recv() { client.publish().await } 在一个分支里排空整盘/整队列；期间不 poll() eventloop。
- 问题：rumqttc AsyncClient::publish 是 request_tx.send_async(...).await（有界 channel 容量 512，AsyncClient::new(opts, 512)）。分支内连续入队超过 512 条后，第 513 条永久阻塞；eventloop 得不到 poll，连 PUBACK/keepalive/断线都处理不了 → sink 线程永久挂死，后续消息只进内存/落盘。
- 标准/工程：MQTT 3.1.1 客户端必须持续驱动网络循环与保活；QoS1 需处理 PUBACK。
- codegraph 证据：spill called by push_point；旧 advance_by called by []（闭包调用未解析，见 §7）；mqtt_loop 单线程 current_thread runtime。
- 动态证据（修复后，tests/audit_legacy_northbound.rs mqtt_burst_over_request_channel_does_not_deadlock）：连发 1500 条（>512），broker 收到全部 1500 个不同 pointId、spool_pending=0、dropped=0，约 1s 内完成。修复前该分支在 512 条后 publish().await 永不返回（逻辑必然；lead 侧也有独立探针）。
- 修复：
  - 改用非阻塞 client.try_publish；每 50ms 定时分支设 PUBLISH_BUDGET=256 条上限，一轮结束即回到 select! 驱动 eventloop.poll()；
  - channel 满（ClientError::TryRequest）不再阻塞：spool 侧保留剩余待下轮；内存侧把当前+剩余消息落盘，让 eventloop 先消化；
  - spool 每批 256 行，与 channel 容量保持余量。
- 状态：✅ 已修复+测试。

### MQ-2 [high] QoS1 落盘补发游标在发布入队时即推进 → 断线丢确认即丢数据
- 位置：旧 scada_mqtt.rs:475-479（advance_by(&spool, &lines[..sent]) 紧跟 publish 之后）、:530-554（断连后新建 AsyncClient/EventLoop、clean_session(true)）。
- 问题：publish().await 只表示请求入队，不代表 broker 已收；旧实现在此即 ack 落盘游标。若随后连接断开（在报文发出/PUBACK 前），该批既不在盘上（游标已过）也不在 broker（clean session，新连接无会话续传）→ **数据静默丢失**，与运维文档“MQTT 落盘 at-least-once/补发”不符（QoS1 语义也被削弱为至多一次）。
- 动态证据（修复后，mqtt_spool_replay_waits_for_puback_before_advancing_cursor）：
  - 预置盘上 3 条；broker 第 1 个连接收到第 1 条 PUBLISH 后**不回 PUBACK 直接断链**，后续连接正常 PUBACK；
  - 修复后：3 条唯一消息全部重放成功（replayed>=3, dropped=0, spool_pending=0, err_connections>=1）。修复前：入队即 ack 游标 → 断链后 spool 为空，唯一消息只剩 1 条（必败）。
- 修复：
  - QoS1/2 落盘补发：记录 pending_spool_cursor/uncommitted_lines/outstanding_acks；收到 Incoming::PubAck/PubComp 递减；**全部确认后**才 spool.ack(cursor) 并扣减 spool_pending；断线/重连不推进游标 → 重放（at-least-once，允许重复）。
  - QoS0 无确认，仍发布即推进（至多一次，符合 QoS0）；坏行跳过不期待确认。
  - 未确认批次期间不取下一批 spool（避免从旧游标重复读）；新消息按 MQ-5 排在旧数据之后。
- 状态：✅ 已修复+测试。
- 残余（已写 §8）：**内存队列**消息 publish 入队后、PUBACK 前若断线仍会丢（未做写前落盘）；clean_session(true) 下 broker 侧会话不续传；因此当前承诺应为“落盘补发路径 at-least-once；内存路径 best-effort”。

### MQ-3 [medium] 连接期间热改配置/停用不生效；停用静默丢弃
- 位置：旧 scada_mqtt.rs:384-391（仅外层循环入口读 enabled/host/...；连接建立后 'run 内只读 qos）、:386-390（停用分支 while rx.try_recv().is_ok() {} 静默丢弃）。
- 问题：UI 改 host/port/账号/停用后，已连接会话继续向旧 broker 发布，直到 broker 主动断线；停用期间管道消息被无声丢弃（无计数/无落盘）。
- 动态证据（修复后，mqtt_hot_config_change_reconnects_to_new_broker）：先在 broker A 收到 point 1；update_config 切到 broker B 后立即推 point 2/3 → B 收到 2/3（修复前仍发往 A，B 为空 → 必败）。
- 修复：'run 定时分支每轮比对 conn_unchanged（enabled/host/port/username/password/client_id/keep_alive_s）；变化 → RunEnd::ConfigChanged 立即重建（不记错、不退避）；停用/首次连接失败/断连时把 rx 中消息落盘（spill_messages），停用分支不再清空丢弃；qos/topic_prefix 仍运行期即时生效。
- 状态：✅ 已修复+测试。

### MQ-4 [medium] 落盘缓冲跨线程无锁并发
- 位置：旧 MqttSink.spool: Arc<LineSpool>（无锁）：push_point（采集/遥测线程）在队列满时调 spill() → spool.append()；同时 mqtt 线程执行 peek_batch/ack/append。InfluxSpool 内部无锁（append 选最后段并追加、enforce_cap 删旧段并重写游标、ack 写游标并删段）。
- 问题：并发 append/游标写/删段 → 游标丢失更新（重复或漏读）、段选错、行交错或 append 与删段竞争报错；属于真实数据竞争（非 unsafe 但共享可变状态无同步）。
- 修复：MqttSink.spool 改为 Arc<Mutex<LineSpool>>；所有 spool 操作（push_point spill、peek、ack、读取/游标重算、pending 对账）均在锁内一次性完成；锁不跨 await（try_publish 为同步）。
- 状态：✅ 已修复（由 MQ-1/MQ-2/MQ-5 用例与既有 MQTT 测试覆盖；并发竞争本身无确定性单测，靠锁与代码审查）。

### MQ-5 [medium] 盘上旧消息与内存新消息顺序反转
- 位置：修复初版 'run 中 spool_more 每 tick 复位：spool 批次在等 PUBACK（pending_spool_cursor 非空）时只跳过 spool，却继续发布 rx 内存新消息；若 spool 还有剩余行，新消息会先于旧行发出。
- 问题：破坏“旧→新”顺序；QoS1/2 下新旧 outstanding 混计也会延迟游标推进。
- 动态证据（修复后，mqtt_spool_old_messages_precede_memory_new_messages）：盘上 300 行 + 内存 100 条，逐条 PUBACK；断言 broker 收到的前 300 条严格为 old-000..old-299，随后 100 条 pointId=1000..1099 严格递增。修复初版会先发 256 旧 → 100 新 → 余 44 旧（必败）。
- 修复：跨 tick 保持 spool_draining；仅当 !spool_draining && pending_spool_cursor.is_none() && failed.is_none() 才发布内存消息；等 PUBACK 提交游标后再取下一批 spool；新消息留在有界队列（满则 push_point 追加到 spool 尾，位于旧数据之后）。
- 状态：✅ 已修复+测试；极端“通道满溢出 + 长积压”顺序残余见 §8。

### MQ-6 [low] 非法主题毒丸卡死整个 sink
- 位置：旧 push_point 不校验主题（topic = {prefix}/{station_id}/{point_id}；station_id 可含 #/+）；try_publish 对非法主题返回 ClientError::Request → 旧循环落盘并 RunEnd::Error；spool 重放再次永久报错 → 重连循环，队头毒丸阻塞后续全部消息。
- 动态证据（修复后，mqtt_invalid_topic_is_dropped_without_poisoning_sink）：station_id="ST#1" 的非法主题被丢弃计数（dropped>=1、不落盘），随后的 point 2/3 正常送达。
- 修复：valid_publish_topic（非空、≤65535、不含 #/+/NUL）在 push_point、spool 重放、内存发布三处拦截；非法消息计数 dropped 并跳过（spool 游标继续推进）。
- 状态：✅ 已修复+测试。

### MQ-6b [medium] 同批到达的 PUBACK 与 EOF：已确认批次被误判未确认
- 位置：crates/iec104master-app/src/scada_mqtt.rs 'run 的 Some(Err(e)) 分支；rumqttc framed.rs readb（先处理 PUBACK 压入 state.events，再尝试非阻塞读下一包；遇 EOF 返回 ConnectionAborted；EventLoop::poll 随后直接 Err，不交付 state.events 中已入队的 Incoming(PubAck)）。
- 问题：broker 在回完 PUBACK 后立即关闭连接（常见于优雅下线/测试 mock）时，客户端可能收到“所有 PUBACK + EOF”同批读取；旧实现直接按断链处理，outstanding_acks 未减到 0 → 游标不推进 → 重连后重复补发；若 broker 已退出则永远卡在 spool_pending。表现为既有单测 messages_spool_when_broker_down_and_replay_when_up 约 4/5 概率 15s 超时（err_connections=15、replayed=3、spool_pending=3、last_error=Connection refused）。
- 证据：修复前单测 4/5 失败（15.1~15.2s）；修复后连续 5/5 通过（0.20s）。修复点：Some(Err(e)) 分支先循环弹出 eventloop.state.events 中的 PubAck/PubComp（eventloop.state 为 rumqttc 公开字段）并推进确认/游标，再按断链处理。
- 状态：✅ 已修复+测试（既有单测 5/5；audit 用例仍全绿）。

### MQ-7 [low] 残余/取舍（已核对未修）
- **通道满溢出 + 长积压的极端顺序**：spool 未发完/未确认期间内存队列若满（20000），push_point 会把更新的消息直接 append 到 spool 尾；此时 spool 内是“更旧批次 + 最新溢出”，而内存队列里是“中间批次”。等 spool 清空后再发内存，理论上有“最新溢出先于中间批次”的反转。修复需全局序号或统一单队列；当前严格门控显著缩小窗口，但 ≥20000 积压+长故障下仍可能。
- **内存路径 QoS1**：消息 publish 入队后未 PUBACK 即断线会丢（未做写前落盘）；clean_session(true) 不保留 broker 会话；QoS2 在 clean session 下也不保证跨重连 exactly-once。建议文档明确“MQTT 仅落盘补发路径 at-least-once”。
- **配置切换/断连瞬间**：旧 AsyncClient/EventLoop 已入队但未发出的请求随 EventLoop 丢弃（未落盘）；ConfigChanged 会立即断开当前连接，正在发布的在途消息可能丢/重复。高可靠场景建议先停发→落盘→重建。
- **dispatch 同步 I/O**：push_point 在内存队列满时同步执行 spool.append（含 segments() 目录扫描 + 写 + fs 缓存），在 tokio 数据分发路径上；持续溢出时每次推送都做一次落盘/I/O → 可能拖慢 supervisor 数据 tick。MqttSink::spill 已去掉每条的 pending() 全盘扫描，但 append 本身仍在调用线程。建议溢出走 sink 线程批量落盘或独立 I/O 线程。
- **无 TLS/retained/遗嘱/订阅**（KNOWN，不重复计 bug）。

### IF-1 / IF-2 / IF-3：Influx 队列溢出与停用丢数
- 位置：旧 scada_influx.rs:471-479（try_send Full → dropped_lines += 1）、:546-554（停用 buf.clear() + 排空 rx）、:490-568（spool 先补发、channel 后收；失败落盘的是 buf）。
- 问题与证据：
  1. **IF-1**：队列满(20000)直接丢，与 KNOWN_LIMITATIONS/G3“失败/满队列时落盘（128MB）”不符。动态证据（修复前，influx_full_queue_spills_to_spool_instead_of_dropping）：dropped_lines=5000, spooled_lines=0；修复后 dropped=0, spooled>=5000。
  2. **IF-2**：初版修复（Full 时落盘当前最新条目）导致恢复后 spool 先发新、channel 再发旧，顺序反转。动态证据（初版失败/修复后，influx_overflow_preserves_order_after_recovery）：阻塞后端时灌 25000 条（id 0..25000，队列上限 20000，溢出 6000/3 批），恢复后断言写入序列严格 0,1,2,...,25000；修复后通过。
  3. **IF-3**：停用时 buf.clear() + 排空通道静默丢已采数据且不计数。修复前 influx_disable_preserves_buffered_lines_for_replay：收到 0 行（数据丢失）；修复后 5 行落盘、重新启用后补发 5 行且 dropped=0。
- 修复：
  - 用 Mutex<VecDeque<InfluxItem>> + Condvar 取代 sync_channel 作为待写队列；push 时若 len > CHANNEL_CAP：**从队首切出最旧一批 SPILL_BATCH=2000** 并追加到 spool 尾（spool(更旧)→切出批→队列(更新) 顺序正确），锁外批量落盘；落盘失败才计入 dropped；CHANNEL_CAP 仍保内存上界。
  - 停用分支：把 buf 与队列中剩余项全部转行落盘（保留重启用后补发）；落盘失败才告警+计 dropped。
  - sink 循环：pop_item（Condvar 等待 200ms）替代 recv_timeout；spool 共享加锁（Arc<Mutex<InfluxSpool>>）；启动时初始化 pending 统计。
- 状态：✅ 已修复+测试（3 个动态用例；既有 Influx 单测全绿）。

### IF-4 [low] 补发期 O(N²) 全盘统计扫描（已修）
- 位置：旧 sink_loop 每次 Replay::Sent 都 refresh_pending → spool.pending() 逐段读文件数行；128MB 积压按 2000 行/批补发时每批扫描剩余全量 → O(批数×大小)。
- 修复：spool_pending_lines 增量维护——落盘加、成功补发减、启动/失败/断连/停用对账；spool_dropped_lines 在落盘/补发/刷新时更新。残余：容量淘汰导致 spool_pending 可能短暂高估，下次失败/断连/重启用对账修正。

### IF-5 [low] 锁粒度/URL/SSRF 残余（已核对未修）
- send_body 持 conf.read() 做 HTTP 写（HTTP_TIMEOUT=5s）：update_config/save_influx_config 写锁与 push_point 读锁可能被阻塞至多一个 HTTP 超时（G2 合并单锁的代价；锁外构造后端已保持）。
- Influx1xBackend::write_url 直接拼接 ?db={database}，未 URL 编码；validate() 只查非空。管理员配置的 database 含 &/#/空格会破坏查询串（配置注入/写入失败）。
- reject_ssrf_host 仅配置保存/test 时校验；ureq 默认跟随重定向（最多 5 次）→ 若被配置的服务器返回 30x 到内网元数据地址，可能绕过。建议 redirects(0) 或重定向后校验。
- 状态：📝 已报告未修（低风险，管理员可控输入）。

### IF-6 [low] 溢出落盘仍在采集线程同步 I/O（已降低频率）
- 现在仅在队列 >20000 时按 2000 行/批落盘（一次 append + read_dir），但仍在调用 push_point 的线程（dispatch）同步执行；磁盘慢/满时可能卡数据分发。建议溢出交给 sink/IO 线程。状态：📝 残余（已从“每条一次”降为“每 2000 条一次”）。

---

## 7. codegraph 调用图核查证据

索引：/home/wjl/scada/.codegraph/codegraph.db（2026-12-16 同步；早于本轮改动，反映审计基线）。完整导出：/tmp/audit/legacy/codegraph-evidence.txt。

### 7.1 关键调用链/被调用者（基线图）

~~~text
## process_frame @ crates/iec104master-app/src/iec102/master.rs:315
   calls -> [('store_frame', 'master.rs', 343)]
   called by <- [('receive_loop', 'master.rs', 263)]
## tick_idle @ .../iec102/master.rs:474
   calls -> [('send_sframe', 'master.rs', 462)]
   called by <- [('receive_loop', 'master.rs', 263)]
## send_sframe @ .../iec102/master.rs:462
   called by <- [('store_frame', 'master.rs', 343), ('tick_idle', 'master.rs', 474)]
→ 旧图中没有任何 U 帧 0x83(TESTFR CON) / S 帧分支；process_frame 只通向 store_frame(I 帧)。
  与 IEC102-1 / IEC102-2 的静态判断一致，动态用例复现。

## send_user_data @ .../iec102/ft12_master.rs:450
   calls -> [('next_fcb_ctrl', 469), ('write', 108), ('next_frame', 413), ('is_ack', 479)]
   called by <- [('run_request', 673)]
## is_ack @ .../ft12_master.rs:479
   called by <- [('send_user_data', 450), ('poll_loop', 497)]
→ 旧 next_fcb_ctrl 在重试循环体内被调用 → FT12-1。

## poll_once @ .../modbus/master.rs:503
   calls -> [... ('read_bits_area', 387), ('read_regs_area', 437) ...]
   called by <- [('refresh_all', 168), ('poll_loop', 550)]
→ 旧 read_* 返回 Result + poll_once 中 ? → 单点失败整轮 Err → MB-3。

## poll_loop(modbus) @ ...:550 -> poll_once；send_control @ ...:192 持 transport.lock().await
→ 与 MB-1（无超时导致锁永久占用）叠加；旧 TcpTransport 内经 tokio-modbus 调用（外部 crate，codegraph 未解析）。

## bridge_loop @ .../opcua/mod.rs:581 -> map_reading @ ...:634
   map_reading called by <- bridge_loop + 3 个单测
→ 旧 map_reading 对 None 走 variant_bool(false)/? → UA-2。

## spill @ .../scada_mqtt.rs:280 -> append/pending；called by push_point @ 260
## advance_by @ ...:550 -> peek_batch/ack；called by <- []（闭包内调用未解析）
## run_request / poll_class2_once @ ft12_master.rs → called by <- []（tokio::select!/闭包未解析）
~~~

### 7.2 观察与局限

- **未解析/噪声**：codegraph 对 tokio::select! 闭包、trait-object 分发（ProtocolMaster::send_control、StorageBackend::write）、部分 Arc<dyn ...> 调用未建边（如上 called by <- []）；同名的通用方法（load/is_empty/clone）被错误连到前端/其它模块（如 NewConnectionModal.vue）。结论均以“源码 + 动态用例”复核，未仅凭 codegraph 下结论。
- **async 标记不可靠**：索引中 async 函数 is_async=0（如 process_frame/poll_once），不能用该字段判定同步/异步；异步阻塞核查改为源码 + grep（见下）。
- **零调用者函数（范围内、非测试）**：modbus::master::send_control（trait 分发未解析，实际经 runtime trait 调用）、ft12_master::poll_class2_once/run_request（闭包未解析）、scada_mqtt::advance_by（闭包）；真正未使用：modbus::rtu::RespKind::Bytes（保留变体，dead_code 警告）；Iec102Ft12Master::handle_frame、Iec102Master::handle_apdu 仅测试用（诊断入口）。
- **异步中阻塞核查**：opcua poll_loop 在独立 std 线程中使用 blocking_send/thread::sleep（设计如此，非 tokio worker）；MqttSink::spill/InfluxSink::try_send 溢出落盘是 async 分发路径上的同步 I/O（MQ-7/IF-6）；MqttSink::test/InfluxSink::test 为阻塞网络调用，但网关路由已包 spawn_blocking_result（scada_gatewayd.rs:495/500），无阻塞运行时问题。opcua 的 Session::read/write 均经 spawn_blocking。
- **锁与清理**：Modbus 传输锁只跨单请求（B5 保持）；RTU 总线锁跨事务（设计）；MQTT spool 锁不跨 await；Influx conf 读锁跨 HTTP 写（IF-5）；OPC UA 无线程持锁跨阻塞调用；IEC102 protocol 锁不与写锁交叉持锁（E4 保持：写锁→protocol，S 帧/定时器 protocol→（释放）→write）。
- **调用环**：范围内未发现模块内/跨模块调用环（send_command、tick_idle、store_frame、run_request、poll_loop、mqtt_loop、bridge_loop 等均单向）；handle_conn↔handle_frame（旧 102 从站）为单次调用，无环。

---

## 8. 残余风险、未修项与建议

### 8.1 未修缺陷（需 lead/共享文件决策）
1. **X-1（medium）** 4 字节累计量 > i32::MAX 回绕（102/Modbus/OPC UA）：建议 DataPointValue::IntegratedTotal.value: i32 → i64（跨 data_point.rs/scada_runtime.rs/scada_db/前端）；或至少三处改 saturating 并记告警。复现：cargo test -p iec104master-app --test audit_legacy_iec102 -- --ignored。
2. **UA-3（low）** OPC UA 用户名认证未接线（scada_runtime.rs 硬编码 None）；需 DB/前端/运行时字段。
3. **IF-5（low）** Influx database URL 编码、ureq 重定向 SSRF、conf 读锁跨 HTTP 5s。
4. **FT12-4（low）** 固定帧 ACD/DFC、镜像强制、slave class2 队列上限、SQ=1 打包。
5. **UA-4（low）** OPC UA Basic256Sha256/PKI 动态验证缺口；**MB-7** UDP 回显/事务号/广播、RTU 广播、超时不可配；**UA-5** setpoint 读改写竞态/断开 join 超时；**MQ-7/IF-6** 北向同步溢出 I/O 与极端顺序；**MB-8** Modbus 超时参数未暴露 UI。

### 8.2 设计取舍（非缺陷，确认不重复计 bug）
- 102 旧方言私有布局、不接真实电表；签名不校验；M_EI_NA_2/私有类型 Raw；读命令发送仅最老周期类（104/108/112/116）——均为 KNOWN。
- Modbus 不做从站/ASCII/跨进程串口共享；OPC UA 无 Subscription/browse、无回读验证、忽略 select；MQTT 无 TLS/retained/遗嘱/订阅、clean session；Influx 明文落盘、无保留策略——均为 KNOWN。
- IEC 104 从站/主站既有修复（N1–N8、M1–M5、A1/A2/A3 等）不在本次范围，未发现回归（相关测试全绿；其他审计员在 master.rs/slave.rs/frame.rs 的改动另行负责）。

### 8.3 对运维/文档的修正建议
- docs/MODBUS_SPEC.md：补充“TCP 默认 2s 请求超时、非标事务号/Unit ID 容忍、部分失败点保留旧值标 invalid、RTU 失败后静默排空 250ms”；“读失败记 quality=invalid”现在已与实现一致。
- docs/OPCUA_MQTT_SPEC.md：补充“分块自适应 MaxNodesPerRead”“Bad 无值不伪造 false / 已有点标 IV”“MQTT 落盘补发为 ack 后推进游标（at-least-once），内存路径 best-effort”“热更新连接参数会重建连接”。
- docs/KNOWN_LIMITATIONS.md：把 X-1、UA-3、UA-4、MB-7、MQ-7/IF-5 等残余列入（或修掉后移除）。

---

## 9. 与上一轮审计（AUDIT_2026-12）回归核对

| 既有项 | 核对结果 |
|---|---|
| E1 N(S) 15 位、E2 S 帧/t2/t3/TESTFR、E3 connect 残留字节、E4 写锁先行、E5 F 位序 | 保持；补充了 TESTFR CON/S 帧处理/t1（本次 IEC102-1..4）。 |
| FT1.2 标准布局（记录地址/cause 1B/对象/time a/b/非平衡 DIR/FCB/ACD/重同步） | 保持；逐项核对 iec102_std.rs/ft12.rs，既有 19 个 ft12 单测 + 6 个 iec102_ft12 集成测试全绿。 |
| B1 分块 / B2 u32 地址 / B3 UDP MBAP+写数量 / B4 RTU 共享总线 / B5 单请求锁 | 保持；本次扩展 B1 到按块容错、B4 补迟到应答隔离、B5 保持。 |
| O1 sync_clock 报错 / O2 条目数告警 / O3 setpoint 按类型 / O5 安全策略 / O6 空时标 / O7 分块 500 | 保持；O7 升级为自适应；O5 未改（验证缺口见 UA-4）。 |
| G1 MQTT QoS/落盘 / G2 Influx 单锁 / G3 Influx 落盘补发 | 保持；G1/G3 语义增强（ack 后推进游标、满队列落盘、顺序保持）；G2 单锁保持（锁粒度代价见 IF-5）。 |
| A3 data_handle、A1 CA 过滤、parse_hex_string 等 | 未触碰；scada_runtime.rs 由他人改动，dispatch 行为未变。 |

---

## 10. 复现命令与测试结果

~~~bash
cd /home/wjl/scada
export CARGO_TARGET_DIR=/tmp/audit/target-legacy

# 1) 新增审计用例（全部）
cargo test -p iec104sim-core --test audit_legacy_ft12              # 4 passed
cargo test -p iec104master-app --test audit_legacy_iec102          # 7 passed + 1 ignored(已知缺陷复现)
cargo test -p iec104master-app --test audit_legacy_modbus          # 8 passed
cargo test -p iec104master-app --test audit_legacy_northbound      # 8 passed
cargo test -p iec104master-app --test audit_legacy_opcua           # 3 passed(真实 asyncua 2.1.0;缺失时自动 skip)
cargo test -p iec104master-app --test audit_legacy_iec102 -- --ignored   # X-1 复现(通过=回绕为负)

# 2) 回归
cargo test -p iec104master-app --lib                               # 132 passed(最终轮;含其他审计员新增用例)
cargo test -p iec104master-app --lib modbus                        # 30 passed
cargo test -p iec104sim-core --lib ft12                            # 19 passed
cargo test -p iec104master-app --test iec102_ft12 --test iec102_master   # 6 + 2 passed
~~~

手工非标 OPC UA 服务器（测试内已内嵌；单独验证可用）：
~~~bash
python3 -u /tmp/audit/legacy/opcua_audit_server.py limit2   # 打印 PORT <n>；normal/badstatus 同理
~~~

最终回归实测（/tmp/audit/legacy/final-regression2.log + core-rerun.log）：
- app --lib：**132 passed; 0 failed**（既有全量 + 其他审计员新增用例）
- audit_legacy_iec102：7 passed + 1 ignored；audit_legacy_modbus：8 passed；audit_legacy_northbound：8 passed；audit_legacy_opcua：3 passed
- iec102_ft12：6 passed；iec102_master：2 passed
- core --lib ft12：19 passed；audit_legacy_ft12：4 passed（复跑）

证据文件：
- /tmp/audit/legacy/final-regression2.log（最终回归；app lib 132 passed / 0 failed；core 段瞬态失败见上）
- /tmp/audit/legacy/core-rerun.log（core ft12 + audit_legacy_ft12 复跑）
- /tmp/audit/legacy/codegraph-evidence.txt（codegraph 导出）
- /tmp/audit/legacy/test-*.log（分项回归）
- 新增/修改测试与源码见下节。

---

## 11. 改动文件清单（均在写范围内）

源码（9 个文件，约 +1500/-470）：
- crates/iec104master-app/src/iec102/master.rs（IEC102-1..4）
- crates/iec104master-app/src/iec102/ft12_master.rs（FT12-1/2 + 超时残帧复位）
- crates/iec104sim-core/src/iec102_ft12_slave.rs（FT12-3 + 单元测试 FCB 交替）
- crates/iec104master-app/src/modbus/tcp.rs（重写：MB-1/MB-2）
- crates/iec104master-app/src/modbus/master.rs（MB-3/MB-5 + 超时配置 + 测试适配）
- crates/iec104master-app/src/modbus/rtu.rs（MB-4/MB-6）
- crates/iec104master-app/src/opcua/mod.rs（UA-1/UA-2 + 单测）
- crates/iec104master-app/src/scada_mqtt.rs（MQ-1..MQ-6/MQ-6b + 既有单测等待条件）
- crates/iec104master-app/src/scada_influx.rs（IF-1..IF-4 + 队列重构）

新增测试（5 个文件）：
- crates/iec104sim-core/tests/audit_legacy_ft12.rs（4 用例）
- crates/iec104master-app/tests/audit_legacy_iec102.rs（7 + 1 ignored）
- crates/iec104master-app/tests/audit_legacy_modbus.rs（8 用例）
- crates/iec104master-app/tests/audit_legacy_northbound.rs（8 用例 + MQTT/Influx mock）
- crates/iec104master-app/tests/audit_legacy_opcua.rs（3 用例 + 内嵌 asyncua 非标服务器）

未修改：Cargo.lock、Cargo.toml、共享文件（data_point.rs/scada_runtime.rs/scada_db.rs/scada_service.rs/scada_gatewayd.rs/reconnect.rs/influx_spool.rs/ft12.rs 等）、IoT 相关 Git 状态/文档、/home/wjl/iot-gateway。

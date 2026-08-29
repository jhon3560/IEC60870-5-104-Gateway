# pi agent 编码任务 · P0 致命缺陷修复(第 1 批: 全部 10 项)

> 背景: workbuddy 审计报告(AUDIT-2026-08-29.md)的 10 项 P0 已被 dsh 逐行核实,**全部属实**。
> 本批修复全部 10 项 P0,是当前最优先工作。不破坏 104/102/Modbus/OPCUA/MQTT/存储。
> 完成后填末尾「pi 修复记录」,并把 docs/REVIEW_LOOP.md 顶部 `# STATUS` 改为 WAITING_REVIEW。
> 版本: 2026-08-29

---

## 通用要求(硬性)

- 每项(或紧密相关一组)一个独立提交,中文 commit,格式 `fix(scope): 简述(动机/影响)`。
- 修复后本地跑: `cargo test --workspace` 与 `cd master-frontend && npx vue-tsc -b && npm test`,记录结果。
- 不得改动本任务书未提及的模块;不得触碰时序库存储模式。

---

## P0-1 周期总召/电度召唤/时钟同步三项永不执行 (fix(runtime))

- 文件: crates/iec104master-app/src/scada_runtime.rs(约 582/589/596 行)
- 问题: 三处 `last_gi/last_counter/last_clock` 的 `.map(|t| ...).unwrap_or(false)`,初值 None → due 恒 false → 永不触发(同文件 609 行 Influx 快照是 `.unwrap_or(true)` 正确写法)。
- 修复: 三处 `.unwrap_or(false)` 统一改 `.unwrap_or(true)`。
- 测试: 补断言 gi_interval=1 时 3 秒内收到 ≥2 次 C_CI_NA_2。

## P0-2 HA 多数派公式在偶数节点失效 (fix(cluster))

- 文件: crates/iec104master-app/src/scada_cluster.rs:558
- 问题: `(healthy_peers + 1) >= (total + 1) / 2` 对 4/6 节点是"≥半数"而非"过半数",网络分区可脑裂双采集。
- 修复: 改 `(healthy_peers + 1) * 2 > total`;抽出纯函数 `fn is_eligible(healthy_peers: usize, total: usize) -> bool`。
- 测试: 补 2/3/4/5/6 节点全矩阵单测(含 2|2 分区两侧均 false)。

## P0-3 主站写失败不回滚序号,k 窗口槽位泄漏 (fix(core))

- 文件: crates/iec104sim-core/src/master.rs `send_async_frame`(约 1439-1492)
- 问题: 写 socket 前已 `pending_acks.push_back(ssn)` + `ssn = seq_inc(ssn)`(1442-1443),之后 6 处 `return Err`(1465/1470/1473/1478/1489/1491)均不回滚 → N(S) 空洞 + 槽位泄漏。
- 修复: 在 ssn 已提交后的每条写失败 return Err 前回滚:
  ```rust
  let mut s = protocol.lock().unwrap();
  s.ssn = seq_dec(s.ssn);
  s.pending_acks.pop_back();
  ```
  注意: 当前写失败路径有的已不在 protocol 锁作用域内(1463 起 tls_mutex 分支在 1439 的锁作用域之外),需重新组织——把"回滚"封装成闭包或把写失败路径包进能拿到 protocol 锁的位置。mutex 锁失败(1465)、write 0(1470)、写超时(1473-1474)、写错误(1478)、plain write_all 失败(1489)、TLS 缺 mutex(1491)全部要回滚。
- 新增 helper(紧邻 463 行 seq_inc): `fn seq_dec(n: u16) -> u16 { n.wrapping_sub(1) & 0x7FFF }`。
- 测试: 尽量补一条"写失败后 ssn/pending_acks 回滚"的单测(可注入失败流)。

## P0-4 主站 k 窗口等待无总超时,可永久阻塞 (fix(core))

- 文件: crates/iec104sim-core/src/master.rs:1425-1437
- 问题: k 窗口等待循环仅 `state != Connected` 或 `need_wait == false` 可退出,对端停 ACK 但 TESTFR 存活时永不退出,且全程持有 send_lock。
- 修复: 与 STARTDT 等待(1405-1417)一致,加 `t1` 级总 deadline,超时 `return Err(MasterError::SendError("k 窗口等待 ACK 超时"))`。

## P0-5 从站周期任务持两把锁 await(最长 1s/点) (fix(core))

- 文件: crates/iec104sim-core/src/slave.rs(约 1299-1336)
- 问题: `cyclic_stations.read()`(1301)+ `cyclic_connections.write()`(1303)两把锁持锁期间,内层循环对每点 `wait_window(...).await`(1319,每点最多 1s)。1000 点 × 停滞客户端 = 写锁被占 ~1000s,accept/stop/遥控全冻结。
- 修复目标: **不在持 `cyclic_connections` 写锁期间做任何 await**。推荐结构:
  1. 先 `cyclic_stations.read()` 快照出要发送的点(克隆 DataPoint 或所需字段),立即 drop;
  2. 对每个连接: 短暂取 `cyclic_connections.write()` 仅用于 clone `Arc<SharedSeq>`/`Arc<SharedQueue>` 与读取 `last_sent`,立即 drop 写锁;
  3. 锁外逐点 `wait_window(&seq_clone, k).await` + 编码 + `bounded_extend(&queue_clone, ...)`;
  4. 最后短暂重取写锁更新 `last_sent`。
- 测试: 现有 slave 周期/变位用例保持通过即可。

## P0-6 Modbus 解码切片越界 panic,链路静默冻结 (fix(modbus))

- 文件: crates/iec104master-app/src/modbus/master.rs
- 问题: `regs_to_u32`(306-312)/`decode_num`(315-323)/`read_bits_area`(396-399)/`read_regs_area`(432-436)对设备短响应无长度校验,切片/下标越界 panic;UDP transport 的 read_registers/read_bits 也不校验 `byte_cnt` 与请求数一致。
- 修复:
  1. `regs_to_u32`/decode_num 用 `regs.get(0)`/`regs.get(1)` 并 `ok_or("寄存器数据不足")` 返回 Err(改函数签名为 Result);
  2. `read_regs_area`: `offset+width` 越界时返回 Err;`read_bits_area`: `bits.get(k)` 缺位返回 Err;
  3. `poll_loop`(491-513)内 `catch_unwind`,退出前发 `MasterState::Error`(失败时);
  4. 保存 `poll_handle`(已存于 inner.poll_handle)并周期性检查 `is_finished`(或 panic 时发 Error)。
- 测试: 补短响应返回 Err 而非 panic 的用例。

## P0-7 OPC UA 在 async 内阻塞 join(),无超时 (fix(opcua))

- 文件: crates/iec104master-app/src/opcua/mod.rs:218-222
- 问题: `disconnect()`(async fn)里对 `poll_thread`/`session_thread` 直接 `h.join()`,最多阻塞 tokio worker 10s 甚至永久。
- 修复: 改 `tokio::task::spawn_blocking(move || h.join())` + `tokio::time::timeout(...)`,超时后放弃 join(detach)。

## P0-8 硬编码默认口令 + 默认不强制改密 (fix(security))

- 文件: crates/iec104master-app/src/bin/scada_gatewayd.rs:648-650 + crates/iec104master-app/src/scada_auth.rs
- 问题: `admin/hxzn@8888` 硬编码(公开),`SCADA_GATEWAY_REQUIRE_PWD_CHANGE` 默认 false,生产部署即被利用。
- 修复(保守,不破坏局域网访问设计):
  1. `SCADA_GATEWAY_REQUIRE_PWD_CHANGE` 默认改 `1`(即未改密前拒绝配置写/遥控);
  2. 启动时若检测到默认口令未修改,显式 `log::warn!` 告警(引导用户改密);
  3. 口令复杂度: scada_auth.rs 中改密校验(约 173 行附近)从"仅 ≥6 位"提升为"≥8 位"(长度 + 至少含字母和数字)。
- 保留 `0.0.0.0:9090` 默认绑定(局域网访问是设计目标),由强制改密缓解凭据风险。

## P0-9 遥控下发零确认 (fix(ui))

- 文件: master-frontend/src/components/ControlDialog.vue(约 175-216 / 395)
- 问题: `send()` 直接 invoke 遥控命令,无二次确认;Enter 键(211-216)也直接 send。
- 修复: 发送前强制二次确认弹窗(显示 CA/IOA/命令类型/值/控制模式),确认后才 invoke;Enter 键不再直接 send(改为仅当确认弹窗打开时回车=确认)。参考同项目 DebugConsole.vue 的 window.confirm 模式。

## P0-10 路径白名单覆盖整个 HOME (fix(security))

- 文件: crates/iec104master-app/src/commands.rs `path_is_allowed`(1172-1195)
- 问题: 白名单含 `home.clone()` 整根,可覆盖 `~/.ssh`、`~/.bashrc` 等任意文件。
- 修复:
  1. 移除整根 HOME,仅保留 `Documents`/`Downloads`/`Desktop`/`temp_dir`;
  2. 拒绝任何路径组件以 `.` 开头的隐藏文件/目录(防写入点文件、启动目录)。
- 测试: 补 `path_is_allowed` 单测(~/Documents/a.csv 允许、~/.bashrc 拒绝、~/a.txt 拒绝)。

---

## 完成标准

1. `cargo test --workspace` 全绿(现有 38 套件 + 新增,0 失败);
2. `cd master-frontend && npx vue-tsc -b && npm test` 全绿;
3. 每项独立提交,中文 commit;
4. 末尾填「pi 修复记录」并把 REVIEW_LOOP.md 顶部 `# STATUS` 改为 WAITING_REVIEW。

---

## pi 修复记录

(待 pi 填写: 逐项结果 / commit 号 / 测试结果)

---

### 修复结果(2026-08-29,pi 完成)

| 项 | 结果 | commit | 新增/验证测试 |
|----|------|--------|--------------|
| P0-1 周期总召/电度召唤/时钟同步永不执行 | ✅ 三处 `unwrap_or(false)`→`unwrap_or(true)`;已验证还原后测试失败、修复后通过 | `2163ebd` | `periodic_gi_repeats_with_gi_interval_1`(gi_interval=1 时 3s 内 ≥2 次 C_CI_NA_2) |
| P0-2 HA 多数派公式偶数节点失效 | ✅ 改严格过半 `(h+1)*2 > total`,抽纯函数 `is_eligible` | `474aa69` | `strict_majority_matrix_2_to_6_nodes`(含 2\|2、3\|3 分区两侧均不合格) |
| P0-3 主站写失败不回滚序号 | ✅ 新增 `seq_dec`,6 条写失败路径统一经 `rollback_ssn` 闭包回滚(锁失败/write 0/超时/错误/plain 失败/TLS 缺 mutex) | `c7dacae` | `send_failure_rolls_back_ssn_and_pending_acks`(SO_LINGER(0) RST 注入;还原后测试失败) |
| P0-4 k 窗口等待无总超时 | ✅ 加 t1 级总 deadline,超时返 `SendError(k 窗口等待 ACK 超时)` | `62be86c` | `k_window_wait_times_out_after_t1`(窗口满+对端停 ACK,t1=1s 后返回;还原后测试永久阻塞被 timeout 击杀) |
| P0-5 从站周期任务持两锁 await | ✅ 重构为:站/点快照→短暂取写锁克隆 seq/queue/last_sent→锁外逐点 `wait_window`+编码+入队→短暂回写 last_sent(逐键插入) | `cfe57a1` | 既有 slave 周期/变位用例全绿(46 项) |
| P0-6 Modbus 解码越界 panic | ✅ `regs_to_u32`/`decode_num` 改 Result+`get(0/1)`;`read_regs_area`/`read_bits_area` 越界返 Err;UDP `byte_cnt` 与请求数一致性校验;`poll_loop` 包 `catch_unwind` panic 兜底置 Error | `035b548` | `short_registers_return_err_not_panic`、`area_decode_short_response_returns_err`、`udp_short_response_rejected` |
| P0-7 OPC UA async 内阻塞 join | ✅ 改 `spawn_blocking(move || h.join())` + 12s `timeout`,超时 detach;锁守卫随 let 释放避免 future 非 Send | `1964748` | 既有 opcua 用例全绿(3 项) |
| P0-8 硬编码默认口令+不强制改密 | ✅ `SCADA_GATEWAY_REQUIRE_PWD_CHANGE` 默认 `1`;启动检测默认口令未改时 `log::warn!` 告警;改密复杂度 ≥8 位且含字母+数字 | `166be8d` | `change_password_complexity_policy`(短/纯数字/纯字母拒绝,含字母数字通过) |
| P0-9 遥控下发零确认 | ✅ 发送前二次确认弹窗(CA/IOA/命令类型/值含位串 hex/控制模式);确认后才 invoke;Enter 不再直发(确认弹窗打开时回车=确认,带防重复触发);Escape 在确认层只关确认层 | `343a059` | vue-tsc 0 错 + 前端 73 测试全绿 |
| P0-10 路径白名单覆盖整个 HOME | ✅ 移除 `home.clone()` 整根;拒绝任何以 `.` 开头的路径组件;保留 Documents/Downloads/Desktop/temp_dir | `fdedb66` | `path_whitelist_rejects_home_root_and_hidden`(Documents/a.csv 允许、.bashrc/.ssh/a.txt 拒绝) |

### 验收结果(2026-08-29)

- `cargo test --workspace`:**38 套件全绿,0 失败**(现有 74+197+18+15+… 全部通过;基线中偶发的端口占用型 `master_emits_cot8_broadcast_gi_deactivation` 本次亦通过)。
- `cd master-frontend && npx vue-tsc -b`:**0 错误**;`npm test`:14 文件 / 73 用例全绿。
- 每项独立提交,中文 commit,格式 `fix(scope): 简述(动机/影响)`;共 10 个提交:`2163ebd 474aa69 c7dacae 62be86c cfe57a1 035b548 1964748 166be8d 343a059 fdedb66`。
- 仅改动任务书指定文件(runtime/cluster/core master+slave/modbus/opcua/auth/gatewayd/ControlDialog+i18n/commands),未触碰其它模块与时序库存储模式。
- `docs/REVIEW_LOOP.md` 顶部 `# STATUS` 已改为 **WAITING_REVIEW**。

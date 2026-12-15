> ⚠️ **历史归档（不再维护，不代表当前实现）** —— 活文档见 [../README.md](../README.md)

# pi agent 编码任务 · P2 高价值项修复(第 4 批: 协议正确性 + 安全加固 6 项)

> 背景: workbuddy 审计(AUDIT-2026-08-29.md)的 P2 层已抽样核实:多数属实,少数因重构过期(如 P2-15/16 iec102 已 15 位)。
> 本批只修 6 项高价值 P2(数据正确性 + 安全),其余 P2 性能/UX/国际化/响应式属迭代 backlog,本批不做。
> 不破坏 104/102/Modbus/OPCUA/MQTT/存储及前三批 P0/P1 修复。完成后填「pi 修复记录」并把 REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。
> 版本: 2026-08-29

---

## 通用要求(硬性)

- 每项一个独立提交,中文 commit,格式 fix(scope): 简述(动机/影响)。
- 修复后跑: cargo test --workspace 与 cd master-frontend && npx vue-tsc -b && npm test,记录结果。
- 不得改动任务书外模块;不得触碰时序库存储模式。

---

## P2-12 主站收包无 N(S) 连续性校验,丢帧被无条件接受 (fix(core))

- 文件: crates/iec104sim-core/src/master.rs(约 1915-1925,现注释 Non-conformant slaves sometimes skip — accept anyway)
- 问题: 主站收到 N(S) 跳号(丢帧)时无条件接受,无计数无告警,静默丢数据。
- 修复: 检测 N(S) 不连续时递增 dropped_frames 计数器(放 ProtocolState 或可观测字段)并 log::warn;保留接受(兼容跳号从站),但让丢失可见、可上报。
- 测试: 补跳号帧触发 dropped_frames 计数的用例。

## P2-14 对时帧手搓 CP56 缺星期字段 (fix(core))

- 文件: crates/iec104sim-core/src/master.rs:2410-2424(build_clock_sync_command)
- 问题: 手搓 CP56 只写 [ms,min,hour,day,month,year],day 字节高 3 位(DOW)恒 0,严格校验 DOW 的从站会拒收;且用 format!().parse() 取时分秒(5 次堆分配)。
- 修复: 复用 crate::asdu_encode::encode_cp56time2a(now, iv=false)(已含 DOW + 正确位布局)替换手搓;若签名不符则调整调用。
- 测试: 现有 clock_sync 用例保持通过;补 DOW 位非 0 断言(如可行)。

## P2-20 Influx tag 转义未处理换行/回车 (fix(influx))

- 文件: crates/iec104master-app/src/scada_influx.rs:448-450(escape_tag)
- 问题: escape_tag 只转义反斜杠/逗号/等号/空格,不转义换行/回车,含换行的 tag 值会截断行协议、伪造后续数据行(注入)。
- 修复: escape_tag 补转义换行和回车(与 escape_field_str 一致)。
- 测试: 补含换行 tag 值被转义的用例。

## P2-36 WS 无连接数上限、无消息大小上限 (fix(gateway))

- 文件: crates/iec104master-app/src/bin/scada_gatewayd.rs(ws_handler)
- 问题: WS 无 max_connections/max_message_size/max_frame_size/max_send_queue,单客户端可撑爆内存。
- 修复: 用 axum WebSocketUpgrade 配置 max_message_size/max_frame_size/max_send_queue(如 8MB/64KB/4096);连接数上限用 Arc<Semaphore> 或原子计数(如 128),超限拒绝握手。
- 测试: 现有 WS 相关用例保持通过。

## P2-37 ServeDir 无 dotfile/后缀黑名单 (fix(gateway))

- 文件: crates/iec104master-app/src/bin/scada_gatewayd.rs(static ServeDir)
- 问题: 静态根误配(默认回落到源码树)时会提供 .git/config、.rs、.db 等敏感文件。
- 修复: 静态服务加 dotfile 拒绝 + 仅允许已知前端后缀(html/js/css/woff/png/svg/ico/json 等);或 ServeDir 加 not_found_service 配合白名单过滤中间件。
- 测试: 现有静态/前端用例保持通过。

## P2-38 账号锁定可用于 DoS,失败表无界 (fix(security))

- 文件: crates/iec104master-app/src/scada_auth.rs(登录限速,约 106-116)
- 问题: 计数达 5 次后正确密码也被拒(DoS);fails 键为 (ip, username),单 IP 用海量用户名可撑大该表。
- 修复: 失败计数表设上限(如最多 4096 条,超限淘汰最旧);可选: 锁定窗口过期清理。
- 测试: 现有登录限速用例保持通过;补 fails 表容量边界用例(如可行)。

---

## 完成标准

1. cargo test --workspace 全绿;
2. cd master-frontend && npx vue-tsc -b && npm test 全绿;
3. 每项独立提交,中文 commit;
4. 末尾填「pi 修复记录」并把 REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。

---

## pi 修复记录

> 本批 P2 高价值项 6 项(P2-12/14/20/36/37/38)全部修复,每项独立提交。
> 验证: `cargo test --workspace` 31 套件全绿(含新增用例) + `cd master-frontend && npx vue-tsc -b` 0 错 + `npm test` 15 文件 81 用例全绿。
> 未动任务书外模块;未触碰时序库存储模式;前三批 P0/P1 用例全部保持通过。

| 项 | commit | 修复摘要 | 新增用例 | 结果 |
|---|---|---|---|---|
| P2-14 | `a0c2e08` | 对时帧 CP56 复用 `asdu_encode::encode_cp56time2a`(含 DOW+正确位布局),去掉 format!().parse() 5 次堆分配 | `build_clock_sync_cp56_has_dow_bits`(DOW∈[1,7]、IV=0、位域边界) | 通过 |
| P2-12 | `d55fe01` | ProtocolState 增 `dropped_frames`;前向 N(S) 跳号按缺口计数并 log::warn,保留接受兼容跳号从站;重传/序号回绕不误计 | `rx_counts_ns_gaps_as_dropped_frames`(跳号/连续/重传/回绕) | 通过 |
| P2-20 | `0d1b836` | `escape_tag` 补换行/回车转义(与 escape_field_str 一致),防行协议截断注入 | `tag_escaping_newline_and_cr`(含端到端单行断言) | 通过 |
| P2-36 | `2b57f99` | WS 连接数上限 128(原子计数,超限 429 拒握手);WebSocketUpgrade 配 max_message_size 8MB / max_frame_size 64KB / max_write_buffer_size 1MB(axum 0.8 无 max_send_queue,以写缓冲上限等效背压) | `ws_connection_cap_rejects_when_full` | 通过 |
| P2-37 | `f5f742a` | 静态服务加 `static_guard` 白名单中间件:dotfile 段与非前端后缀 404,SPA 无扩展名路由放行 | `static_guard_rejects_dotfiles_and_bad_extensions` | 通过 |
| P2-38 | `bcee6f3` | 登录失败表容量封顶 4096 条,超限淘汰最旧键(锁定窗口沿用既有 gc 1h 清理) | `login_fail_table_bounded`(容量边界/最旧淘汰/最近保留) | 通过 |

验证输出摘录:
- `cargo test --workspace`:31 套件全 ok;iec104sim-core lib 202 用例、iec104master-app lib 94 用例、scada_gatewayd bin 6 用例,0 failed。
- `npx vue-tsc -b`:exit 0(0 错)。
- `npm test`:15 文件 / 81 用例全绿。

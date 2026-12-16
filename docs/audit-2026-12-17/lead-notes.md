# 审计 lead 原始笔记（2026-12-16/17）

## 基线
- SCADA: cargo test --workspace 493 passed / 0 failed / 2 ignored（tls_e2e 抓包 2 例需 root）；40 个测试目标。
- 前端: master-frontend 15 files/81 tests；frontend 12 files/93 tests；共 174 passed。
- IoT: cargo test --workspace 275 passed / 0 failed；真实栈 77/77、broker 38/38、cloud-sync 18/18、nginx 20/20、qemu 10/10。
- codegraph: scada 5184 nodes/19286 edges（calls 7862）；iot 3495 nodes/15573 edges（calls 8868）。同步/初始化于 2026-12-16 23:44。

## lead 自建动态测试/证据
- crates/iec104sim-core/tests/audit_fuzz_parsers.rs：20k 随机/结构化 104 输入 × 3 布局 + 20k 102/FT1.2 输入，无 panic。
- crates/iec104sim-core/tests/audit_fuzz_master.rs：5000 畸形 ASDU I 帧经真实 TCP 喂 MasterConnection → 接收线程不 panic/不卡死，末尾合法 M_EI 被处理。
- crates/iec104sim-core/tests/audit_interop_lib60870.rs（ignored，需 LIB60870_BIN_DIR=/tmp/audit/lib60870/lib60870-C/build/examples）：双向互通通过：
  * 本仓库从站 ↔ lib60870 simple_client：STARTDT_CON → M_EI → ACT_CON → 7 类过程量 GI → ACT_TERM；C_TS_TA_1 有响应。
  * 本仓库主站 ↔ lib60870 cs104_server（2404）：STARTDT/M_EI/GI 后收到并入库数据。
- crates/iec104sim-core/tests/audit_probe_master_quirks.rs（怪异子站矩阵）：
  A) 忽略 STARTDT、只自发上送：数据+M_EI 收到，但 GI 失败（STARTDT CON 在 t1 内未收到）→ 高兼容缺口。
  B) 无 ACT_CON/ACT_TERM、只回 COT=20 数据：GI 成功、数据入库 → 兼容。
  C) 数据先于 STARTDT_CON：数据入库，随后 GI 成功 → 兼容。
  D) 从站不 ACK 我方 I 帧（k=2,t1=1）：前 2 次 GI ok，第 3/4 次 k 窗口超时；state 仍 Connected。
- crates/iec104sim-core/tests/audit_probe_slave_startdt.rs（从站探针）：
  * STARTDT 前 GI → 仅 ACT_CON COT=7P（无数据/无 ACT_TERM）；STOPDT 后 GI 同样只回 ACT_CON；STARTDT 前对时 → COT=7P（执行）。
  * 未知 CA=99：GI → COT=7P；CI → COT=7P；对时 → COT=7P（均应 COT=46N）；控制命令 CA=99 正确 46N、IOA=9999 正确 47N。
- 标准核实：/tmp/audit/lib60870（mz-automation/lib60870-C）C_IC_NA_1/C_CI_NA_1 构造为 IOA=0 + QOI/QCC（标准含 IOA）；master.rs 注释“标准 C_IC_NA_1 无 IOA”相反，gi_with_ioa=true 为默认标准，false 为兼容省略 IOA 的非标方言。
- lead 定位并已转给 agent 的问题：
  * 主站明文 tick_timers 控制帧/STOPDT 与 send_async_frame 未共用 plain_write_lock（agent1 已修 PlainWriter + disconnect 加锁）。
  * APDU 重组短长度字段 <4 会吞下一帧（agent1 已修 extract_apdu_frames + 测试）。
  * 从站 QOI/QCC 写死带 IOA 偏移，不支持省略 IOA 的非标主站（agent1 已加 parse_qualifier 兼容 + IOA!=0 拒绝）。
  * 从站未知 CA GI/CI/对时（已报 agent1，待修/验证）。
  * 从站 stopped 状态 I 帧业务执行（已报 agent1，待修/验证）。
  * 主站 STARTDT 严格等待、非标子站兼容开关（已报 agent1，待定/验证）。
  * 主站 TLS 阻塞 connect/发送 + 旧 receiver 代际竞态（已报 agent1/agent3）。
  * Modbus TCP 无超时挂死/transport 锁（agent2 已重写并修，待验证）。
- 待 agent 报告：IEC104（/tmp/audit/iec104.md）、legacy（/tmp/audit/legacy-protocols.md）、concurrency（/tmp/audit/scada-concurrency.md）、iot（/home/wjl/iot-gateway/docs/AUDIT_2026-12-16.md）、static/codegraph（/tmp/audit/static-codegraph.md）。

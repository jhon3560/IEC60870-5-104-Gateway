# pi agent 修复约定 · 阶段0 加固(多协议打底前置)

> 背景: 用户要给主站增加 Modbus / IEC 102 等协议(规划见 docs/PROTOCOL_ROADMAP.md)。
> 阶段 0 先把两处真实隐患加固 + 协议字段打底,为后续协议抽象铺路,不改变现有 104 行为。
> 范围仅限以下 4 项,禁止触碰时序库存储模式、InfluxDB name 字段、前端业务逻辑之外的模块。
> 完成后填末尾「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。
> 版本: 2026-08-20

---

## 一、阶段 0 加固项

### 1. 重连路径持写锁跨 await(P1,真实隐患)

问题: crates/iec104master-app/src/commands.rs:238-243 —— run_state_supervisor 的重连闭包
在持有 AppState.connections **写锁** 期间调用 c.connection.connect().await。connect() 内部
TCP 超时 = t0 秒(可配置,默认几十秒),期间所有需要 connections 写锁的操作
(list_connections/delete_connection 等)都被阻塞。
- 注: 生产 gatewayd 的 link_supervisor 已用 Arc<tokio::Mutex<Option<MasterConnection>>> + try_lock,无此问题;
  此处仅 Tauri 调试器路径。

修复要求:
- 重连闭包改为: 先在**读锁**内判定是否需要重连并取出可克隆的连接句柄(建议把
  MasterConnectionState.connection 改为 Arc<tokio::sync::Mutex<MasterConnection>> 或类似可克隆句柄),
  释放锁后再 connect().await,期间不持有 connections 写锁;
- 保持既有语义: 连接被删除(state 通道关闭)→ 督导退出;首次 Connected 之前不重连。

### 2. SQLite 同步调用未 spawn_blocking(P2,真实但低危)

问题: crates/iec104master-app/src/bin/scada_gatewayd.rs:385-415 的 REST 处理器在
async move { result(svc::xxx(&s)) } 里直接调用同步 SQLite 操作(scada_db.rs 的
std::sync::Mutex<Connection> + rusqlite),阻塞 Tokio worker 线程。尤其
bulk_create_points(scada_db.rs:746)、import_points_csv 等**持锁跑事务循环**的写操作,
批量导入成百上千点时可能持锁几十毫秒。

修复要求:
- 对重写操作(bulk_create_points、import_points_csv、delete_station_points 等事务循环)
  用 tokio::task::spawn_blocking 包裹执行,避免阻塞 worker;
- 单条 CRUD(list_groups/create_station 等毫秒级 WAL 短查询)不强求,但若改动顺带、风险低可一并处理;
- 验收: 批量导入 1000 点时 REST 接口不阻塞 /api/status 健康检查(可写一个并发测试佐证)。

### 3. Link 表加 protocol 字段(v8→v9 迁移,P1 打底)

问题: 多协议支持需要链路知道自己是什么协议。当前 Link 结构(scada_db.rs)无 protocol 字段。

修复要求:
- links 表加 protocol TEXT NOT NULL DEFAULT 'iec104'(迁移 v8→v9,幂等);
- scada_db::Link 结构加 protocol: String,create_link/update_link/list_links 贯通;
- scada_service 的 LinkArgs 加 protocol(默认 'iec104'),链路创建/更新保存该字段;
- 前端 ConfigManager 链路表单加「协议」字段(下拉: iec104 / iec102 / modbus_tcp / modbus_rtu,
  默认 iec104,当前仅 iec104 可用,其余选项可标注「规划中」禁用);
- 迁移测试: v8→v9 幂等(参考既有 v7→v8 幂等测试写法)。

### 4. LinkRuntime.conn 抽象为协议 trait 对象(不改变 104 行为)

问题: scada_runtime.rs:840 LinkRuntime.conn 硬编码 Arc<tokio::Mutex<Option<MasterConnection>>>。

修复要求:
- 定义最小 ProtocolMaster trait(connect/disconnect/state/subscribe_state/refresh_all/
  refresh_counters/sync_clock/send_control/drain_events/log_collector);
- 为 MasterConnection 实现该 trait(全部方法委托现有 104 逻辑,零行为变化);
- LinkRuntime.conn 槽改为 Arc<tokio::Mutex<Option<Box<dyn ProtocolMaster + Send>>>>;
  link_supervisor 按 Link.protocol 构造驱动(当前只有 'iec104' 分支,其余返回「协议暂不支持」);
- 命令层 send_gi/send_control/send_counter_read 改为面向 trait 调用,104 语义不变;
- 验收: cargo test --workspace 全绿 + 现有 104 端到端不回归(用 demo slave 手工连一次)。

---

## 二、完成标准

1. 上述 4 项全部完成;
2. cargo test --workspace 全绿(37 套件不回归 + 新增迁移/并发测试);
3. 前端 cd master-frontend && npx vue-tsc -b && npm test 全绿(项 3 涉及前端链路表单);
4. 按约定拆分提交(中文提交信息,fix(refactor): 等),每项一个提交;
5. 完成后填「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。

---

## pi 修复记录(pi 填写)

(待 pi 填写)

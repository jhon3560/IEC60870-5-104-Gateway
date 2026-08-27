# pi agent 修复约定 · 阶段0 补遗(连接/断开路径残留写锁跨 await)

> dsh 已复核阶段 0 四项加固均通过(重连锁/spawn_blocking/protocol字段/trait抽象),全量测试 37 套件 0 失败。
> 复核发现一项同类遗漏: connect_master/disconnect_master 仍持 connections 写锁跨 connect().await。
> 仅此 1 项,补完即收。禁止触碰时序库存储模式与 InfluxDB name 字段。
> 完成后填末尾「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。
> 版本: 2026-08-27

---

## 一、补遗项

### 1. 手动连接/断开路径仍持写锁跨 await(P2,同类遗漏)

问题: crates/iec104master-app/src/commands.rs:313-322(connect_master)、330-339(disconnect_master)
—— 两个 Tauri command 都先 state.connections.write().await 取写锁,再 conn.connection.lock().await 后
connect()/disconnect().await。connect() 内部 TCP 超时可达 t0 秒(几十秒),期间持写锁会阻塞
list_connections/delete_connection 等所有写锁操作。
- 与阶段0项1已修复的重连闭包是同一类问题,但这两个是用户手动点「连接/断开」触发的低频路径,故 P2。

修复要求:
- 参照已修复的重连闭包写法: 在读锁内 clone 出 Arc<tokio::sync::Mutex<MasterConnection>> 句柄,
  释放 connections 锁后,再 lock().await 调 connect()/disconnect().await;
- 保持语义不变: 找不到连接返回错误;连接/断开结果原样返回。

---

## 二、完成标准

1. 修复上述 1 项;
2. cargo test -p iec104master-app 全绿;
3. 按约定提交(中文提交信息,fix(refactor): ...);
4. 完成后填「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。

---

## pi 修复记录(pi 填写)

### 补遗项修复结果(2026-08-27)

**项 1 connect/disconnect 路径持写锁跨 await(P2)—— 已修复**
- `connect_master` / `disconnect_master` 改为: 读锁内 clone 出 `Arc<tokio::sync::Mutex<MasterConnection>>` 句柄 → 释放 connections 锁 → `lock().await` 调 `connect()`/`disconnect().await`,与已修复的重连闭包写法一致。
- connect() 内部 TCP 超时(可达几十秒)不再持有 connections 写锁,不阻塞 list_connections/delete_connection 等写锁操作。
- 保持语义: 找不到连接返回错误;连接/断开结果原样返回。

**测试**
- `cargo test -p iec104master-app`: **42 套件,0 失败**。

**提交**
- `06c382e` fix(refactor): connect/disconnect 路径不持 connections 写锁跨 await(P2 补遗)

已合入 main,`docs/HANDSHAKE.md` 置 `# HANDOFF: DSH`,`docs/REVIEW_LOOP.md` 状态置 WAITING_REVIEW,等待 dsh 复核。

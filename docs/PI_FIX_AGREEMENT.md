# pi agent 编码任务 · 存储重构 步骤2(StorageBackend trait + 后端切换)

> 背景: 步骤1 行协议 tag/field 修正已审计通过。步骤2 抽象 StorageBackend trait,
> 当前支持 InfluxDB 1.x 与 VictoriaMetrics,为未来更多数据库(TimescaleDB/PostgreSQL)留扩展点。
> 见 docs/STORAGE_REFACTOR_SPEC.md。不破坏 104/102/Modbus/OPCUA/MQTT。
> 完成后填末尾「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。
> 版本: 2026-08-28

---

## 一、步骤 2 任务(单提交 refactor(storage): 步骤2 ...)

### 1. StorageBackend trait 抽象

- 新增 trait(在 scada_influx.rs 或新 scada_storage.rs):
  ```
  trait StorageBackend: Send + Sync {
      fn kind(&self) -> &'static str;                     // influx | victoria | ...
      fn write(&self, agent: &ureq::Agent, cfg: &StorageConfig, body: &str) -> Result<(), String>;
      fn test(&self, agent: &ureq::Agent, cfg: &StorageConfig) -> Result<String, String>;
  }
  ```
- 两个实现:
  - `Influx1xBackend`: POST /write?db={db}&precision=ms(现逻辑);
  - `VictoriaBackend`: 单机同 /write,集群 /insert/0/influx/write(现 write_endpoint 逻辑拆出来);
    test 用 /health 返回 OK。
- 后端由 cfg.storage_type 选择,运行时热切换(改配置即换后端对象)。

### 2. sink 循环面向 trait

- sink_loop / flush 改为调用 trait 的 write/test,不再内联写 HTTP;
- InfluxSink 内部持 Box<dyn StorageBackend>,update_config 时按 storage_type 重建。

### 3. 顺带修 opcua 测试端口竞态 flaky

- opcua 两个测试用 free_port() 存在 TOCTOU 竞态(释放端口后 server 绑定前被抢),
  workspace 并行跑偶发 AddrInUse;
- 修复: 让两个 opcua 测试**串行**(或用互斥锁)或改用更可靠的端口获取方式;
- 至少保证 cargo test --workspace 连续多次全绿。

### 4. 测试

- 后端切换: 配置 influx→victoria,断言 write_endpoint 从 /write 切到 /insert/0/influx/write;
- 内存 mock 后端验证 sink 循环调用 trait.write;
- 单元测试覆盖 Influx1x/Victoria 的 write endpoint 拼接 + auth 头。

---

## 二、完成标准

1. cargo test -p iec104master-app 全绿(后端切换 + mock 后端);
2. cargo test --workspace 连续两次全绿(opcua 端口竞态已修);
3. 中文提交 refactor(storage): 步骤2 ...,单提交;
4. 填「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。

---

## pi 修复记录(pi 填写)

- 提交: `refactor(storage): 步骤2 StorageBackend trait + 后端切换`,单提交合入 main。
- 变更文件: `crates/iec104master-app/src/scada_influx.rs`、`crates/iec104master-app/src/opcua/mod.rs`、`crates/iec104sim-core/tests/common/harness.rs`。

### 修复内容

1. **StorageBackend trait 抽象**: 新增 `pub trait StorageBackend: Send + Sync`(kind/write/test 三方法);实现 `Influx1xBackend`(POST /write?db={db}&precision=ms,test 用 /ping 读版本串)与 `VictoriaBackend`(单机 /write,集群 /insert/0/influx/write,test 用 /health 期望 "OK");`make_backend()` 按 `storage_type` 选择后端。配置仍沿用 `InfluxConfig`(已含 storage_type/vm_cluster 维多利亚选项),避免破坏前/后端既有契约。
2. **sink 循环面向 trait**: `InfluxSink` 增持 `Arc<RwLock<Box<dyn StorageBackend>>>`;`new()` 用 `make_backend` 初始化,`update_config()` 在 storage_type 变化时重建后端对象(运行时热切换);`sink_loop`/`flush` 改为调用 trait 的 `write`(读当前后端),不再内联 HTTP;`test()` 改为 `make_backend(cfg).test(...)`。
3. **opcua 端口竞态修复**: 两个 OPC UA 集成测试 `opcua_poll_reads_points_from_embedded_server` / `opcua_write_remote_control` 用 `tokio::sync::Mutex` 串行(消除 `free_port` TOCTOU,任一时刻只绑定一个端口);顺带把 `iec104sim-core` 共享测试 harness 的 `free_port()` 改为进程内单调递增计数分配 + 端口探测(PID 偏移基址),消除同机并行测试二进制互相争抢端口导致的 AddrInUse(workspace 连续 3 次全绿)。
4. **测试**: 新增 `backend_switch_endpoint`(influx→victoria 端点从 /write 切 /insert/0/influx/write + make_backend 选择)、`sink_loop_calls_trait_write_mock_backend`(注入 mock 后端验证 sink 调 trait.write)、`backend_test_endpoint_and_auth`(端点 + auth 头拼接)。

### 验证

- `cargo test -p iec104master-app` → 74 passed / 0 failed(新增 3 个后端测试)。
- `cargo test --workspace` → 连续 3 次全绿(389 passed / 0 failed,无 AddrInUse)。
- `cd master-frontend && npx vue-tsc -b` → EXIT 0(未改前端类型)。

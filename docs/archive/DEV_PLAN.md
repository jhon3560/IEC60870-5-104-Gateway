> ⚠️ **历史归档（不再维护，不代表当前实现）** —— 活文档见 [../README.md](../README.md)

# SCADA 数据采集网关 — 开发规划 v1.0

> 状态：执行中。基于 2025-07 架构评估结论（评估详情见 git 历史 / 会话记录）。

## 0. 架构决策（已拍板）

| 决策 | 结论 |
|------|------|
| D1 后端形态 | **纯 Rust 进程内**。iec104sim-core 作为采集引擎直接跑在 Tauri 进程内，放弃 Go 网关方案 |
| D2 历史存储 | SQLite 归档起步（SOE 全量 + YC 周期聚合），InfluxDB 作为后期可选 sink |
| D3 前端路由 | vue-router。`/iec104`（原调试模式）+ `/scada/*`（SCADA 主界面）两个 layout 级路由 |
| D4 主键统一 | `stations.station_id`（TEXT 业务码）为全库外键；`stations.id` 仅内部 rowid |
| D5 双模式 | 保留"104 采集"原模式作为协议调试工具，SCADA 模式为主界面 |

## 1. 总体架构

```
┌─────────────────────────────────────────────────────┐
│ Tauri 2 桌面应用（iec104master-app）                  │
│  Vue 3 前端（vue-router 双路由）                       │
│   ├─ /scada/*  SCADA 主界面（配置/监控/调试/SOE）      │
│   └─ /iec104   原协议调试模式（保留）                   │
├─────────────────────────────────────────────────────┤
│ Rust 后端（进程内）                                   │
│  scada_db      SQLite 配置库（groups/stations/links/  │
│                points/station_params/soe_archive）    │
│  scada_cmd     Tauri 命令层                           │
│  scada_runtime 运行时引擎                             │
│   ├─ RuntimeManager  全站生命周期管理                 │
│   ├─ StationRuntime  单站：链路集合 + 活跃链路仲裁     │
│   ├─ LinkRuntime     单链路：包装 MasterConnection     │
│   ├─ health          健康指标（心跳/丢包/RTT）         │
│   ├─ dispatcher      数据分发：变换→映射→快照/SOE      │
│   └─ switch          主备仲裁（优先级+抢占回切延迟）   │
│  iec104sim-core 协议引擎（扩展地址长度参数+健康指标）   │
└─────────────────────────────────────────────────────┘
```

## 2. 分阶段任务

### Phase 0 — 基座整顿 ✅ 完成
- [x] 架构决策 D1~D5(修改: D3 改为保留 mode-tabs,不引入 vue-router——双模式通过 App.vue 页签切换,默认 SCADA)
- [x] DB v2：统一 TEXT 外键、补字段(TLS/enabled/分类)、seed 参数、CRUD 闭环、ScadaError、单测
- [x] 事件通道：scada-event(link_state/active_link/data/soe 四类 payload)
- [x] 全量单测(DB CRUD/级联/参数 upsert/SOE 归档)

### Phase 1 — 运行时引擎 ✅ 完成
- [x] core 扩展：AsduLayout(CA 1/2、COT 1/2、IOA 1/2/3)主站收发双向参数化 + gi_with_ioa
- [x] scada_runtime：RuntimeManager/StationRuntime/LinkRuntime/督导任务/仲裁/工程变换/SOE 检测
- [x] 仲裁规则：同时连接、优先级选择、故障即切、高优先级稳定 3s 抢占、仅健康链路候选
- [x] 命令：站/链路启停、总召/对时/电度/遥控、详情/状态/日志
- [x] 测试：E2E 双链路(连接真实从站、GI 入快照、主停备接管、恢复抢占)、去重、变换

### Phase 2 — 实时数据与 SOE ✅ 完成
- [x] 每站实时快照 + 工程变换(scale/offset/invert)
- [x] SOE 检测 + 环形缓冲(2000/站) + SQLite 归档(独立写线程批量事务)
- [x] 前端 StationMonitor(虚拟滚动/分类/品质高亮)、EventLog(倒序/筛选/翻页)、Dashboard
- [x] 事件驱动推送 + 5s 轮询兜底

### Phase 3 — 配置管理与调试面板 ✅ 完成
- [x] ConfigManager：单位树(递归增删改)、子站/链路(含 TLS)/测点/参数表单(参数说明 tooltip)、批量导点
- [x] DebugConsole：每站链路状态灯、通信日志、总召/对时/电度召唤、遥控(5 类命令)
- [x] 默认 SCADA 模式，"104 协议调试"保留为次入口

### Phase 4 — 打磨与交付 ✅ 完成
- [x] 从站(模拟器)侧 AsduLayout 支持: SlaveTransportConfig/SlaveServerConfig 服务器级布局,
      收包(CA 解码/控制解析)与发包(build_i_frame/encode_* / GI/CI/周期/突发)全链路参数化
- [x] layout_interop 集成测试: 1/1/2 布局 GI 往返 + 遥控写回;默认布局互通回归
- [x] 点表批量导入(文本框: 点号,名称,分类,类型ID,比例,偏移)
- [x] REQUIREMENTS.md 架构章节更新为 Rust 进程内方案
- [x] 验收对照 3.1~3.8:
     3.1 层级管理✅ 3.2 主备切换✅(仲裁+稳定期抢占) 3.3 在线管理✅(热更新)
     3.4 实时监控✅(虚拟滚动/分类/品质) 3.5 SOE✅(归档+倒序+筛选)
     3.6 配置管理✅(全参数+说明) 3.7 调试面板✅(状态灯/日志/总召/遥控)
     3.8 存储✅(SQLite 配置+归档;InfluxDB 记为后期可选 sink)

### Phase 5 — InfluxDB 1.x 时序存储 ✅ 完成
- [x] scada_influx 模块: 行协议编码(转义/整型 i 后缀/NaN 拒写)、
      HTTP POST /write 批量写线程(1s/2000 行一冲,5s 超时,Basic 鉴权)
- [x] 三类数据: 测点变位(scada_point)、SOE(scada_soe)、周期快照(间隔可配)
- [x] 有界缓冲(2 万行),Influx 宕机丢弃计数,网关内存有上界
- [x] 配置存 SQLite(应用设置表 v3 迁移),热更新生效;测试连接(/ping 回显版本)
- [x] 前端配置面板: 开关/地址/库/鉴权/快照间隔 + 写入统计展示
- [x] 测试: 行协议格式/转义/配置校验 + 假 HTTP 服务端到端批量写入

### Phase 6 — 运行/展示分离(守护进程 + 控制台) ✅ 完成
- [x] scada_runtime 去 Tauri 化: 事件总线(broadcast)替代 AppHandle
- [x] scada_service: 配置/运行操作纯服务层,tauri 命令与守护进程共用
- [x] scada_gatewayd 守护进程: axum REST(/api/*)+ WS(/api/ws 事件推送)
- [x] 鉴权: SCADA_GATEWAY_TOKEN Bearer 令牌(WS 走 ?token=);无令牌仅限回环
- [x] 绑定 0.0.0.0:9090,任意主机可远程配置/监视
- [x] 前端改为 REST+WS 传输(不再 invoke),离线横幅 + 守护进程地址/令牌设置
- [x] systemd: default.target + linger,纯无头运行,不依赖图形会话
- [x] 验证: 401 鉴权、状态/链路/WS 推送、跨 API 启停 L1 抢占回归

### 后续可选项(未阻塞交付)
- [ ] 高可用方向(用户确认验收后启动)
- [ ] 点表 CSV 导入导出 / InfluxDB 2.x / 配置 JSON 导入导出

## 3. 风险清单
1. core 编解码参数化影响全链路，需默认组合（2B/2B/3B）零回归
2. 多链路同连 RTU 的数据去重与仲裁需同步设计
3. 切换瞬间 SOE 缓冲窗口防丢/防重
4. SQLite 归档写放大 → 独立写线程 + 批量事务

## 4. 数据模型（v2 目标）

```
groups(id, name, parent_id, sort_order)
stations(id, station_id TEXT UNIQUE, group_id, name, enabled, created_at)
links(id, station_id TEXT→stations.station_id, link_id, name, ip, port,
      common_addr, role, priority, enabled, tls 五件套, tls_version)
points(id, station_id TEXT, point_id, target_name, category YX/YC/SOE/KWH,
       asdu_type_id, unit, scale, offset, invert, range_lo, range_hi)
station_params(station_id TEXT UNIQUE, asdu_addr_len, cot_len, ioa_len,
       t0..t3, k, w, gi_ioa, gi_interval, counter_interval, clock_sync_interval)
soe_archive(id, station_id TEXT, ts, point_id, old_value, new_value, quality, source_link)
```

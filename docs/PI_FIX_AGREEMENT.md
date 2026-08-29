# pi agent 编码任务 · P1 严重缺陷修复(第 3 批: 安全+前端+工程化 16 项 P1-15..P1-30)

> 背景: workbuddy 审计(AUDIT-2026-08-29.md)的 P1 层已被 dsh 逐行核实全部属实。
> 本批修复剩余 P1(P1-15..P1-30)。P1-17 已在 P1-13 批次修复,本批仅复核。
> 不破坏 104/102/Modbus/OPCUA/MQTT/存储。完成后填「pi 修复记录」并把 REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。
> 版本: 2026-08-29

---

## 通用要求(硬性)

- 每项(或紧密相关一组)一个独立提交,中文 commit,格式 `fix(scope): 简述(动机/影响)`。
- 修复后本地跑: `cargo test --workspace` 与 `cd master-frontend && npx vue-tsc -b && npm test`,记录结果。
- 不得改动本任务书未提及的模块;不得触碰时序库存储模式;不得破坏前两批 P0/P1-1..14 的修复。

---

## P1-15 无 HTTPS 支持、无安全响应头 (fix(security))

- 文件: crates/iec104master-app/src/bin/scada_gatewayd.rs(router 层)
- 问题: 全仓无 Strict-Transport-Security / X-Frame-Options / X-Content-Type-Options / Content-Security-Policy;CORS 允许本机任意端口 + allow_credentials;CORS 缺失。
- 修复: 在 router 挂一个全局 `SetResponseHeaderLayer`(或等价中间件):
  - `X-Content-Type-Options: nosniff`
  - `X-Frame-Options: DENY`(或 SAMEORIGIN,视前端是否需要 iframe 嵌套)
  - `Referrer-Policy: no-referrer`
  - Cookie 加 `Secure`(仅当 HTTPS 场景;保守可仅加同源相关头)
  注意: 本项目默认 HTTP 明文(局域网),不强制 HSTS;但至少补 nosniff/frame 防点击劫持。
- 测试: 现有 REST 用例保持通过;补一条响应头存在的断言(如可行)。

## P1-16 无请求体大小限制 (fix(security))

- 文件: crates/iec104master-app/src/bin/scada_gatewayd.rs(router)
- 问题: 全仓无 DefaultBodyLimit,CSV 导入/批量加点无条数上限。
- 修复: 全局 `.layer(DefaultBodyLimit::max(8 * 1024 * 1024))`(CSV 放宽);`bulk_create_points` 与 `import_points_csv` 加显式条数上限(如 100_000,与文档一致)。
- 测试: 现有导入用例保持通过。

## P1-17 config-sync 明文覆盖 (复核)

- 已在 P1-13 批次(commit 1fa283b)修复: 集群未启用直接拒绝、解密失败返回 Err。本批仅复核无残余(若发现"集群启用但令牌为空仍明文直通"的边角,补一条拒绝)。

## P1-18 config-dump 明文返回含 InfluxDB 口令 (fix(security))

- 文件: crates/iec104master-app/src/bin/scada_gatewayd.rs:469-489 + scada_db.rs 相关
- 问题: `/api/cluster/config-dump` 返回完整配置,含 InfluxDB password 明文;集群未启用时加密形同虚设。
- 修复: dump 中对 `password`/`token` 字段脱敏(如置空或 "***");集群未启用时该端点返回 404/403。
- 测试: 补 dump 不含明文口令的断言。

## P1-19 SSRF 原语 (fix(security))

- 文件: crates/iec104master-app/src/scada_mqtt.rs:205-209、scada_service.rs:695-697、scada_influx.rs validate
- 问题: `/api/influx/test`、`/api/mqtt/test`、链路目标地址可让网关向生产网任意 IP:port 发起连接(内网探测)。
- 修复: 对 host 做内网/RFC1918/link-local/回环段拒绝(除非显式允许内网部署的开关);至少对 test 端点做目标 IP 校验并拒绝非预期地址。
- 注意: 本项目本身是内网网关,阻断需保守——建议只对"明显不合理的地址"(如 metadata 169.254.169.254、0.0.0.0、回环)拒绝,并保留局域网直连。
- 测试: 现有 test 端点用例保持通过。

## P1-20 CSV 导出无公式注入防护 (fix(security))

- 文件: crates/iec104master-app/src/scada_service.rs:952-958(`csv_escape`)、EventLog.vue 导出
- 问题: 以 `= + - @` 开头的单元格导出后被 Excel 按公式执行。
- 修复: `csv_escape` 对以 `= + - @ TAB CR` 开头的单元格前置单引号 `'`。
- 测试: 补公式注入前缀被转义的用例。

## P1-21 SOE 查询参数 camelCase vs snake_case (fix(api))

- 文件: crates/iec104master-app/src/bin/scada_gatewayd.rs:72-77(`SoeQuery`)
- 问题: 后端 `SoeQuery` 无 `#[serde(rename_all = "camelCase")]`,前端 stationId/beforeId/limit 被忽略 → 子站过滤失效 + loadMore 无限重复。
- 修复: `SoeQuery` 加 `#[serde(rename_all = "camelCase")]`。
- 测试: 补 SoeQuery camelCase 解析用例(如可行);现有 SOE 用例保持通过。

## P1-22 WS 重连定时器无法取消 (fix(ui))

- 文件: master-frontend/src/api/scada.ts:130-134(`scheduleWsRetry`)
- 问题: `setTimeout(ensureWs, delay)` 未保存 timer id,登出后仍无限重连风暴。
- 修复: 保存 timer id;`disconnectEvents`/`setDaemon` 中 `clearTimeout`;401/1008 时停止重连;退避加 ±30% 抖动(可选)。
- 测试: 现有 useScada/scada 用例保持通过。

## P1-23 遥控缺 in-flight 保护 (fix(ui))

- 文件: master-frontend/src/views/scada/DebugConsole.vue:320-355
- 问题: 发送按钮无 `:disabled`,`await run(...)` 期间可再次点击再次确认 → 同一 IOA 连发多条遥控。
- 修复: 加 `ctrlBusy` 状态锁按钮;activeLink 为空时禁用发送并提示。
- 测试: 现有 debugConsole 用例保持通过。

## P1-24 遥控对象纯手输,无点表联动 (fix(ui), 优先级较低)

- 文件: master-frontend/src/views/scada/DebugConsole.vue:92-96
- 问题: IOA/值纯手输,无测点名称回显,易误遥控。
- 修复: 改为从点表选择测点并回显名称/当前值;默认值清空(可选,若点表联动成本高则本批可只做"回显名称提示")。
- 测试: 现有用例保持通过。

## P1-25 覆盖导入无二次确认 (fix(ui))

- 文件: master-frontend/src/views/scada/ConfigManager.vue:524-539
- 问题: replaceMode 勾上即先清后导,无确认;CSV 有误 0 条新增时点表已被清空。
- 修复: replaceMode 为真时 `window.confirm`(显示将删除现有 N 个测点);导入前校验行数,0 行拒绝覆盖。
- 测试: 现有用例保持通过。

## P1-26 万级点表无虚拟滚动 (fix(ui), 优先级较低)

- 文件: master-frontend/src/views/scada/ConfigManager.vue:94-115
- 问题: 全量 `v-for` 渲染,万点卡死。
- 修复: 复用 frontend/src/components/DataPointTable.vue 的 spacer-row 虚拟滚动方案(或提取到 shared-frontend)。若成本过高,本批可先加 `shallowRef` + 分页/虚拟化最小实现。
- 测试: 现有 dataTableVirtualScroll 用例保持通过。

## P1-27 CI 无 clippy/fmt/audit (fix(ci))

- 文件: .github/workflows/test.yml
- 问题: 只有 cargo test,无 clippy/fmt/audit/覆盖率。
- 修复: 增加 `cargo clippy -- -D warnings`(先只告警不 -D 也行,避免存量告警阻塞)、`cargo fmt --check`、`cargo audit`(或 cargo-deny)步骤;加 rust-toolchain.toml 锁定。
- 注意: 若存量代码 clippy 告警过多,先 `cargo clippy -- -A <存量告警>` 或仅跑 fmt --check + audit,避免 CI 全红。
- 测试: 本地跑 cargo clippy/fmt 确认当前代码基线(记录告警数)。

## P1-28 systemd 以 root 运行、无加固 (fix(deploy))

- 文件: scripts/make_deploy_pkg.sh(约 53/84-103/65-68)
- 问题: unit 无 User=、无 NoNewPrivileges/ProtectSystem/PrivateTmp;SVC_USER 死变量;升级不备份 DB。
- 修复: unit 加 `User=scada` + `NoNewPrivileges=true` + `ProtectSystem=strict` + `PrivateTmp=true` + `ProtectHome=true`(按需)+ `ReadWritePaths=`;升级前备份 `data/scada.db` 并保留 `scada_gatewayd.prev`。
- 测试: `bash -n` 语法检查脚本。

## P1-29 依赖 idna 0.1.5(RUSTSEC-2024-0421) (fix(deps))

- 文件: Cargo.lock(经 opcua 0.12.0 → url 1.7.2 → idna 0.1.5)
- 问题: idna 0.1.x 受 RUSTSEC-2024-0421 影响。
- 修复: 尝试 `cargo update -p idna` 或 `cargo update -p url --precise 2.5.8`;若受 opcua 0.12 约束无法升级,则记录残余风险(不要强行升级 opcua 破坏 OPC UA 集成),并确保 P1-27 的 cargo audit 能让该告警在 CI 可见。
- 测试: `cargo build --workspace` 通过;记录 idna 版本变化。

## P1-30 数据库迁移非事务化,v6→v7 不可重入 (fix(db))

- 文件: crates/iec104master-app/src/scada_db.rs:198-359(迁移段)
- 问题: execute_batch 不包事务;v6→v7 的 DROP TABLE points + ALTER RENAME 之间崩溃 → points 不存在且 user_version 仍 6,重跑 INSERT ... FROM points 报 no such table。
- 修复: 每个版本段用 `conn.transaction()` 包裹(execute_batch 改 transaction.execute_batch);v6→v7 前先探测表存在性(与 v7→v8 的幂等模式一致)。
- 测试: 现有迁移幂等测试(1225-1351)保持通过;补 v6→v7 幂等用例(如可行)。

---

## 完成标准

1. `cargo test --workspace` 全绿;
2. `cd master-frontend && npx vue-tsc -b && npm test` 全绿;
3. 每项独立提交,中文 commit;
4. 末尾填「pi 修复记录」并把 REVIEW_LOOP.md 顶部 `# STATUS` 改为 WAITING_REVIEW。

---

## pi 修复记录

(待 pi 填写)
---

## pi 修复记录(2026-08-29,pi/flash)

16 项全部处理完毕(逐项独立提交,中文 commit)。P1-17 为复核(补 1 处残留边角)。
验证:`cargo test --workspace` 全绿(38 套件 0 失败)+ `cd master-frontend && npx vue-tsc -b` 0 错 + `npm test` 81/81 通过(15 文件)。

| 项 | 结果 | commit |
|---|---|---|
| P1-15 安全响应头 | 挂 SetResponseHeaderLayer 全局三件套(nosniff/DENY/no-referrer);HTTP 局域网不强制 HSTS,Cookie 不追加 Secure(桌面壳跨源) | 7818b82 |
| P1-16 请求体大小限制 | 全局 RequestBodyLimit 8MB;bulk_create_points / import_points_csv 显式 10 万条上限,超限拒绝不清库 | 0d1bf19 |
| P1-17 config-sync 复核 | 复核发现残余:集群启用但令牌为空时 decrypt 明文直通(encrypt/decrypt 空令牌=原样透传,启动自动禁用可被运行时 API 重开绕过);config-sync 处理处补拒绝 | 7897ae0 |
| P1-18 config-dump 口令泄露 | 集群未启用/无管理器/令牌为空 → 404;启用时 dump 中 influx_config 口令置空再 AES 加密返回(推送同步 broadcast_config 仍走 export_config 原样加密,不受影响) | 6e2465d |
| P1-19 SSRF | 新增 reject_ssrf_host:拒绝未指定/广播/链路本地(含云元数据 169.254.169.254)/组播,主机名解析后逐 IP 校验防 DNS 重绑定;保留回环与局域网直连;接入 Influx/MQTT validate(test 与保存路径共用) | f4802b1 |
| P1-20 CSV 公式注入 | 后端 csv_escape 与前端 EventLog 导出:以 = + - @ TAB CR 开头前置单引号 | 07e43d3 |
| P1-21 SoeQuery camelCase | SoeQuery 补 #[serde(rename_all = "camelCase")],stationId/beforeId/limit 恢复生效 | aaee454 |
| P1-22 WS 重连风暴 | 保存 timer id;disconnectEvents/setDaemon 清理并归零退避;close 1008 / 未 open 且无令牌(401 握手失败)停止重连;退避 ±30% 抖动 | f047e0d |
| P1-23 遥控 in-flight | ctrlBusy 锁发送按钮(await 全程锁定+重复点击忽略);无活跃链路禁用发送并提示 | 69b6ed0 |
| P1-24 遥控点表联动 | 按子站加载点表,IOA 输入回显名称/分类/单位(未配置告警),datalist 供选择 | 03b618a |
| P1-25 覆盖导入确认 | replaceMode 时 window.confirm(显示将删除现有 N 个测点);导入前校验行数 0 行拒绝覆盖 | fbae37c |
| P1-26 点表虚拟滚动 | 复用 DataTable spacer 方案:固定行高+可视区切片+translateY,表头吸顶,切站重置滚动位 | 8cfa9e6 |
| P1-27 CI clippy/fmt/audit | clippy --cap-lints warn 只报不阻(存量 122 告警含 iec104sim-core never_loop deny,不在本批范围);fmt --check 报告不阻断(存量 1146 diff);独立 audit job(cargo-audit,已知告警可见不阻断);rust-toolchain.toml 锁定 stable+clippy/rustfmt | df167c0 |
| P1-28 systemd 加固 | 系统级 User=scada 专用账号(自动建用户)+NoNewPrivileges+ProtectSystem=strict+ProtectHome+PrivateTmp+ReadWritePaths;用户级同加固(不含 ProtectHome);升级前备份 data/scada.db→.bak 并保留 scada_gatewayd.prev;bash -n 通过 | ea8c832 |
| P1-29 idna 0.1.5 | 尝试升级:opcua 0.12.0 硬依赖 url 1.7.2(url 1.x 仅支持 idna 0.1.x),cargo update 无更新可用,url 2.5.8 与 opcua 不兼容(任务书禁止强升 opcua);残余风险记录,RUSTSEC-2024-0421 经 P1-27 的 cargo audit 在 CI 可见;无 Cargo.lock 改动 | — |
| P1-30 迁移事务化 | 每个版本段包 conn.transaction();v2→v5 索引按表存在性创建;v6→v7 整体事务 + 先探测表存在性并兑底恢复历史残留(points_new→points,数据不丢);补 v6→v7 幂等用例 | 971fd6b |

未改动模块:时序库存储模式(Influx1x/Victoria write/test 路径未动)、iec104sim-core、前两批 P0/P1-1..14 修复。

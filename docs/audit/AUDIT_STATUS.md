# SCADA 审计状态登记（AUDIT_STATUS）

> **新方向（2026-12-17）**：光伏四可装置为新产品范围（需求/架构/模板见 docs/PV_FOUR_OBSERVABLE_*、deploy-templates/pv/）；v1.0 核心/DTU 软件基线已落地（crates/pv-gateway），但**未纳入本台账/状态统计**，上线前另立审计、验收与接受风险。
> 更新：2026-12-17。适用基线：SCADA 仓库审计修复提交 **565564b**（台账建立时 HEAD **4208588**，其后仅文档/技能/台账提交）。上轮：docs/AUDIT_2026-12.md；本轮：docs/AUDIT_2026-12-17.md；流程：docs/AUDIT_SOP.md；接受风险：docs/audit/ACCEPTED_RISKS.md。
> 状态口径：**Resolved**=已修且有回归/独立验证；**Outdated**=复核为非问题/已被后续修复取代；**Accepted**=按边界或延后接受（需在 ACCEPTED_RISKS 登记、待发布/安全负责人签字）；**Open**=未修且未接受（阻塞放行）；**Field**=需真机/现场验证（发布门禁）。
> 原则：本表是“上轮发现 → 本轮 delta → 当前状态”的唯一台账；新审计先做 delta，不重复把 Accepted 边界当新缺陷。 威胁模型/矩阵见 docs/audit/THREAT_MODEL.md、CONFORMANCE_MATRIX.md；CI 门禁见 .github/workflows/test.yml、scripts/audit-gate.sh。

## 1. 本轮 Delta 摘要（2026-12-17）

- **代码未漂移**：审计修复提交 565564b 之后无生产代码变更（后续提交仅 docs/README/.gitignore/.agents 与审计台账）；复验以生产代码树为准。
- **回归复验**：cargo test --workspace --no-fail-fast = **564 passed / 0 failed / 7 ignored（54 测试目标）**；前端 vitest **81 + 93** 通过；vue-tsc -b 通过；cargo clippy --workspace --all-targets 0 error（仅 warning）；clippy 基线不再被 cap-lints 掩盖；tls_e2e 2 例按预期 ignored（需 root；上轮已 root 验证）。
- **本轮发现**：高危 11、中危 20+、低危/Info 若干（详见 docs/AUDIT_2026-12-17.md）；**当前开放高危 = 0**。已修项均有红→绿/参考实现/真实进程证据；未修项集中登记为 Accepted（见 ACCEPTED_RISKS）。
- **本轮 delta 变化**：
  - 上轮 AUDIT_2026-12 已修项全部复核仍有效（无回归）；其中若干被本轮扩展：M4→IEC104-06（CA 参与遥控匹配）、S1/S2→C1（限速原子预占/Argon2 闸门）、O7→UA-1（自适应 MaxNodesPerRead）等。
  - 上轮 §9 已知边界（SAv5、OPC UA subscription/browse、MQTT TLS、会话/RBAC/遥控审计等）仍为 Accepted/backlog，未重复计为新缺陷。
  - 本轮部分修复链：C8 为“已修/部分”（GI 任务 server 级取消残余）；IEC104-11/12 修复但 wait_window 策略保留；C6 理论竞态未修；X-1 未修（已留 ignored 复现）。
- **本轮未关闭项**：X-1（Accepted deferred）、C6（Accepted）、IEC104-10（Accepted）、wait_window（Accepted）、C9–C13（Accepted backlog）、CG-04（Accepted 清理）、UA-3/4、FT12-4、MB-7、IF-5/6、SEC-03/06、前端加固、CI/脚本项（Accepted）；真机/现场项（Field）。
- **放行判断**：0 open High；待签字 Accepted 风险见 ACCEPTED_RISKS；真机/现场门禁未完成 → **可进入 RC/试点候选，正式 GA 需完成签字 + 现场验收**。

## 2. 本轮发现状态表（AUDIT_2026-12-17）

| ID | 级别 | 主题/结果 | 状态 | 证据/回归 | 备注 |
|---|---|---|---|---|---|
| IEC104-01 | High | 默认 GI/CI 省略 IOA → 标准从站断链；默认改标准带 IOA=0 + DB v14→v15 迁移 | Resolved | SCHEMA_VERSION=15；lib60870 互通；回归 | — |
| IEC104-02 | High | STARTDT 前/STOPDT 后 I 帧业务未门控；GI 无数据/ACT_TERM | Resolved | 从站状态机回归 | — |
| IEC104-03 | High | 未知 CA 的 GI/CI/对时/测试回正 ACT_CON 且执行 | Resolved | 统一 COT=46N 回归 | — |
| IEC104-04 | High | GI QOI/CI QCC 写死必带 IOA 偏移 | Resolved | 对象区长度兼容回归 | — |
| IEC104-05 | Medium | 从站不支持 C_TS_TA_1(107) | Resolved | lib60870/c104 test() | — |
| IEC104-06 | Medium | 主站遥控确认未匹配 CA，多 CA 串扰 | Resolved | CA 四元组匹配回归 | 扩展上轮 M4 |
| IEC104-07 | Medium | 明文 t2/t3 与 STOPDT 未持 plain_write_lock | Resolved | PlainWriter/STOPDT 加锁 | — |
| IEC104-08 | Medium | 非法短长度吞下一帧 0x68 | Resolved | extract_apdu_frames 重同步回归 | — |
| IEC104-09 | Medium | 不响应 STARTDT 的非标子站兼容 | Resolved | startdtCompat/DB/UI/运行时回归 | 默认仍标准 |
| IEC104-10 | Medium | 主站不跟踪 GI ACT_CON/ACT_TERM（可观测性） | Accepted | 报告 §8；无告警/计数 | 接受项 R04 |
| IEC104-11 | Medium | 从站 wait_window 超 k 1s 强制放行 | Resolved | stop 70s→~8s/0.5s；策略保留 | 残余 R03 |
| IEC104-12 | Low | 队列溢出时 last_sent 误更 | Resolved | 回归 | — |
| IEC104-13 | Low | k=0、M_EP 长度、N(S) 32771 回绕 | Outdated | 复核为非问题/实测无丢 | 非缺陷 |
| IEC104-14 | Low | 连接代际竞态（并入 C6） | Outdated | 归入 C6 | 见 C6 |
| IEC102-1 | High | 旧 102 忽略 TESTFR CON | Resolved | 旧 102 回归 | — |
| IEC102-2 | High | S 帧 N(R) 不释放 k 窗口 | Resolved | 旧 102 回归 | — |
| IEC102-3 | Medium | 旧 102 已发 I 帧无 t1 | Resolved | 回归 | — |
| IEC102-4 | Medium | 断链后 is_initialized 残留 | Resolved | 回归 | — |
| FT12-1 | Medium | 重试翻转 FCB（从站重复执行） | Resolved | 从站/参考实现回归 | — |
| FT12-2 | Medium | 直接数据帧应答被当 ACK 吞 | Resolved | 回归 | — |
| FT12-3 | Medium | 从站无 FCB 重复帧保护/广播应答 | Resolved | 从站回归 | — |
| FT12-4 | Low | 固定帧 ACD/DFC、slave class2、SQ=1 边界 | Accepted | 报告 §8；已记录 | 接受项 R07 |
| MB-1 | High | Modbus TCP 无超时（半开永久挂起） | Resolved | MBAP+2s+连接超时；探针 | — |
| MB-2 | Medium | 非标 tx/UnitID 被拒、写回显未校验 | Resolved | 容忍/严格校验回归 | — |
| MB-3 | High | 单区失败丢弃整轮/坏区拖死链路 | Resolved | 按块容错+IV 回归 | — |
| MB-4 | Medium | RTU 迟到应答数据串点 | Resolved | 回归 | — |
| MB-5 | Medium | 遥控 IOA 16 位截断/双寄存器跨 65535 | Resolved | 回归 | — |
| MB-7 | Low | UDP 写回显/广播/RTU 广播/超时参数 UI | Accepted | 报告 §8 | 接受项 R07 |
| UA-1 | High | 固定 500 节点/读遇小 MaxNodesPerRead 整批失败 | Resolved | 自适应减半；asyncua 动态验证 | — |
| UA-2 | Medium | Bad 状态伪造 YX=false/旧值仍 good | Resolved | asyncua badstatus 验证 | — |
| UA-3 | Low | OPC UA 用户名认证未接线 | Accepted | 报告 §8 | 接受项 R07 |
| UA-4 | Low | Basic256Sha256/PKI 无真实证书动态验证 | Accepted | 报告 §8；真机/现场 | 接受项 R07/R10 |
| MQ-1 | High | MQTT 单分支排空 >512 条死锁 | Resolved | 回归 | — |
| MQ-2 | High | QoS1 落盘游标入队即推进（断线丢数） | Resolved | 回归 | — |
| MQ-4 | High | 落盘缓冲跨线程无锁 | Resolved | 回归 | — |
| MQ-5 | Medium | 新旧消息乱序 | Resolved | spool 严格旧→新 | — |
| MQ-6b | Medium | 同批 PUBACK+EOF 误判 | Resolved | 回归 | — |
| IF-1 | High | Influx 满队列丢数据 | Resolved | 队首最旧批溢出回归 | — |
| IF-2 | High | Influx 越序 | Resolved | 回归 | — |
| IF-3 | Medium | Influx 停用清空问题 | Resolved | 回归 | — |
| IF-4 | Medium | Influx O(N²) | Resolved | 回归 | — |
| IF-5 | Low | Influx 配置读锁跨 HTTP | Accepted | 报告 §8 | 接受项 R07 |
| IF-6 | Low | URL 未编码/重定向、溢出在 dispatch 线程 I/O | Accepted | 报告 §8 | 接受项 R07 |
| X-1 | Medium | 4 字节累计量 ≥2^31 在 i32 回绕为负 | Accepted | [ignore] 复现（audit_legacy_iec102.rs:430） | 接受项 R01（deferred） |
| C1 | High | 登录限速 TOCTOU + Argon2 同步阻塞 | Resolved | 40 并发仅 4 次 Argon2；/api/status ≤15ms | 扩展上轮 S1/S2 |
| C2 | High | 集群慢拉取旧 rev 覆盖新配置 | Resolved | 同锁同事务比较；revision 严格单调 | — |
| C3 | High | 删除子站 vs reconcile 幽灵站/孤儿链路 | Resolved | ghost/orphan 复跑 | — |
| C4 | High | 主站 connect 阻塞 async 握手 | Resolved | 异步 connect/TLS spawn_blocking；health 0ms | 含 CG-03 |
| C5 | Medium | 首召与周期召双发 GI | Resolved | 启动 GI=1 | — |
| C6 | Medium | teardown 2s 超时后旧 receiver 代际竞态 | Accepted | 未动态复现；共享 shutdown_flag/protocol 仍在 | 接受项 R02 |
| C7 | Medium | 从站 accept 内联 TLS 握手阻塞 | Resolved | TLS 握手移入独立任务 | — |
| C8 | Medium | 不 ACK 对端 stop 等 cyclic 逐点 1s | Resolved | 80 点 stop 501ms；GI server 级取消残余 | 残余接受 R06 |
| C9–C13 | Low/Med-Low | FT1.2 串口共享总线/cmd 无界；Tauri 锁粒度；update 单飞；arbiter panic；dispatch 锁范围 | Accepted | 报告 §8.5 | 接受项 R06 |
| CG-01 | Medium | send_raw_apdu 未注册/孤岛 | Resolved | 注册命令+UI+静态测试（master 32/sim 45） | — |
| CG-02 | Medium | 分组召唤零生产调用/无 UI | Resolved | 命令+工具栏+i18n+注册测试 | — |
| CG-03 | — | TLS 异步入口→send_async_frame 阻塞链 | Resolved | 随 C4 修复 | — |
| CG-04 | Low | 死 helper/重复实现清单 | Accepted | 报告 §5；未全删 | 接受项 R12 |
| CG-05 | Low | 私有 path_is_allowed 残留 command 属性 | Resolved | 删除属性；白名单保留 | — |
| CG-06 | Info | codegraph 假象/方法学 | Outdated | 三步复核法已纳入 SOP | 方法学 |
| SEC-01 | Medium | serde_json 1.0.151 命中 RUSTSEC-2026-0650/0649/0659 | Resolved | Cargo.lock 1.0.157 | — |
| SEC-02 | Medium | rustls/webpki/roots 偏旧 | Resolved | rustls 0.23.49/webpki 0.103.17/roots 1.0.12/tokio 1.54.2 | — |
| SEC-03/06 | Med-Low/Low | zip 4.6.1（updater/Windows）；npm dev/build 链 advisories | Accepted | 已评估；建议升级 | 接受项 R08 |
| SEC-07 | Info | clippy 被测试 3.14/cap-lints 掩盖 | Resolved | 测试改 3.125；clippy 0 error | — |
| 前端/Tauri | Info | CSP object-src/base-uri、opener scope、identifier .dev、localStorage 令牌 | Accepted | 报告 §5；无 v-html | 接受项 R09 |
| 脚本 | Info | shellcheck/首启 set -euo 等 | Accepted | 报告 §5 | 接受项 R08 |
| 真机/现场 | — | RK3506 BSP/U-Boot/RAUC 写槽/firstboot bind/真实电表 PLC ERTU/4G/RS485/OPC UA/7 天 | Field | 报告 §8.1 | 现场门禁 R10 |

> 统计（本轮状态表，按表格行计）：**Resolved 48**、**Outdated 3**（IEC104-13、IEC104-14、CG-06；均复核为非问题/并入 C6/方法学）、**Accepted 14**（含分组行；对应 ACCEPTED_RISKS R01–R09、R11、R12）、**Field 1**（R10）、**Open 0**。上轮 AUDIT_2026-12 的已修项均未回退（见 §3），未修项并入 R07/R11。

## 3. 上轮（AUDIT_2026-12）Delta

| 上轮编号/组 | 上轮状态 | 本轮 delta 复核 | 当前状态 | 备注 |
|---|---|---|---|---|
| IEC104 从站 N1–N8、A2、分组召唤、归一化分母 | 已修（上轮） | 仍有效；标准/非标兼容进一步由 IEC104-01..05 修复 | Resolved | 见 AUDIT_2026-12-17 §2.1 |
| IEC104 主站 M1–M5、控制并发、w 阈值 S 帧 | 已修（上轮） | 仍有效；M4 扩展为 IEC104-06（CA 匹配） | Resolved | — |
| IEC102 旧方言 E1–E5、标准 FT1.2/102 9 项、表计 71/72 | 已修（上轮） | 仍有效；本轮 IEC102-1..4/FT12-1..3 扩展 | Resolved | — |
| Modbus B1–B5 | 已修（上轮） | 仍有效；本轮 MB-1..5 扩展 | Resolved | — |
| OPC UA O1/O2/O3/O5/O6/O7 | 已修（上轮） | 仍有效；本轮 UA-1/2 扩展；UA-3/4 接受 | Resolved | — |
| 北向 G1–G3 | 已修（上轮） | 仍有效；本轮 MQ/IF 扩展 | Resolved | — |
| 网关/运行时 A1/A3/S1–S3 等 | 已修（上轮） | 仍有效；S1/S2 扩展为 C1；其余由 C1–C8 加固 | Resolved | — |
| 测试债 tls_e2e/抓包 | 已修/ignored | 仍按预期 ignored（需 root；上轮已验证） | Resolved/Accepted | 测试限制 |
| 上轮 §9 已知边界：SAv5、OPC UA subscription/browse、MQTT TLS、会话绝对上限/RBAC/遥控审计、反向代理 XFF、IEC102 仅最老周期类读、签名不校验 | 未修/已知 | 仍为已知边界；记录于 KNOWN/报告 §8 | Accepted | 接受项 R11 |

- **上轮已修项无回归**；本轮没有把上轮已修项重新计为新缺陷。
- 上轮 §9 的“真实电表/PLC 未联调、tls_e2e 需 root”仍为现场/测试边界（R10）。

## 4. 开放/待办与门禁

- **Open High/阻断**：0。
- **未修但已接受**（需签字）：X-1、C6、IEC104-10、wait_window、C8 残余、C9–C13、CG-04、UA-3/4、FT12-4、MB-7、IF-5/6、SEC-03/06、前端加固、CI/脚本项、上轮 §9 边界（对应 ACCEPTED_RISKS R01–R12）。
- **Field 门禁**：R10（真机/现场/7 天）。
- **放行条件**（按 SOP §4）：0 open High；Medium 全部修复或有签字接受；Field 门禁通过；独立复验通过。当前：High 已清零；多数 Medium 已修；接受项**待发布/安全负责人签字**；Field 未完成 → **RC/试点候选，GA 前需完成签字与现场验收**。

## 5. Delta 复验记录

- 代码范围：审计修复提交 565564b 之后生产代码无变更（后续仅 docs/README/.gitignore/.agents 与台账提交）；复验基于当前生产树。
- 测试：/tmp/scada-push-tests.log（2026-12-17 06:58–07:02）：54 targets, 564 passed, 0 failed, 7 ignored；前端 /tmp/scada-frontend-master-test.log（81）、/tmp/scada-frontend-test.log（93）；clippy /tmp/audit/scada-clippy-final.log（0 error）。
- 关键修复标记：SCHEMA_VERSION=15（scada_db.rs:192）；startdt_compat/迁移（scada_db.rs:161,314,635+）；serde_json 1.0.157（Cargo.lock）；[ignore] X-1 复现（audit_legacy_iec102.rs:430）；C6 共享 shutdown_flag/protocol 仍在（master.rs:498 等）。
- 上轮/子报告：docs/AUDIT_2026-12.md、docs/AUDIT_2026-12-17.md、docs/audit-2026-12-17/（iec104、legacy-protocols、scada-concurrency、static-codegraph、lead-notes）。
- 本地门禁：scripts/audit-gate.sh --frontend 2026-12-17 PASS（docs 校验、shellcheck error、clippy、tests 564/0/7 ignored、frontend 81+93、cargo-audit allowlist 0 vulnerability/23 warnings）；CI YAML/脚本语法校验通过；重型门禁见 SOP Phase 8。
- 待补：本轮接受项签字；真机/现场验收；CI 重型任务/SBOM/OSV/DAST（见 AUDIT_SOP Phase 8）。

## 6. 变更记录

- 2026-12-17：建立本台账；从 AUDIT_2026-12 与 AUDIT_2026-12-17 抽取全部 ID 并做 delta；确认代码未漂移、回归通过、Open High=0；未修/边界登记到 ACCEPTED_RISKS。

---
name: scada-audit
description: "SCADA 全盘/专项审计与修复工作流：按 AUDIT_SOP 先做上轮 delta 与威胁模型，再做标准/需求矩阵、codegraph、协议/并发/前端/OS 验证，红→绿修复并独立复验。用于审计 /home/wjl/scada、IEC104/102/Modbus/OPC UA 兼容、竞态/安全、Tauri/前端、发布门禁，或接续 AUDIT_2026-12-17。"
keywords: [audit, scada, iec104, iec102, modbus, opcua, concurrency, tauri, review, 审计]
---

# SCADA 审计技能（scada-audit）

> 配套总则：docs/AUDIT_SOP.md；方法来源：docs/AUDIT_SKILLS_AND_PROCESS_GAPS_2026-12-17.md（含 DSH 技能生态调研）。本技能只做“审计与修复流程”，不改变产品边界。

## 触发后第一步（省 token，先读最小集合）

1. 读 docs/AUDIT_SOP.md、docs/AUDIT_2026-12-17.md、docs/KNOWN_LIMITATIONS.md、docs/security.md；读 docs/audit/AUDIT_STATUS.md、ACCEPTED_RISKS.md、THREAT_MODEL.md、CONFORMANCE_MATRIX.md，先做 delta 与威胁模型/矩阵对照。
2. git status --short、git log --oneline -5、当前分支/固定点；确认未授权环境/真机不动。
3. 声明本次审计类型（全盘/专项/差异/发布门禁）、范围、固定点、时间盒与退出标准；加载 code-review（diff 两轴）与 cyber-skills 相关安全框架（如已接入）。
4. 不在未读上轮报告与 KNOWN 的情况下重复报已知边界。

## 范围（SCADA）

- 协议引擎：crates/iec104sim-core（IEC104 主/从、IEC102/FT1.2、Modbus RTU/TCP/UDP、OPC UA 客户端、帧/状态机/编解码）。
- 应用/网关：crates/iec104master-app（主站/网关运行时、北向 Influx/MQTT/REST/WS、鉴权/限速、集群/仲裁、数据库/迁移、更新、Tauri 命令、OT/PLC 相关）。
- 模拟器：crates/iec104sim-app。
- 前端：master-frontend（15 文件 81 测试）、frontend（12 文件 93 测试）、shared-frontend；Tauri 命令注册与 CSP/opener/令牌边界。
- OS/脚本/CI：scripts/、.github/、systemd/打包/部署文档、docs/、CHANGELOG。

## 基线命令（改前/改后都跑；输出版本/时间/退出码）

~~~bash
# 备份 codegraph 后再重建（旧索引易过期）
cp -a .codegraph/codegraph.db /tmp/scada-codegraph-backup.db 2>/dev/null || true
codegraph index

cargo test --workspace --no-fail-fast     # 上轮基线：564 passed / 0 failed / 7 ignored（54 targets）
cargo clippy --workspace --all-targets    # 上轮基线：0 error（仅 warning）

(cd master-frontend && npm test)          # 81 tests
(cd frontend && npm test)                 # 93 tests
(cd master-frontend && npx vue-tsc -b)    # typecheck（或 npm run build）

git diff --check
# cargo fmt --all -- --check 注：build.rs 存在既有格式差异，不要顺手改无关文件；新改 Rust 文件需保持格式
~~~

- 真实互通/探测：按 docs/AUDIT_2026-12-17.md §验证 与 /tmp/audit 复现脚本按需重建参考实现（lib60870、c104、asyncua、pymodbus）；PTY 并发/串口探针可复用；发布前必须真机/现场（SOP Phase 8）。
- 代码图基线约 5184 节点/19286 边；注意 codegraph 假阳性（同名方法、tokio::select! 宏内调用、跨 crate 未解析、Tauri generate_handler! 未建模）；必须文本/动态/人工复核。

## 审计红线/不变量（重点检查）

- **IEC104**：默认标准总召携带 IOA=0（gi_ioa=1，DB v14→v15 迁移）；STARTDT 前/STOPDT 后不执行 I 帧业务、只回 S 确认；未知 CA 的 GI/CI/对时/测试统一 COT=46N 且不执行；GI QOI/CI QCC 按对象区长度兼容标准/非标；C_TS_TA_1(107)；遥控确认 CA 参与匹配；明文 t2/t3 与 STOPDT 持 plain_write_lock；短长度/重同步；startdtCompat 仅按站点显式开启；k/w 流控与 t2；GI ACT_CON/ACT_TERM 可观测性。
- **IEC102/FT1.2**：旧 102 的 TESTFR CON 与 S 帧 N(R) 释放 k 窗口；t1；已发 I 帧断链清理；FT1.2 FCB 重试不翻转；数据帧应答消费；从站重复帧重发上次应答/广播不应答；旧私有方言兼容边界。
- **Modbus**：TCP 自实现 MBAP + 2s 响应超时 + 连接超时（半开不永久挂）；非标 tx/UnitID/分片容忍；写回显/异常码/短响应/协议号/MBAP 长度严格；按块容错（失败点保留旧值+IV、好区入库、部分失败不判死链）；RTU 共享总线/迟到应答/IOA 16 位/双寄存器边界；UDP MBAP。
- **OPC UA**：MaxNodesPerRead 自适应减半；Bad 不伪造 YX=false；旧值标 IV；安全策略/TLS 边界；无真实证书验证的边界要写明。
- **北向**：MQTT QoS1 落盘游标仅在 PUBACK/PUBCOMP 后推进、严格旧→新、落盘缓冲跨线程加锁、停用/满队列队首最旧批、同批 PUBACK+EOF；Influx 满队列/越序/停用清空/O(N²)；单分支排空死锁；REST/WS 鉴权与顺序。
- **并发/生命周期**：登录限速锁内预占 + Argon2 走 spawn_blocking/信号量 + 默认密码哈希缓存；集群 import_config_if_newer 同锁同事务比较、revision 单调；删除子站墓碑 + reconcile/start_link/arbiter 门控；异步 connect/TLS 握手不阻塞；首召与周期召不双发 GI；TLS accept 不阻塞其他握手；stop 及时（不逐点等 1s）。
- **已知未修/取舍**：X-1 4 字节累计量 i32 回绕（#[ignore] 复现）、C6 teardown 代际竞态、wait_window 策略、C9–C13、旧 102 方言、商业/真机边界——先查 KNOWN/AUDIT，不当新发现，除非有新证据/新触发路径。
- **前端/Tauri**：所有 #[tauri::command] 必须在 generate_handler! 注册（静态测试应覆盖全部命令）；send_raw_apdu/分组召唤 UI 可用；CSP 缺 object-src/base-uri、opener 未限 scope、identifier .dev、localStorage 令牌为已知/加固项；无 v-html/innerHTML；XSS/CSRF/权限/反代头。
- **数据库/迁移**：SCHEMA_VERSION=v15；迁移幂等/旧库升级/数据保留；SQL 注入/参数化；配置导入校验；备份/恢复。
- **依赖/安全**：Cargo.lock 不得回退（serde_json≥1.0.157 修复 RUSTSEC-2026-0650/0649/0659；rustls 0.23.49 / webpki 0.103.17 / roots 1.0.12 / tokio 1.54.2 已更新）；OSV 需做可达性分析；semgrep/shellcheck/npm audit；CSP/安全头/审计日志不含密码/令牌/点值。
- **OS/构建/CI**：CI action 版本固定、clippy 不用 cap-lints 掩盖；发布产物/证书/更新包签名；systemd 权限。

## 流程要求（本项目）

1. **Phase 0 威胁模型必做**：资产（站点/遥控/遥调/证书/配置/DB/集群/前端/更新包/审计日志）；信任边界（现场串口与网络、浏览器→Tauri、云端/北向、集群节点、更新包、导入配置）；攻击者可控输入；滥用用例（未授权遥控、恶意从站/错 CA/错 IOA、XSS→Tauri 命令、导入/更新包替换、集群伪造、限速绕过）；输出表。
2. **并行审计**：IEC104、legacy（102/Modbus/OPC UA/MQTT/Influx）、并发/生命周期、静态+codegraph+前端+OS；独立 verifier 用 git archive 干净副本 + 独立 target 复跑；不读修复者未提交改动。
3. **差异审查**：每个修复/功能 commit 走 code-review 两轴（Standards/Spec），非作者审；用 SOP 5.3 清单核对遗漏同类路径/新失败模式/回归测试会红。
4. **修复**：先红后绿（保存失败日志/探针）；每个 High/Medium 加回归；不修项写接受风险（owner/期限/缓解）；同步 docs/CHANGELOG/KNOWN/security/证据。
5. **输出**：AUDIT_STATUS delta、findings（SOP 6.1）、红→绿证据、全量/真实栈/前端结果、遗留与接受清单、一页 dashboard。
6. **退出**：0 open High/阻断；Medium 全修或有书面接受；独立验证 + 真实互通/并发/前端通过；按 SOP §4 放行；不以零 Low 为目标。

## 参考

- 流程/模板/退出标准：docs/AUDIT_SOP.md；流程差距与技能：docs/AUDIT_SKILLS_AND_PROCESS_GAPS_2026-12-17.md。
- 上轮：docs/AUDIT_2026-12-17.md（含 IOT2 跨仓与 SCADA 整合）、docs/AUDIT_2026-12.md、docs/audit-2026-12-17/（iec104、legacy-protocols、scada-concurrency、static-codegraph、lead-notes）。
- 边界/安全/架构：docs/KNOWN_LIMITATIONS.md、docs/security.md、docs/ARCHITECTURE.md、docs/FEATURES.md。
- 门禁与 CI：scripts/audit-gate.sh、scripts/check-audit-docs.py、.github/workflows/test.yml、.github/dependabot.yml、.cargo/audit.toml；威胁模型/矩阵见 docs/audit/。
- 其它技能：code-review（diff 两轴）、cyber-skills（威胁建模/OT/SAST/fuzz/SBOM/DevSecOps）、research（标准一手资料）、qa-skills（QA/E2E，若装）、dsh-engineering-skills（18 维/冗余 delta，若装）。

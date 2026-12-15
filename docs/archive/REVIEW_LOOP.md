> ⚠️ **历史归档（不再维护，不代表当前实现）** —— 活文档见 [../README.md](../README.md)

# 人工 ↔ pi 协作通讯约定(审计闭环)

> 目的: 让人工审计与 pi 修复形成可追踪的闭环,打磨项目直至问题收敛。
> 本文件是唯一的状态机与轮次台账;pi 与人工都只读写本文档 + 每轮反馈文件。

---

## 一、状态机(单行状态标记)

本文档顶部始终有一行 `# STATUS: <状态>`,取值如下:

- WAITING_PI     —— 人工已给出本轮反馈,pi 正在修复
- WAITING_REVIEW —— pi 已修复完成并标记,等待人工审计
- REVIEW_PASSED  —— 本轮审计通过,进入下一轮(或收工)
- REVIEW_FAILED  —— 本轮审计发现问题,已生成下一轮反馈

## 二、文件约定

1. 每轮反馈: `docs/PI_FIX_AGREEMENT.md`(人工 → pi 的问题清单 + 修复要求 + 验收标准)。人工每轮审计后**整份重写**该文件为「下一轮反馈」,并在文件头标轮次。
2. 轮次台账: 本文档 `docs/REVIEW_LOOP.md`(状态 + 历史记录)。
3. pi 修复完成后,在 `PI_FIX_AGREEMENT.md` 末尾的「pi 修复记录」节填写: 逐项结果、commit 号、测试结果;然后把本文档状态改为 WAITING_REVIEW。
4. 人工审计: 读 git 历史(pi 的提交)+ 上述记录,逐项复核,把结论写回本文档「轮次台账」,并更新状态:通过 → REVIEW_PASSED;有问题 → 重写 PI_FIX_AGREEMENT.md 并置 WAITING_PI。

## 三、pi 提交规范(硬性要求)

- 每个问题或每组相关问题一个独立提交,提交信息用中文,格式: `fix(scope): 简述(动机/影响)`。
- 禁止把多个不相关修复混在一个提交里;禁止改动与反馈无关的文件。
- 修复后必须本地跑: `cargo test --workspace` 与 `cd master-frontend && npx vue-tsc -b && npm test`,并在记录里贴结果(几套件/几用例/0 失败)。
- 除非反馈里明确授权,否则**不得**触碰时序库存储模式、以及文档之外的其它模块。

## 四、审计口径(人工固定)

- 只审「反馈项是否修对、是否引入回归」,不扩大战线;
- 每条反馈项逐条给 ✅/❌/⚠️ 与依据(文件:行号);
- 发现新问题记入下一轮反馈,不阻断已通过的项;
- 自 R2 起新增 Web 控制台 UI/UX 维度;R7 起引入渲染后视觉级审计;阶段0 起引入并发锁/阻塞隐患审计。

---

## 五、轮次台账(按时间追加,新在上)

| 轮次 | 反馈文件 | 状态 | 结果 | 日期 |
|---|---|---|---|---|
| P2-高价值修复 | PI_FIX_AGREEMENT.md | REVIEW_PASSED | 6 项全修复(N(S)跳号计数/CP56 DOW/tag转义/WS上限/ServeDir白名单/锁定表有界),diff 复审通过,workspace 全绿 | 2026-08-29 |
| P1-安全前端修复 | PI_FIX_AGREEMENT.md | REVIEW_PASSED | 16 项全修复,关键 diff 复审通过(安全头/SSRF保守/脱敏不破坏同步/迁移事务化),workspace 全绿 + 前端 81 用例全绿 | 2026-08-29 |
| P1-后端修复 | PI_FIX_AGREEMENT.md | REVIEW_PASSED | 14 项全修复,关键 diff 复审通过(TLS S帧/加解密fail-closed/归属校验/队列有界/Influx重试),workspace 全绿 | 2026-08-29 |
| P0-修复 | PI_FIX_AGREEMENT.md | REVIEW_PASSED | 10 项 P0 全部修复,逐项 diff 复审通过,workspace 全绿 + vue-tsc 0 错 + 前端 73 用例全绿 | 2026-08-29 |
| Storage-3+4 | PI_FIX_AGREEMENT.md | REVIEW_PASSED | 前端写入说明更新 + 完备文档(STORAGE_BACKEND_GUIDE 三层架构/格式spec/扩展指南/查询示例),389 后端+73 前端用例全绿 | 2026-08-28 |
| Storage-2 | PI_FIX_AGREEMENT.md | REVIEW_PASSED | StorageBackend trait(Influx1x/Victoria)+ 后端热切换 + opcua/共享harness 端口竞态修复,workspace 连续两次 38 套件 0 失败 | 2026-08-28 |
| Storage-1 | PI_FIX_AGREEMENT.md | REVIEW_PASSED | 行协议 tag/field 修正(protocol/link_id/name/unit tag, category 省略),EngineeredPoint/SoeRecord 补 protocol(v11 v12),38 套件 0 失败 | 2026-08-28 |
| Mqtt-4补遗 | PI_FIX_AGREEMENT.md | REVIEW_PASSED | 视觉审查 3 个 P2 文案/平衡整改(客户端ID跨列/密码占位/字段分组),73 前端用例全绿 | 2026-08-28 |
| OPCUA-2+Mqtt-3 | PI_FIX_AGREEMENT.md | REVIEW_PASSED | OPC UA send_control Write(单/设点) + MQTT 北向 MqttSink(rumqttc,变位点→broker),69 用例,38 套件 0 失败 | 2026-08-28 |
| OPCUA-1 | PI_FIX_AGREEMENT.md | REVIEW_PASSED | 复用rust-opcua南向采集(spawn_blocking+独立线程+mpsc桥接),布尔/数值/累计三映射,38 套件 0 失败 | 2026-08-28 |
| IEC102-2 | PI_FIX_AGREEMENT.md | REVIEW_PASSED | 从站模拟器(slave102),修复 read_to_end 卡死→read_apdu 定帧,主从端到端,38 套件 0 失败 | 2026-08-27 |
| IEC102-1 | PI_FIX_AGREEMENT.md | REVIEW_PASSED | 复用104APCI + 累计量ASDU(M_IT_*_2/C_CI_*_2),端到端召唤→KWH快照,38 套件 0 失败 | 2026-08-27 |
| Modbus-5 | PI_FIX_AGREEMENT.md | REVIEW_PASSED | link_supervisor 接入 modbus 三 protocol + 前端动态表单 + 端到端 | 2026-08-27 |
| Modbus-4 | PI_FIX_AGREEMENT.md | REVIEW_PASSED | 遥控写命令按 area 分派 + read-back 校验 + 双寄存器拆字 | 2026-08-27 |
| Modbus-3 | PI_FIX_AGREEMENT.md | REVIEW_PASSED | 点表四区映射 + 数据类型/字节序 + schema v9→v10 | 2026-08-27 |
| Modbus-2 | PI_FIX_AGREEMENT.md | REVIEW_PASSED | RTU串口 + UDP transport + 传输层枚举 | 2026-08-27 |
| Modbus-1 | PI_FIX_AGREEMENT.md | REVIEW_PASSED | modbus-core 基础(TCP transport + ModbusMaster 轮询读寄存器→YC) | 2026-08-27 |
| 阶段0+补遗 | PI_FIX_AGREEMENT.md | REVIEW_PASSED | 5/5 通过(重连锁/spawn_blocking/protocol字段/trait抽象 + connect/disconnect补遗) | 2026-08-27 |
| R7 | PI_FIX_AGREEMENT.md | REVIEW_PASSED | 1/1 通过(子站调试页侧栏直达自动选站) | 2026-08-20 |
| R6 | PI_FIX_AGREEMENT.md | REVIEW_PASSED | 2/2 通过(实时数据搜索 / 事件 CSV 导出) | 2026-08-20 |
| R5 | PI_FIX_AGREEMENT.md | REVIEW_PASSED | 2/2 通过(链路启停安全 + 日志反馈) | 2026-08-20 |
| R4 | PI_FIX_AGREEMENT.md | REVIEW_PASSED | 2/2 通过(读操作失败反馈/空态区分 + ClusterView Toast 统一) | 2026-08-20 |
| R3 | PI_FIX_AGREEMENT.md | REVIEW_PASSED | 2/2 通过(遥控文案保留自定义 / 启动登录加载组织树) | 2026-08-20 |
| R2 | PI_FIX_AGREEMENT.md | REVIEW_FAILED | 8 项方向均对但 2 项残留(见 R3) | 2026-08-20 |
| R1 | PI_FIX_AGREEMENT.md | REVIEW_PASSED | 审计通过 5/5(幂等/serde/拆分提交/存储边界) | 2026-08-20 |

---

## 六、如何驱动

- **pi 侧**: 由 dsh 用 `pi --model deepseek/deepseek-v4-flash -p`(新会话)拉起修复;勿用 `pi -c`(会继承旧会话的错误模型)。
- **DeepSeek 侧**: 由会话 goal 循环接管,每轮审计并推进状态机,发现问题拉 pi 修复。

---

## 七、当前状态

# STATUS: WAITING_REVIEW

P0(10)+ P1(30)已修复并通过 dsh 复审。
本轮 pi 已修复 P2 高价值项 6 项(P2-12/14/20/36/37/38),每项独立中文 commit,
记录见 docs/PI_FIX_AGREEMENT.md「pi 修复记录」;workspace 全绿 + 前端全绿,交接 dsh 人工复审。

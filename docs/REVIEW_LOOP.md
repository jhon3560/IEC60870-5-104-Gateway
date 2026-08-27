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
- 自 R2 起新增 **Web 控制台 UI/UX 维度**;R7 起引入**渲染后视觉级审计**;阶段0(多协议打底)起引入**并发锁/阻塞隐患审计**。

---

## 五、轮次台账(按时间追加,新在上)

| 轮次 | 反馈文件 | 状态 | 结果 | 日期 |
|---|---|---|---|---|
| 阶段0+补遗 | PI_FIX_AGREEMENT.md | REVIEW_PASSED | 5/5 通过(重连锁/spawn_blocking/protocol字段/trait抽象 + connect/disconnect补遗),37 套件 0 失败 | 2026-08-27 |
| R7 | PI_FIX_AGREEMENT.md | REVIEW_PASSED | 1/1 通过(子站调试页侧栏直达自动选站),视觉级审计确认生效,无新问题 | 2026-08-20 |
| R6 | PI_FIX_AGREEMENT.md | REVIEW_PASSED | 2/2 通过(实时数据搜索 / 事件 CSV 导出),无新问题 | 2026-08-20 |
| R5 | PI_FIX_AGREEMENT.md | REVIEW_PASSED | 2/2 通过(链路启停安全 + 日志反馈),无新问题 | 2026-08-20 |
| R4 | PI_FIX_AGREEMENT.md | REVIEW_PASSED | 2/2 通过(读操作失败反馈/空态区分 + ClusterView Toast 统一),无新问题 | 2026-08-20 |
| R3 | PI_FIX_AGREEMENT.md | REVIEW_PASSED | 2/2 通过(遥控文案保留自定义 / 启动登录加载组织树),无新问题 | 2026-08-20 |
| R2 | PI_FIX_AGREEMENT.md | REVIEW_FAILED | 8 项方向均对但 2 项残留(见 R3): 遥控结果反馈被 run() 覆盖、页头上下文 tree 未启动加载 | 2026-08-20 |
| R1 | PI_FIX_AGREEMENT.md | REVIEW_PASSED | 审计通过 5/5(幂等/serde/拆分提交/存储边界),无新问题 | 2026-08-20 |

---

## 六、如何驱动

- **pi 侧**: 由 dsh 用 `pi -c` 继续会话拉起修复(不再用文件轮询脚本)。
- **DeepSeek 侧**: 由会话 goal 循环接管,每轮审计并推进状态机,发现问题拉 pi -c 修复。

---

## 七、当前状态

# STATUS: WAITING_REVIEW

阶段 0(多协议打底)5 项加固全部审计通过: 重连路径不持写锁跨 await、重写操作 spawn_blocking、
links.protocol 字段(v8→v9 幂等迁移)、LinkRuntime.conn 抽象为 ProtocolMaster trait 对象、
connect/disconnect 路径补遗。全量 cargo test --workspace 37 套件 0 失败,前端 68 用例 0 失败,104 端到端无回归。

多协议支持规划见 docs/PROTOCOL_ROADMAP.md,后续阶段: IEC102 → Modbus → 前端按协议渲染。

遗留说明(均按用户要求不触碰):
- TSDB 存储模式(row/column)与 InfluxDB name 字段(P2-3「串名」);
- 文件传输 120-127 与 IEC 62351-5 安全加固。

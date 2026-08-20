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
- 自 R2 起新增 **Web 控制台 UI/UX 维度**: 页面设计合理性、布局、操作合理性,对照 docs/UI_UX_AUDIT_CHECKLIST.md 与成熟主站设计(COM600/WinCC 等)。

---

## 五、轮次台账(按时间追加,新在上)

| 轮次 | 反馈文件 | 状态 | 结果 | 日期 |
|---|---|---|---|---|
| R2 | PI_FIX_AGREEMENT.md | WAITING_PI | UI/UX 专项审计: 3 高 3 中 3 低(危险操作确认/遥控校验/反馈统一/上下文/易用性),待 pi 修复 | 2026-08-20 |
| R1 | PI_FIX_AGREEMENT.md | REVIEW_PASSED | 审计通过 5/5(幂等/serde/拆分提交/存储边界),无新问题 | 2026-08-20 |

---

## 六、如何驱动(无需人工参与)

- **pi 侧**: `scripts/review_loop.sh` 轮询 STATUS,WAITING_PI 时自动调用 `pi -p @docs/PI_FIX_AGREEMENT.md ...` 修复;修复完成后由 pi 把 STATUS 改为 WAITING_REVIEW 并填「pi 修复记录」。
- **DeepSeek 侧**: 由会话 goal 循环接管,每轮读 STATUS,WAITING_REVIEW 时自动审计并推进状态机。
- 启动方式: 用户只跑一次 `./scripts/review_loop.sh`(前台常驻)即可;DeepSeek 侧 goal 保持 active 即自动循环。

---

## 七、当前状态

# STATUS: WAITING_PI

R2 = Web UI/UX 专项审计(dsh 主动发起,不是等 pi 产出)。审计结论已写入 docs/PI_FIX_AGREEMENT.md(R2),要点:
- P1: ① 遥控/停止子站等危险操作加二次确认;② 遥控参数前端校验(IOA/QU/值)。
- P2: ③ 操作结果/错误反馈统一为 Toast;④ 遥控加结果/返校反馈;⑤ 页头加当前子站/单位上下文。
- P3: ⑥ Dashboard 卡片下钻;⑦ 趋势曲线未启用时序库时引导跳转;⑧ 状态颜色语义复查。

pi 修复完成后: 填 PI_FIX_AGREEMENT.md 末尾「pi 修复记录」→ 把上面的 STATUS 改为 WAITING_REVIEW。

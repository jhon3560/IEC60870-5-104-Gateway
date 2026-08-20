# HANDOFF: DSH

> 这是 dsh 与 pi 之间唯一的交接信号文件。双方循环轮询本文件第一行的关键词。
> 谁完成工作,就把关键词改成对方,表示「轮到你了」;对方看到自己的关键词即接手。

## 关键词约定

- `PI`  = pi 该接手(去修复 docs/PI_FIX_AGREEMENT.md)
- `DSH` = dsh 该接手(去审计并写回结论)

## 当前任务

- 反馈文件: docs/PI_FIX_AGREEMENT.md(R3, Web UI/UX 残留项)
- 台账: docs/REVIEW_LOOP.md

## 完成即交接

- pi 修完: 填 PI_FIX_AGREEMENT.md 末尾「pi 修复记录」→ 提交 → 把第一行改成 `# HANDOFF: DSH`
- dsh 审完: 写回 REVIEW_LOOP.md 台账 → 若有新问题重写 PI_FIX_AGREEMENT.md(下一轮)并把第一行改成 `# HANDOFF: PI`;若全部通过则写 `# HANDOFF: DONE`
- `DONE` = 闭环收工,双方停。

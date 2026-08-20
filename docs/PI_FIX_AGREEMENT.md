# pi agent 修复约定(人工审计反馈)· R3(Web UI/UX 残留项)

> 本文档是 dsh 对 R2 修复结果的复核结论与 R3 修复约定。
> R2 的 8 项修复方向均正确,但复核发现 2 项残留(均不涉及后端/存储模型),需补齐。
> pi 收到后逐条修复、跑前端回归、按约定提交;完成后填末尾「pi 修复记录」并把 docs/REVIEW_LOOP.md 状态改为 WAITING_REVIEW。
> 版本: 2026-08-20

---

## 一、残留项(2 项,均 P2)

### 1. 遥控结果反馈被 run() 覆盖(未真正生效)

问题: R2 项 4 声称「遥控后显示『已发送 · 经活跃链路 X』」,但实际被覆盖。
- master-frontend/src/views/scada/DebugConsole.vue 的 run() 在 await fn() 成功后无条件执行 ctrlMsg.value = '成功'(约 213 行);
- doControl() 把详细文案 ctrlMsg.value = '已发送 · 经活跃链路 …' 写在传给 run() 的回调里(约 294 行),回调返回后立刻被上面的「成功」覆盖。
- 结果: 用户只看到「成功」,看不到「经活跃链路 X」;R2 项 4 的核心诉求(发送结果 + 链路上下文)丢失。

修复要求:
- 让遥控的成功反馈能保留自定义文案。任选其一:
  a) run() 增加可选的成功文案参数,doControl 传入「已发送 · 经活跃链路 X(返校结果见通信日志)」;
  b) 或 doControl 在 await run(...) 返回后再设置 ctrlMsg.value = '已发送 · …'。
- 修复后自测: 发送遥控,界面 ctrl-msg 显示「已发送 · 经活跃链路 X(返校结果见通信日志)」,而非「成功」。

### 2. 页头上下文依赖 tree,未在启动时加载(大部分场景不显示)

问题: R2 项 5 的 stationPath() 读取 useScada 全局 tree,但该 tree 只在配置管理页 ConfigManager.reloadTree()(onMounted)时填充;实时数据(StationMonitor)、子站调试(DebugConsole)首次进入时 tree 为空,stationPath() 返回空串,.ctx-path 因 v-if="path" 不渲染。
- 证据: 全局 tree 仅两处赋值: useScada.ts 的 loadTree()(全前端无调用)、ConfigManager.vue 的 reloadTree()(仅配置页 onMounted/操作后调用)。
- 结果: 用户不先进配置管理页,实时数据/子站调试页头就看不到组织路径,上下文功能形同虚设。

修复要求:
- 应用启动时(如 ScadaLayout onMounted 或 useScada 首次启动块)调用一次 loadTree() 填充全局 tree;配置变更后仍由 ConfigManager 的 reloadTree() 刷新。
- 修复后自测: 全新会话直接进入「实时数据」或「子站调试」,页头即显示组织路径(如 华北区域 / 风陵渡电厂),无需先访问配置管理。

---

## 二、完成标准

1. 逐项修复上述 2 项;
2. cd master-frontend && npx vue-tsc -b && npm test 全绿;
3. 按约定拆分提交(中文提交信息,fix(ui): ...);
4. 完成后填「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。

---

## pi 修复记录(pi 填写)

- 项 1(遥控反馈被覆盖): **已修**。run() 增加可选 successMsg 参数,有则保留自定义文案(「已发送 · 经活跃链路 X(返校结果见通信日志)」),缺省回退「成功」;doControl 把详细文案作为 successMsg 传入(不再在回调里写 ctrlMsg)。另将失败分支统一取 e.message 去「Error: 」前缀。新增 debugConsole.spec.ts 3 用例(成功文案不被覆盖/页头上下文/失败文案)。
- 项 2(tree 未启动加载): **已修**。useScada 启动块调用 loadTree() 填充全局 tree;登录成功后也补拉(启动时未登录 401 失败的场景);配置变更后仍由 ConfigManager.reloadTree() 刷新。新增 useScada.spec.ts 3 用例(启动拉树/登录补齐/未加载回退)。
- 回归: `npx vue-tsc -b` 通过(0 错误);`npm test` 10 文件 50 用例全绿(新增 6 个 R3 回归用例);`npm run build` 成功。后端无改动。
- commit: b1bfaea(R3-1 遥控文案) / 415c1ab(R3-2 启动加载组织树)。
- 备注: 待审。


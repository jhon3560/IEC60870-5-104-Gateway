# pi agent 修复约定(人工审计反馈)· R5(链路启停安全 + 反馈)

> dsh 已复核 R4 两项(读操作失败反馈 / ClusterView Toast 统一)均通过,进入 R5。
> R5 聚焦: 子站调试页链路启/停是「停止即中断采集」的危险操作,却未加二次确认、无结果反馈、无错误处理——是 R2「危险操作二次确认」的同类遗漏。
> pi 逐条修复、跑前端回归、按约定提交;完成后填末尾「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。
> 版本: 2026-08-20

---

## 一、R5 反馈项

### 1. 链路启/停缺二次确认 + 结果反馈 + 错误处理(P1)

问题: master-frontend/src/views/scada/DebugConsole.vue:62-63 —— 链路「停/启」按钮直接裸调 api.stopLink/api.startLink:
- 停链路是危险操作(中断该链路采集),与「停止子站」同类,却无二次确认;
- 无 Toast 成功/失败反馈,操作结果不可见;
- 裸 Promise 无 try/catch,失败会 unhandled rejection;
- 成功后不刷新,链路状态需等 5s 轮询才更新。

补充隐患: 同文件 165-174 行,getLinks 失败仅 console.warn 静默,导致 linkConfigs 为空、linkRowId 返回 0;此时点「停/启」会请求 /api/links/0/stop 误操作错误端点。

修复要求:
- 停链路前 window.confirm(展示 链路 ID/名称/IP:端口 + 说明「停止后该链路采集中断」);启链路无需确认;
- 用统一 showToast 反馈成功/失败,失败显示后端具体错误;
- 加 try/catch 消除未捕获 rejection;成功后刷新当前子站状态;
- getLinks 失败给出可见反馈(toast + 链路表提示),避免 linkRowId 退化为 0 误操作。

### 2. 同页链路「日志」按钮缺反馈(P3,顺带)

问题: DebugConsole.vue 的「日志」toggleLogs 触发 loadLogs 失败仅 console.warn(193 行附近),无反馈。

修复要求: loadLogs 失败 showToast(err),不静默。

---

## 二、完成标准

1. 逐项修复上述 2 项;
2. cd master-frontend && npx vue-tsc -b && npm test 全绿(可为「停链路确认/反馈」补 1-2 个用例);
3. 按约定拆分提交(中文提交信息,fix(ui): ...);
4. 完成后填「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。

---

## pi 修复记录(pi 填写)

(待 pi 填写)

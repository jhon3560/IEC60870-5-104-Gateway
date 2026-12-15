# 历史归档（不再维护）

本目录保存**一次性**的规划/评审/审计/选型记录，保留只为追溯当时的决策与证据。
**内容不代表当前实现**——当前状态请看 `docs/README.md` 里列出的活文档。

| 文件 | 原用途 | 为何归档 |
|---|---|---|
| `DEV_PLAN.md` | 开发规划与阶段完成记录 | 阶段早已完成，被 PROTOCOL_ROADMAP / FEATURES 取代 |
| `HA_PLAN.md` | 高可用设计参数与演练记录 | 现网形态见 ARCHITECTURE §高可用 / OPS |
| `CHATGPT_PLAN_ASSESSMENT.md` | 对某份 AI 计划的评审意见 | 一次性评审 |
| `PI_FIX_AGREEMENT.md` / `REVIEW_LOOP.md` / `HANDSHAKE.md` | 修复流程约定 / 协作约定 | 一次性流程约定 |
| `PROGRAM_ISSUES_REVIEW.md` | 牟平接入暴露的问题清单 | 当时问题均已修复或转为常态能力 |
| `POINT_MAPPING_NOTES.md` / `POINT_IMPORT_SPLIT_NOTE.md` / `POINT_IMPORT_SIMPLE_FORMAT_REQ.md` | 点表导入/映射现场笔记与需求 | 导入方式已定型；操作说明并入 FEATURES/页面手册 |
| `DB_SELECTION.md` / `STORAGE_ASSESSMENT.md` / `STORAGE_REFACTOR_SPEC.md` | 时序库选型与重构方案 | 已落地（双后端 + 落盘缓冲），现行说明见 STORAGE_BACKEND_GUIDE |
| `FAULT_INJECTION.md` / `PERFORMANCE.md` | 故障注入矩阵 / 性能实测记录 | 一次性记录；能力上限见 ARCHITECTURE §关键上限 |
| `UI_UX_AUDIT_CHECKLIST.md` / `VISION_UI_AUDIT_REPORT.md` | 前端审查清单与报告 | 一次性审查 |
| `RELEASE_NOTES_2.0.0.md` | 2.0.0 发布说明 | 已被 CHANGELOG 覆盖 |
| `REQUIREMENTS.md` | 需求规格说明书 v5.1 | 需求已演进（多协议/守护进程形态），以 FEATURES 为准 |
| `OPENSOURCE_REUSE_ASSESSMENT.md` | 开源复用评估（含"102 与 104 共用 APCI"的错误结论，已在 IEC102_FT12.md 顶部更正留痕） | 结论已落实/更正，留作证据 |
| `superpowers/plans/`、`superpowers/specs/` | 2026-04~06 各特性的实施计划与设计稿 | 均已实施完毕 |

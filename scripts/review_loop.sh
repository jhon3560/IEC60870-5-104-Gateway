#!/usr/bin/env bash
# 人工(DeepSeek) ↔ pi 审计闭环驱动脚本。
# 轮询 docs/REVIEW_LOOP.md 顶部 STATUS 行,状态变化即派发到对应侧。
#
# 用法:
#   ./scripts/review_loop.sh           # 前台持续轮询(每 5s)
#   ./scripts/review_loop.sh --once    # 只打印当前状态与下一步行动后退出
#
# 分工:
#   - WAITING_PI     → 派发 pi(设 PI_CMD 环境变量指定 pi 的 CLI,默认 pi)
#   - WAITING_REVIEW → DeepSeek 侧由其 goal 循环接管(脚本仅提示)
#   - REVIEW_PASSED / REVIEW_FAILED → 提示状态
#
# pi 的 CLI 约定(默认命令 pi,可经 PI_CMD 覆盖):
#   pi -p @docs/PI_FIX_AGREEMENT.md "修复反馈项..."
# 若 pi 不可用,脚本仍会打印该谁行动,不会阻塞。
set -euo pipefail
cd "$(dirname "$0")/.."

STATUS_FILE="docs/REVIEW_LOOP.md"
FEEDBACK_FILE="docs/PI_FIX_AGREEMENT.md"
PI_CMD="${PI_CMD:-pi}"

read_status() {
  grep -m1 '^# STATUS:' "$STATUS_FILE" 2>/dev/null | sed 's/.*STATUS: *//' | tr -d '[:space:]'
}

dispatch() {
  local st="$1"
  case "$st" in
    WAITING_PI)
      echo "[loop] 状态=WAITING_PI → 交给 pi 修复(反馈: $FEEDBACK_FILE)"
      if command -v "$PI_CMD" >/dev/null 2>&1; then
        echo "[loop] 调用: $PI_CMD -p @$FEEDBACK_FILE '修复反馈项'"
        "$PI_CMD" -p "@$FEEDBACK_FILE" \
          "请按 $FEEDBACK_FILE 里列出的问题逐条修复: 补测试、跑 cargo test --workspace 与前端 vue-tsc/vitest、按约定拆分提交合入 main。完成后把 docs/REVIEW_LOOP.md 顶部的 # STATUS: 改为 WAITING_REVIEW,并在 $FEEDBACK_FILE 末尾的「pi 修复记录」填写逐项结果与 commit 号。" \
          || echo "[loop] pi 执行返回非零,请人工查看"
      else
        echo "[loop] 未找到 pi 命令($PI_CMD),跳过自动调用 —— 请手动启动 pi 读反馈文件"
      fi
      ;;
    WAITING_REVIEW)
      echo "[loop] 状态=WAITING_REVIEW → 交给 DeepSeek 审计(由其 goal 循环自动接管,无需脚本)"
      ;;
    REVIEW_PASSED)
      echo "[loop] 状态=REVIEW_PASSED → 本轮收工"
      ;;
    REVIEW_FAILED)
      echo "[loop] 状态=REVIEW_FAILED → 已生成下一轮反馈,交回 pi"
      ;;
    *)
      echo "[loop] 未知状态: '$st'"
      ;;
  esac
}

if [ "${1:-}" = "--once" ]; then
  dispatch "$(read_status)"
  exit 0
fi

prev=""
while true; do
  st="$(read_status)"
  if [ "$st" != "$prev" ]; then
    echo "[loop $(date +%T)] 状态变化: ${prev:-<初始>} → $st"
    dispatch "$st"
    prev="$st"
  fi
  sleep 5
done

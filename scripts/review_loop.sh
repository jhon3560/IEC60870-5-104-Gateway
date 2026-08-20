#!/usr/bin/env bash
# dsh ↔ pi 交接驱动: 轮询 docs/HANDSHAKE.md 第一行关键词,轮到谁就派谁。
#
# 用法:
#   ./scripts/review_loop.sh           # 前台常驻轮询(每 3s)
#   ./scripts/review_loop.sh --once    # 打印当前该谁接手后退出
#
# 关键词: PI = pi 该修复; DSH = dsh 该审计; DONE = 收工。
# pi 侧由本脚本自动调用(默认命令 pi,可 PI_CMD 覆盖);
# dsh 侧由其 goal 循环自动接手(脚本仅提示)。
set -euo pipefail
cd "$(dirname "$0")/.."

HS="docs/HANDSHAKE.md"
FB="docs/PI_FIX_AGREEMENT.md"
PI_CMD="${PI_CMD:-pi}"

read_handoff() {
  grep -m1 '^# HANDOFF:' "$HS" 2>/dev/null | sed 's/.*HANDOFF: *//' | tr -d '[:space:]'
}

run_pi() {
  if command -v "$PI_CMD" >/dev/null 2>&1; then
    echo "[loop] 轮到 pi → 调用 $PI_CMD -p @$FB"
    "$PI_CMD" -p "@$FB" \
      "请按 $FB 里列出的问题逐条修复: 补测试、跑前端 vue-tsc/vitest、按约定拆分提交合入 main;完成后填 $FB 末尾「pi 修复记录」,并把 docs/HANDSHAKE.md 第一行改为 '# HANDOFF: DSH'。" \
      || echo "[loop] pi 返回非零,请人工查看"
  else
    echo "[loop] 未找到 pi 命令($PI_CMD),请手动启动 pi 读 $FB"
  fi
}

dispatch() {
  case "$1" in
    PI)  run_pi ;;
    DSH) echo "[loop] 轮到 dsh 审计(由其 goal 循环自动接手,无需脚本)" ;;
    DONE) echo "[loop] DONE — 闭环收工" ;;
    *)   echo "[loop] 未知关键词: '$1'" ;;
  esac
}

if [ "${1:-}" = "--once" ]; then
  dispatch "$(read_handoff)"
  exit 0
fi

prev=""
while true; do
  st="$(read_handoff)"
  if [ "$st" != "$prev" ]; then
    echo "[loop $(date +%T)] 交接: ${prev:-<初始>} → $st"
    dispatch "$st"
    prev="$st"
  fi
  sleep 3
done

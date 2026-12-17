#!/usr/bin/env bash
# =============================================================================
# audit-gate.sh — SCADA 本地/CI 审计门禁（与 .github/workflows/test.yml 对齐）
# 用法：scripts/audit-gate.sh [--fast] [--frontend]
#   --fast      跳过 cargo test（只做文档/静态/检查）
#   --frontend  额外跑 master-frontend/frontend vitest + vue-tsc
# 依赖：bash、python3、cargo/rustc/clippy、shellcheck（缺失时告警跳过）、
#       cargo-audit（缺失时告警跳过；CI 安装）、node/npm（仅 --frontend）。
# 退出码：0 全部通过；1 有失败。
# =============================================================================
set -uo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT" || exit 1

FAST=0; FRONTEND=0
while [ $# -gt 0 ]; do
  case "$1" in
    --fast) FAST=1; shift ;;
    --frontend) FRONTEND=1; shift ;;
    -h|--help) sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "未知参数: $1" >&2; exit 2 ;;
  esac
done

FAIL=0
step() { printf '\n=== %s ===\n' "$*"; }
run() { step "$*"; if "$@"; then return 0; else echo "[FAIL] $*" >&2; FAIL=1; return 1; fi; }
warn() { echo "[WARN] $*"; }

step "1) 审计文档/台账一致性"
run python3 scripts/check-audit-docs.py || true

step "1b) 光伏四可模板契约校验"
run python3 scripts/check-pv-profile.py || true

step "2) 脚本语法与 shellcheck"
if compgen -G "scripts/*.sh" >/dev/null; then
  run bash -n scripts/*.sh || true
  if command -v shellcheck >/dev/null 2>&1; then
    run shellcheck -S error scripts/*.sh || true
  else
    warn "shellcheck 未安装，跳过（CI 使用 ubuntu shellcheck）"
  fi
fi

step "3) rustfmt（SCADA 存量差异仅报告，不阻断）"
if cargo fmt --all -- --check; then echo "rustfmt clean"; else warn "rustfmt 存在存量/新增差异（SCADA 基线历史差异，仅报告；新改文件请保持格式）"; fi

run cargo clippy --workspace --all-targets

if [ "$FAST" = "0" ]; then
  run cargo test --workspace --no-fail-fast
else
  warn "--fast：跳过 cargo test"
fi

step "4) 依赖漏洞（cargo-audit；接受项见 docs/audit/ACCEPTED_RISKS.md）"
if command -v cargo-audit >/dev/null 2>&1; then
  AUDIT_ARGS=()
  if [ -n "${CARGO_AUDIT_DB:-}" ] && [ -d "${CARGO_AUDIT_DB}" ]; then AUDIT_ARGS=(--db "${CARGO_AUDIT_DB}" --no-fetch --stale); fi
  run cargo audit "${AUDIT_ARGS[@]}"
else
  warn "cargo-audit 未安装（CI 会安装并执行；本地可 cargo install cargo-audit --locked）"
fi

if [ "$FRONTEND" = "1" ]; then
  step "5) 前端测试与类型检查"
  if [ -d master-frontend/node_modules ] && [ -d frontend/node_modules ]; then
    run bash -c "cd master-frontend && npm test"
    run bash -c "cd frontend && npm test"
    run bash -c "cd master-frontend && npx vue-tsc -b"
  else
    warn "前端 node_modules 缺失，跳过 --frontend（npm ci 后再跑）"
  fi
fi

echo
if [ "$FAIL" = "0" ]; then echo "[audit-gate] PASS"; else echo "[audit-gate] FAILED (见上方 [FAIL])" >&2; fi
exit "$FAIL"

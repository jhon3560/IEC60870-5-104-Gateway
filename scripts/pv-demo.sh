#!/usr/bin/env bash
# pv-demo.sh — 启动光伏四可采集控制终端演示（模拟器 + 104 从站 + Web + JSON 文件云端）
# 用法: scripts/pv-demo.sh；结果目录默认 /tmp/pv-demo-run（可用 PV_DEMO_DIR 指定）；Ctrl-C 退出。
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN="${PV_BIN:-$ROOT/target/release/pv-gateway}"
if [ ! -x "$BIN" ]; then BIN="$ROOT/target/debug/pv-gateway"; fi
if [ ! -x "$BIN" ]; then echo "未找到 pv-gateway，先构建..."; (cd "$ROOT" && cargo build --release -p pv-gateway); BIN="$ROOT/target/release/pv-gateway"; fi
RUN_DIR="${PV_DEMO_DIR:-/tmp/pv-demo-run}"
case "$RUN_DIR" in
  /|/tmp|/home|/root|/usr|/etc|/var|/opt|"$HOME") echo "拒绝使用危险目录: $RUN_DIR" >&2; exit 2 ;;
esac
rm -rf -- "$RUN_DIR"; mkdir -p "$RUN_DIR"; cd "$RUN_DIR"
echo "演示目录: $RUN_DIR（数据 pv-gateway.db、云端 data/cloud-telemetry.jsonl）"
echo "启动后打开: http://127.0.0.1:8080/  访问令牌: pv-demo-token"
exec "$BIN" run --config "$ROOT/crates/pv-gateway/configs/pv-demo.json"

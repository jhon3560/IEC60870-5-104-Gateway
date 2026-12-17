#!/usr/bin/env bash
# build-pv-release.sh — 构建 pv-gateway 发布包（本机架构；默认 Linux x86_64）
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
VERSION="${PV_VERSION:-1.0.0}"
cargo build --release -p pv-gateway
OUT="dist/pv-gateway-${VERSION}"
rm -rf -- "$OUT"
mkdir -p "$OUT"/{bin,configs,docs,deploy}
cp target/release/pv-gateway "$OUT/bin/"
cp crates/pv-gateway/configs/pv-demo.json crates/pv-gateway/configs/pv-production.example.json "$OUT/configs/"
cp crates/pv-gateway/README.md "$OUT/README.md"
cp crates/pv-gateway/deploy/pv-gateway.service "$OUT/deploy/"
cp docs/PV_FOUR_OBSERVABLE_REQUIREMENTS.md docs/PV_FOUR_OBSERVABLE_ARCHITECTURE.md "$OUT/docs/"
cp scripts/pv-demo.sh "$OUT/bin/pv-demo.sh"
chmod +x "$OUT/bin/pv-gateway" "$OUT/bin/pv-demo.sh"
chmod 644 "$OUT/README.md" "$OUT"/configs/*.json "$OUT"/docs/*.md "$OUT"/deploy/*
( cd "$OUT" && sha256sum bin/pv-gateway configs/*.json > SHA256SUMS )
ARCH="$(uname -m)"
TAR="dist/pv-gateway-${VERSION}-linux-${ARCH}.tar.gz"
tar -czf "$TAR" -C dist "pv-gateway-${VERSION}"
echo "发布目录: $OUT"
echo "压缩包:   $TAR"
echo "校验:     $OUT/SHA256SUMS"

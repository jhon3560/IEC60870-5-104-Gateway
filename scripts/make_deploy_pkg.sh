#!/bin/bash
# 构建 Linux 部署包: scada-gateway-<ver>-linux-x64.tar.gz
set -euo pipefail
cd "$(dirname "$0")/.."

VERSION=$(grep -m1 '^version' crates/iec104master-app/Cargo.toml | sed 's/.*"\(.*\)".*/\1/')
PKG="scada-gateway-${VERSION}-linux-x64"
OUT="dist/${PKG}"

echo "==> 构建 release 二进制"
cargo build --release -p iec104master-app --bin scada_gatewayd
cargo build --release -p iec104master-app

echo "==> 组装部署包 ${OUT}"
rm -rf "${OUT}"
mkdir -p "${OUT}"/{bin,webui,conf,db}
cp target/release/scada_gatewayd "${OUT}/bin/"
cp target/release/iec104master-app "${OUT}/bin/"
cp -r master-frontend/dist "${OUT}/webui/"
cp -r deploy-templates/db/docker-compose.yml "${OUT}/db/"
cp -r deploy-templates/db/db-manage.sh "${OUT}/db/"
cp docs/DEPLOY.md "${OUT}/DEPLOY.md"
mkdir -p "${OUT}/docs"
cp docs/*.md "${OUT}/docs/"
cp docs/*.pdf "${OUT}/docs/" 2>/dev/null || true

# 环境变量模板
cat > "${OUT}/conf/scada-gateway.env" <<'ENVEOF'
# SCADA 网关守护进程环境变量
# 访问令牌(安装时自动生成;所有客户端/集群节点共用)
SCADA_GATEWAY_TOKEN=__TOKEN__
# HTTP 监听地址(默认全网卡 9090)
SCADA_GATEWAY_BIND=0.0.0.0:9090
# 默认密码严格模式(默认 0=允许默认密码操作;1=未改密前拒绝配置写/遥控)
SCADA_GATEWAY_REQUIRE_PWD_CHANGE=0
ENVEOF

# install.sh
cat > "${OUT}/install.sh" <<'INSTALLEOF'
#!/bin/bash
# SCADA 网关安装脚本(systemd, 系统级需 root; --user 安装到用户级)
set -euo pipefail

MODE=system
[ "${1:-}" = "--user" ] && MODE=user

if [ "$MODE" = system ]; then
  if [ "$(id -u)" != "0" ]; then
    echo "系统级安装需要 root(或用: ./install.sh --user)"
    exit 1
  fi
  PREFIX=/opt/scada-gateway
  SVC_USER=root
else
  PREFIX="$HOME/.scada-gateway"
  SVC_USER="$(id -un)"
fi

SRC="$(cd "$(dirname "$0")" && pwd)"
echo "==> 安装到 ${PREFIX} (${MODE})"

# 目录(保留已有 data/conf)
install -d -m 755 "${PREFIX}"/{bin,webui,data,logs}
mkdir -p "${PREFIX}/conf"
cp -f "${SRC}/bin/scada_gatewayd" "${PREFIX}/bin/"
cp -f "${SRC}/bin/iec104master-app" "${PREFIX}/bin/" 2>/dev/null || true
rm -rf "${PREFIX}/webui/dist"
cp -r "${SRC}/webui/dist" "${PREFIX}/webui/"

# 环境变量(首次生成随机令牌,升级保留)
ENV_FILE="${PREFIX}/conf/scada-gateway.env"
if [ ! -f "${ENV_FILE}" ]; then
  TOKEN=$(head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n')
  sed "s/__TOKEN__/${TOKEN}/" "${SRC}/conf/scada-gateway.env" > "${ENV_FILE}"
  chmod 600 "${ENV_FILE}"
  echo "==> 已生成访问令牌(见 ${ENV_FILE})"
else
  echo "==> 保留已有配置 ${ENV_FILE}"
fi

# systemd 单元
if [ "$MODE" = system ]; then
  UNIT=/etc/systemd/system/scada-gateway.service
  cat > "${UNIT}" <<UNITEOF
[Unit]
Description=SCADA 数据采集网关守护进程(scada-gatewayd)
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
EnvironmentFile=${PREFIX}/conf/scada-gateway.env
Environment=SCADA_GATEWAY_DB=${PREFIX}/data/scada.db
Environment=SCADA_GATEWAY_UI=${PREFIX}/webui/dist
Environment=SCADA_GATEWAY_LOG_DIR=${PREFIX}/logs
ExecStart=${PREFIX}/bin/scada_gatewayd
Restart=always
RestartSec=5
LimitNOFILE=65536

[Install]
WantedBy=multi-user.target
UNITEOF
  systemctl daemon-reload
  systemctl enable scada-gateway
  systemctl restart scada-gateway
  echo "==> 服务已启动: systemctl status scada-gateway"
  TOKEN=$(grep SCADA_GATEWAY_TOKEN "${ENV_FILE}" | cut -d= -f2)
  IP=$(hostname -I 2>/dev/null | awk '{print $1}')
  echo "==> 访问: http://${IP}:9090/?token=${TOKEN}"
else
  UNIT_DIR="${HOME}/.config/systemd/user"
  mkdir -p "${UNIT_DIR}"
  UNIT="${UNIT_DIR}/scada-gateway.service"
  cat > "${UNIT}" <<UNITEOF
[Unit]
Description=SCADA 数据采集网关守护进程(scada-gatewayd)
After=network-online.target

[Service]
Type=simple
EnvironmentFile=${PREFIX}/conf/scada-gateway.env
Environment=SCADA_GATEWAY_DB=${PREFIX}/data/scada.db
Environment=SCADA_GATEWAY_UI=${PREFIX}/webui/dist
Environment=SCADA_GATEWAY_LOG_DIR=${PREFIX}/logs
ExecStart=${PREFIX}/bin/scada_gatewayd
Restart=always
RestartSec=5

[Install]
WantedBy=default.target
UNITEOF
  systemctl --user daemon-reload
  systemctl --user enable scada-gateway
  systemctl --user restart scada-gateway
  echo "==> 用户级服务已启动: systemctl --user status scada-gateway"
  echo "==> 提示: 若需开机自启(无登录),执行: loginctl enable-linger $(id -un)"
  TOKEN=$(grep SCADA_GATEWAY_TOKEN "${ENV_FILE}" | cut -d= -f2)
  IP=$(hostname -I 2>/dev/null | awk '{print $1}')
  echo "==> 访问: http://${IP}:9090/?token=${TOKEN}"
fi
INSTALLEOF
chmod +x "${OUT}/install.sh"

# uninstall.sh
cat > "${OUT}/uninstall.sh" <<'UNINSTALLEOF'
#!/bin/bash
# 卸载脚本: --purge 同时删除数据(配置库/日志)
set -euo pipefail
MODE=system
[ "${1:-}" = "--user" ] && MODE=user
if [ "$MODE" = system ]; then
  [ "$(id -u)" = 0 ] || { echo "需要 root(或 --user)"; exit 1; }
  PREFIX=/opt/scada-gateway
  systemctl disable --now scada-gateway 2>/dev/null || true
  rm -f /etc/systemd/system/scada-gateway.service
  systemctl daemon-reload
else
  PREFIX="$HOME/.scada-gateway"
  systemctl --user disable --now scada-gateway 2>/dev/null || true
  rm -f "${HOME}/.config/systemd/user/scada-gateway.service"
  systemctl --user daemon-reload
fi
if [ "${2:-}" = "--purge" ] || [ "${1:-}" = "--purge" ]; then
  rm -rf "${PREFIX}"
  echo "已删除 ${PREFIX}(含数据)"
else
  rm -rf "${PREFIX}/bin" "${PREFIX}/webui"
  echo "已删除程序,保留 ${PREFIX}/data 与 conf(--purge 可连同删除)"
fi
UNINSTALLEOF
chmod +x "${OUT}/uninstall.sh"

echo "==> 打包"
tar czf "dist/${PKG}.tar.gz" -C dist "${PKG}"
ls -lh "dist/${PKG}.tar.gz"
echo "==> 完成: dist/${PKG}.tar.gz"

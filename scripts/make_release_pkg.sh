#!/bin/bash
# 完整发布包: 部署包 + 离线时序库镜像 + 源码 + 文档 一次打包。
# 产物: dist/scada-gateway-<ver>-full.tar.gz
set -euo pipefail
cd "$(dirname "$0")/.."

VERSION=$(grep -m1 '^version' crates/iec104master-app/Cargo.toml | sed 's/.*"\(.*\)".*/\1/')
DEPLOY_PKG="scada-gateway-${VERSION}-linux-x64"
FULL_PKG="scada-gateway-${VERSION}-full"
STAGE="dist/${FULL_PKG}"
GIT_REV=$(git rev-parse --short HEAD)
DATE=$(date +%F)

echo "==> 1/4 构建部署包(二进制 + 前端)"
./scripts/make_deploy_pkg.sh >/dev/null
[ -f "dist/${DEPLOY_PKG}.tar.gz" ] || { echo "部署包缺失"; exit 1; }

echo "==> 2/4 组装 ${STAGE}"
rm -rf "${STAGE}"
mkdir -p "${STAGE}"/{deploy,db-images,source,docs}

# 部署包(原样携带;安装时先解压本 tar,见 RELEASE_NOTES)
cp "dist/${DEPLOY_PKG}.tar.gz" "${STAGE}/deploy/"

# 离线时序库镜像(有则带)
if ls dist/db-images-*.tar.gz >/dev/null 2>&1; then
  cp dist/db-images-*.tar.gz "${STAGE}/db-images/"
else
  echo "    (无 db-images-*.tar.gz,跳过;可在有网机用 db-manage.sh export-images 生成)"
fi

# 源码(干净树: 无 target/node_modules/.git/dist)
git archive --format=tar HEAD | tar -x -C "${STAGE}/source"
# 源码内再附一份 docs 符号链接指向外层的文档目录(供阅读)
rm -rf "${STAGE}/source/docs"
ln -s ../docs "${STAGE}/source/docs"

# 文档
cp docs/*.md "${STAGE}/docs/"
cp docs/*.pdf "${STAGE}/docs/" 2>/dev/null || true
cp README.md REQUIREMENTS.md CHANGELOG.md "${STAGE}/docs/" 2>/dev/null || true
cp docs/README.md "${STAGE}/docs/00-文档索引.md"

echo "==> 3/4 生成发布说明与校验和"
cat > "${STAGE}/RELEASE_NOTES.txt" <<NOTES
SCADA 数据采集网关 完整发布包
==============================
版本:    ${VERSION}
构建日期: ${DATE}
源码版本: ${GIT_REV}

内容:
  deploy/        部署包 tar(scada-gateway-${VERSION}-linux-x64.tar.gz,解压后
                 内含 install.sh 与 DEPLOY.md)
  db-images/     离线时序库 Docker 镜像(可选,目标机无互联网时用)
  source/        完整源码(git 归档,可复现构建;含 Cargo.lock / package-lock.json)
  docs/          全部文档(00-文档索引.md 为入口)
  sha256sums.txt 各组件校验和(在包根目录执行 sha256sum -c)

快速开始:
  1) 安装部署: tar xzf deploy/${DEPLOY_PKG}.tar.gz && cd ${DEPLOY_PKG} &&
     sudo ./install.sh(详见包内 DEPLOY.md)
  2) 离线数据库: 目标机 docker load -i db-images/*.tar.gz 后按 DEPLOY.md §2.0.1
  3) 源码重建:
       # 后端(需 Rust ≥1.77)
       cd source && cargo build --release --workspace
       # 前端(需 Node ≥18)
       cd source/master-frontend && npm ci && npm run build
       # 重新打部署包
       cd source && ./scripts/make_deploy_pkg.sh
       # 完整发布包
       cd source && ./scripts/make_release_pkg.sh
  4) 安全要求: 首次登录立即改密(admin/hxzn@8888);集群必须配置 SCADA_GATEWAY_TOKEN

校验:
  sha256sum -c sha256sums.txt
NOTES

cd "${STAGE}"
sha256sum deploy/${DEPLOY_PKG}.tar.gz > sha256sums.txt
if ls db-images/db-images-*.tar.gz >/dev/null 2>&1; then
  sha256sum db-images/db-images-*.tar.gz >> sha256sums.txt
fi

echo "==> 4/4 打包 dist/${FULL_PKG}.tar.gz"
cd ..
tar czf "${FULL_PKG}.tar.gz" "${FULL_PKG}"
cd ..
sha256sum "dist/${FULL_PKG}.tar.gz" > "dist/${FULL_PKG}.tar.gz.sha256"
echo "==> 完成: dist/${FULL_PKG}.tar.gz ($(du -h dist/${FULL_PKG}.tar.gz | cut -f1))"
du -sh "${STAGE}" 2>/dev/null

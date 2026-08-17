#!/bin/bash
# SCADA 网关时序数据库管理脚本
# 用法: ./db-manage.sh <up|down|status|logs|ps|export-images|import-images> [influx|vm|vm-cluster]
set -e
cd "$(dirname "$0")"

ACTION=${1:-status}
MODE=${2:-vm}

# 各形态镜像清单(离线导出/导入用)
IMAGES_INFLUX="influxdb:1.12"
IMAGES_VM="victoriametrics/victoria-metrics"
IMAGES_CLUSTER="victoriametrics/vmstorage victoriametrics/vminsert victoriametrics/vmselect"

case "$ACTION" in
  up)
    # 首次启动生成随机数据库凭据(.env),强制认证开启后必须。
    if [ ! -f .env ]; then
      INFLUX_ADMIN_PASSWORD=$(head -c 18 /dev/urandom | od -An -tx1 | tr -d ' \n')
      VM_AUTH_PASSWORD=$(head -c 18 /dev/urandom | od -An -tx1 | tr -d ' \n')
      cat > .env <<ENVEOF
INFLUX_ADMIN_USER=admin
INFLUX_ADMIN_PASSWORD=${INFLUX_ADMIN_PASSWORD}
VM_AUTH_USER=admin
VM_AUTH_PASSWORD=${VM_AUTH_PASSWORD}
ENVEOF
      chmod 600 .env
      echo "==> 已生成数据库凭据(.env):"
      echo "    InfluxDB 1.x: admin / ${INFLUX_ADMIN_PASSWORD}"
      echo "    VictoriaMetrics: admin / ${VM_AUTH_PASSWORD}"
      echo "    (网关「全局存储」页填入对应账号密码)"
    fi
    echo "==> 启动数据库: $MODE"
    docker compose --profile "$MODE" up -d
    sleep 3
    docker compose --profile "$MODE" ps
    case "$MODE" in
      influx)     echo "==> InfluxDB 1.x:  http://<IP>:8086 账号见 .env (网关「全局存储」填此地址与账号,存储类型 InfluxDB 1.x)";;
      vm)         echo "==> VictoriaMetrics 单机: http://<IP>:8428 账号见 .env (存储类型 VictoriaMetrics,集群模式关)";;
      vm-cluster) echo "==> VM 集群: 写入 http://<IP>:8480 查询 http://<IP>:8481 账号见 .env (存储类型 VictoriaMetrics,集群模式开)";;
    esac
    ;;
  down)
    echo "==> 停止数据库: $MODE"
    docker compose --profile "$MODE" down
    ;;
  status)
    docker compose --profile "$MODE" ps
    ;;
  logs)
    docker compose --profile "$MODE" logs --tail 100 -f
    ;;
  ps)
    docker ps --format 'table {{.Names}}\t{{.Status}}\t{{.Ports}}' | grep -E "scada-|NAMES"
    ;;
  export-images)
    # 离线部署: 把镜像打包为 tar.gz,目标机 docker load 即可(无需联网)
    case "$MODE" in
      influx)     IMGS="$IMAGES_INFLUX";;
      vm)         IMGS="$IMAGES_VM";;
      vm-cluster) IMGS="$IMAGES_CLUSTER";;
      *)          echo "未知形态: $MODE"; exit 1;;
    esac
    OUT="db-images-${MODE}.tar.gz"
    echo "==> 导出镜像到 ${OUT} ..."
    docker save $IMGS | gzip > "$OUT"
    ls -lh "$OUT"
    echo "==> 目标机器: gunzip -c ${OUT} | docker load  然后 ./db-manage.sh up ${MODE}"
    ;;
  import-images)
    # 目标机器执行: 从离线包导入镜像
    F=${2:-}
    if [ -z "$F" ]; then echo "用法: $0 import-images <镜像包.tar.gz>"; exit 1; fi
    echo "==> 导入镜像: $F"
    gunzip -c "$F" | docker load
    ;;
  *)
    echo "用法: $0 <up|down|status|logs|ps|export-images|import-images> [influx|vm|vm-cluster]"
    exit 1
    ;;
esac

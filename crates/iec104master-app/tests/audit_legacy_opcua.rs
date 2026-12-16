//! 2026-12 审计:OPC UA 与真实 asyncua 2.1.0 服务器互通 + 非标行为动态测试。
//!
//! 通过内嵌 Python 脚本启动真实 asyncua OPC UA 服务器(非标模式由脚本 monkeypatch 服务端读服务):
//! - normal:    标准互通(读 YX/YC/KWH、写 single/setpoint、空 SourceTimestamp 回退);
//! - limit2:    MaxNodesPerRead=2(Read 超过 2 节点 → BadTooManyOperations),验证主站自适应分块;
//! - badstatus: 节点 100(YX) Bad 且无值、210(YC) Bad 但带旧值、200(YC) 正常,验证不伪造 false
//!              且已有点标 quality=IV。
//!
//! 依赖 python3 + asyncua(本机 2.1.0);不可用时自动跳过(打印 skip)。

use iec104master_app_lib::opcua::{OpcUaConfig, OpcUaMaster};
use iec104master_app_lib::scada_db::Point;
use iec104master_app_lib::scada_runtime::ProtocolMaster;
use iec104sim_core::data_point::DataPointValue;
use iec104sim_core::master::MasterState;
use iec104sim_core::types::AsduTypeId;
use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

const PY_SERVER: &str = r###"#!/usr/bin/env python3
"""审计用非标 OPC UA 服务器(asyncua 2.1.0):
- normal:  ns=2 数值节点 100(Bool)/200(Double)/300(Int32)/400(Bool 可写)/500(Double 可写),
           并把所有读结果的 SourceTimestamp 清空(空时标)。
- limit2:  服务端级 MaxNodesPerRead=2: Read 超过 2 个节点 → BadTooManyOperations。
- badstatus: 节点 100(YX) 读回 BadSensorFailure 且无值;210(YC) 读回 Bad 但带旧值 77.0;
           200(YC) 正常 25.5。
启动后 stdout 打印 "PORT <port>"。
"""
import asyncio, socket, sys, logging

from asyncua import Server, ua
from asyncua.server.internal_session import InternalSession
from asyncua.common.utils import ServiceError

MODE = sys.argv[1] if len(sys.argv) > 1 else "normal"
if MODE == "badstatus":
    MODE = "badstatus"
logging.basicConfig(level=logging.WARNING)

# 复用一个空闲端口,然后把端口交给 asyncua(bind 在 endpoint 上)。
s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
s.bind(("127.0.0.1", 0))
PORT = s.getsockname()[1]
s.close()


def node_id_of(rv):
    nid = rv.NodeId
    return nid.Identifier if nid.NamespaceIndex == 2 else None


orig_read = InternalSession.read


async def patched_read(self, params):
    if MODE == "limit2":
        if len(params.NodesToRead) > 2:
            raise ServiceError(ua.StatusCodes.BadTooManyOperations)
        return await orig_read(self, params)
    results = await orig_read(self, params)
    out = []
    for rv, dv in zip(params.NodesToRead, results):
        nid = node_id_of(rv)
        if MODE == "normal":
            dv.SourceTimestamp = None
            dv.ServerTimestamp = None
        elif MODE == "badstatus":
            if nid == 100:
                dv = ua.DataValue()
                dv.StatusCode = ua.StatusCode(ua.StatusCodes.BadSensorFailure)
                dv.Value = ua.Variant(None, ua.VariantType.Null)
            elif nid == 210:
                dv = ua.DataValue()
                dv.StatusCode = ua.StatusCode(ua.StatusCodes.BadSensorFailure)
                dv.Value = ua.Variant(77.0, ua.VariantType.Double)
        out.append(dv)
    return out


InternalSession.read = patched_read


async def main():
    server = Server()
    await server.init()
    server.set_endpoint(f"opc.tcp://127.0.0.1:{PORT}/freeopcua/server/")
    server.set_server_name("audit-legacy-opcua")
    idx = await server.register_namespace("urn:audit:legacy")
    assert idx == 2, f"namespace index {idx}"
    objects = server.nodes.objects
    folder = await objects.add_folder(ua.NodeId("audit", 2), "Audit")
    if MODE == "normal":
        specs = [
            (100, "yx_bool", ua.VariantType.Boolean, True),
            (200, "yc_double", ua.VariantType.Double, 25.5),
            (300, "kwh_int32", ua.VariantType.Int32, 1234),
            (400, "out_bool", ua.VariantType.Boolean, False),
            (500, "out_double", ua.VariantType.Double, 0.0),
        ]
    elif MODE == "limit2":
        specs = [(101 + i, f"v{101 + i}", ua.VariantType.Double, float(i + 1)) for i in range(5)]
    else:
        specs = [
            (100, "bad_yx", ua.VariantType.Boolean, False),
            (200, "good_yc", ua.VariantType.Double, 25.5),
            (210, "bad_yc_with_value", ua.VariantType.Double, 0.0),
        ]
    nodes = []
    for nid, name, vtype, val in specs:
        var = server.get_node(ua.NodeId(nid, 2)) if False else None
        n = await folder.add_variable(ua.NodeId(nid, 2), name, val, varianttype=vtype)
        nodes.append(n)
    # 可写节点: 允许当前会话写。
    for nid in (400, 500):
        try:
            n = server.get_node(ua.NodeId(nid, 2))
            await n.set_writable()
        except Exception:
            pass
    async with server:
        print(f"PORT {PORT}", flush=True)
        while True:
            await asyncio.sleep(3600)


asyncio.run(main())"###;

struct AsyncUaServer {
    child: Child,
    port: u16,
}

impl Drop for AsyncUaServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn have_asyncua() -> bool {
    Command::new("python3")
        .args(["-c", "import asyncua"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn spawn_asyncua(mode: &str) -> Option<AsyncUaServer> {
    if !have_asyncua() {
        eprintln!("skip: python3/asyncua 不可用");
        return None;
    }
    let dir = std::env::temp_dir().join(format!("audit_opcua_{}_{}", mode, std::process::id()));
    std::fs::create_dir_all(&dir).ok();
    let script = dir.join("srv.py");
    std::fs::write(&script, PY_SERVER).unwrap();
    let mut child = Command::new("python3")
        .args(["-u", script.to_str().unwrap(), mode])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn python3");
    let stdout = child.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout);
    let mut port = None;
    for _ in 0..100 {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        if let Some(p) = line.trim().strip_prefix("PORT ") {
            port = p.parse::<u16>().ok();
            break;
        }
    }
    match port {
        Some(p) => Some(AsyncUaServer { child, port: p }),
        None => {
            let _ = child.kill();
            None
        }
    }
}

fn mk_point(id: i32, category: &str) -> Point {
    Point {
        id: 0,
        station_id: "OPC001".into(),
        point_id: id,
        target_name: format!("P{id}"),
        category: category.into(),
        asdu_type_id: 0,
        unit: String::new(),
        scale: None,
        offset: None,
        invert: false,
        range_lo: None,
        range_hi: None,
        modbus_area: String::new(),
        modbus_data_type: String::new(),
        modbus_byte_order: "big".into(),
    }
}

fn opcua_cfg(port: u16, pts: &[(i32, &str)]) -> OpcUaConfig {
    OpcUaConfig {
        endpoint_url: format!("opc.tcp://127.0.0.1:{port}/freeopcua/server/"),
        username: None,
        password: None,
        poll_interval: Duration::from_millis(200),
        connect_timeout: Duration::from_secs(20),
        ca: 1,
        points: pts.iter().map(|(id, cat)| mk_point(*id, cat)).collect(),
        ..Default::default()
    }
}

async fn wait_for<F: FnMut(&iec104sim_core::data_point::DataPointMap) -> bool>(
    m: &OpcUaMaster,
    timeout: Duration,
    mut f: F,
) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        {
            let rd = m.received_data().read().await;
            if let Some(map) = rd.ca_map(1) {
                if f(map) {
                    return true;
                }
            }
        }
        if std::time::Instant::now() > deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// 标准互通: 连真实 asyncua 2.1.0 服务器读 5 个点(其中 400/500 可写)、空时标回退、
/// single/setpoint 写入并读回。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opcua_interop_with_asyncua_server_null_timestamps_and_writes() {
    let Some(srv) = spawn_asyncua("normal") else { return };
    let mut m = OpcUaMaster::new(opcua_cfg(
        srv.port,
        &[(100, "YX"), (200, "YC"), (300, "KWH"), (400, "YX"), (500, "YC")],
    ));
    m.connect().await.expect("连接 asyncua 2.1.0 服务器应成功");
    assert_eq!(m.state(), MasterState::Connected);

    let all = wait_for(&m, Duration::from_secs(12), |map| {
        map.contains(100, AsduTypeId::MSpNa1)
            && map.contains(200, AsduTypeId::MMeNc1)
            && map.contains(300, AsduTypeId::MItNa1)
            && map.contains(400, AsduTypeId::MSpNa1)
            && map.contains(500, AsduTypeId::MMeNc1)
    })
    .await;
    assert!(all, "应对 asyncua 服务器读到 5 个点, 实际 {:?}", m.received_data().read().await.ca_map(1).map(|x| x.len()));

    {
        let rd = m.received_data().read().await;
        let map = rd.ca_map(1).unwrap();
        assert!(matches!(map.get(100, AsduTypeId::MSpNa1).unwrap().value, DataPointValue::SinglePoint { value: true }));
        assert!(matches!(map.get(200, AsduTypeId::MMeNc1).unwrap().value, DataPointValue::ShortFloat { value } if (value - 25.5).abs() < 1e-3));
        assert!(matches!(map.get(300, AsduTypeId::MItNa1).unwrap().value, DataPointValue::IntegratedTotal { value: 1234, .. }));
        assert!(matches!(map.get(400, AsduTypeId::MSpNa1).unwrap().value, DataPointValue::SinglePoint { value: false }));
        assert!(matches!(map.get(500, AsduTypeId::MMeNc1).unwrap().value, DataPointValue::ShortFloat { value } if value.abs() < 1e-6));
        // 服务器把 SourceTimestamp 置空(OPC UA 空时间 = 1601):主站应回退当前时间。
        use chrono::Datelike;
        for id in [100, 200, 300] {
            let at = if id == 100 || id == 400 || id == 500 { AsduTypeId::MSpNa1 } else if id == 300 { AsduTypeId::MItNa1 } else { AsduTypeId::MMeNc1 };
            let dp = map.get(id, at).unwrap();
            let ts = dp.timestamp.expect("空时标应回退为当前时间");
            assert!(ts.year() >= 2024, "点 {id} 空时标回退时间异常: {ts}");
        }
        assert!(!map.get(200, AsduTypeId::MMeNc1).unwrap().quality.iv);
    }

    // 写: single → Bool 节点 400;setpoint → Double 节点 500(按当前类型转换)。
    m.send_control("single".into(), 400, 1.0, false, 0, 1)
        .await
        .expect("写 Bool 节点应成功");
    m.send_control("setpoint".into(), 500, 12.5, false, 0, 1)
        .await
        .expect("写 Double 节点应成功");
    let wrote = wait_for(&m, Duration::from_secs(10), |map| {
        let yx = matches!(map.get(400, AsduTypeId::MSpNa1).map(|p| &p.value), Some(DataPointValue::SinglePoint { value: true }));
        let yc = matches!(map.get(500, AsduTypeId::MMeNc1).map(|p| &p.value), Some(DataPointValue::ShortFloat { value }) if (value - 12.5).abs() < 1e-3);
        yx && yc
    })
    .await;
    assert!(wrote, "写入后应轮询读回 400=true / 500=12.5");
    m.disconnect().await.unwrap();
}

/// MaxNodesPerRead=2 的非标/受限服务器:5 个点(旧实现固定 500 块 → 整批
/// BadTooManyOperations → 链路 Error 无数据;修复后自动把块减半到 2 并读全)。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opcua_adapts_to_small_server_max_nodes_per_read() {
    let Some(srv) = spawn_asyncua("limit2") else { return };
    let pts: Vec<(i32, &str)> = (0..5).map(|i| (101 + i, "YC")).collect();
    let mut m = OpcUaMaster::new(opcua_cfg(srv.port, &pts));
    m.connect().await.expect("连接应成功");
    let all = wait_for(&m, Duration::from_secs(12), |map| {
        (101..=105).all(|id| map.contains(id, AsduTypeId::MMeNc1))
    })
    .await;
    assert!(
        all,
        "MaxNodesPerRead=2 服务器上 5 个点应全部读到(旧实现 500 节点整批 BadTooManyOperations → 永远无数据); state={:?}, got={}",
        m.state(),
        m.received_data().read().await.total_len()
    );
    {
        let rd = m.received_data().read().await;
        let map = rd.ca_map(1).unwrap();
        for i in 0..5 {
            let id = 101 + i;
            let v = match &map.get(id, AsduTypeId::MMeNc1).unwrap().value {
                DataPointValue::ShortFloat { value } => *value,
                other => panic!("点 {id} 应为 ShortFloat, 实际 {other:?}"),
            };
            assert!((v - (i + 1) as f32).abs() < 1e-3, "点 {id} 值应为 {}", i + 1);
        }
    }
    assert_eq!(m.state(), MasterState::Connected);
    m.disconnect().await.unwrap();
}

/// Bad 状态码:100(YX) Bad+无值 → 不得伪造 false;210(YC) Bad+旧值 → 保留值并标 IV;
/// 200(YC) 正常 → good。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opcua_bad_status_does_not_fabricate_false_and_marks_existing_invalid() {
    let Some(srv) = spawn_asyncua("badstatus") else { return };
    let mut m = OpcUaMaster::new(opcua_cfg(srv.port, &[(100, "YX"), (200, "YC"), (210, "YC")]));
    m.connect().await.expect("连接应成功");
    let got_ok = wait_for(&m, Duration::from_secs(12), |map| {
        map.contains(200, AsduTypeId::MMeNc1) && map.contains(210, AsduTypeId::MMeNc1)
    })
    .await;
    assert!(got_ok, "好点 200 与 Bad+值点 210 应入库");
    // 再等 2 轮轮询,让 100 的 Bad 读数也处理过。
    tokio::time::sleep(Duration::from_millis(900)).await;
    {
        let rd = m.received_data().read().await;
        let map = rd.ca_map(1).unwrap();
        assert!(
            map.get(100, AsduTypeId::MSpNa1).is_none(),
            "YX 读到 Bad 且无值不得伪造成 SinglePoint false(旧实现会写入 false+IV, 下游可能误发 SOE): {:?}",
            map.get(100, AsduTypeId::MSpNa1).map(|p| (p.value.clone(), p.quality.iv))
        );
        let p200 = map.get(200, AsduTypeId::MMeNc1).unwrap();
        assert!(!p200.quality.iv, "好点 200 不应标 IV");
        assert!(matches!(p200.value, DataPointValue::ShortFloat { value } if (value - 25.5).abs() < 1e-3));
        let p210 = map.get(210, AsduTypeId::MMeNc1).expect("Bad 但带值的点应保留旧值");
        assert!(p210.quality.iv, "Bad 状态应映射 quality=IV");
        assert!(matches!(p210.value, DataPointValue::ShortFloat { value } if (value - 77.0).abs() < 1e-3));
    }
    assert_eq!(m.state(), MasterState::Connected);
    m.disconnect().await.unwrap();
}

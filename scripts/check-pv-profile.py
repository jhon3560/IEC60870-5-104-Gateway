#!/usr/bin/env python3
"""光伏四可配置/点表模板校验（示例契约，非运行时实现）.

校验 deploy-templates/pv/ 下的示例 profile、IEC104 点表与 Modbus 寄存器模板：
- 需求 ID 可追溯到 docs/PV_FOUR_OBSERVABLE_REQUIREMENTS.md；
- 四可关键点/控制项、防误/回读/优先级、双 APN 隔离、I/II 型硬件、1s/1 年/安全基线；
- 示例占位符只告警不失败（提示不可直接用于现场）。
仅标准库；退出码 0=PASS，1=FAIL。
"""
import csv
import glob
import json
import os
import re
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PV_DIR = os.path.join(ROOT, "deploy-templates", "pv")
REQ_DOC = os.path.join(ROOT, "docs", "PV_FOUR_OBSERVABLE_REQUIREMENTS.md")

errors = []
warnings = []


def err(msg):
    errors.append(msg)


def warn(msg):
    warnings.append(msg)


def load_json(path):
    try:
        with open(path, encoding="utf-8") as f:
            return json.load(f)
    except Exception as e:  # noqa: BLE001
        err(f"{os.path.basename(path)}: JSON 解析失败: {e}")
        return None


def parse_int(value, what, where):
    text = str(value).strip()
    try:
        base = 16 if text.lower().startswith("0x") else 10
        return int(text, base)
    except Exception:
        err(f"{where}: {what} 不是整数: {value!r}")
        return None


def parse_float(value, what, where):
    try:
        return float(str(value).strip())
    except Exception:
        err(f"{where}: {what} 不是数字: {value!r}")
        return None


def placeholder_count(obj):
    n = 0
    if isinstance(obj, str):
        if any(k in obj for k in ("待填写", "待选型", "示例", "TBD")):
            n += 1
    elif isinstance(obj, dict):
        for v in obj.values():
            n += placeholder_count(v)
    elif isinstance(obj, list):
        for v in obj:
            n += placeholder_count(v)
    return n


def read_csv(path):
    if not os.path.isfile(path):
        err(f"缺少文件: {os.path.relpath(path, ROOT)}")
        return [], []
    with open(path, newline="", encoding="utf-8-sig") as f:
        rows = list(csv.DictReader(f))
    if not rows:
        err(f"{os.path.relpath(path, ROOT)}: 空表")
    return rows, rows[0].keys() if rows else []


def req_ids_from_doc():
    if not os.path.isfile(REQ_DOC):
        err("缺少需求基线 docs/PV_FOUR_OBSERVABLE_REQUIREMENTS.md")
        return set()
    text = open(REQ_DOC, encoding="utf-8").read()
    return set(re.findall(r"PV-REQ-[A-Z]+-\d+", text))


CORE_REQS = [
    "PV-REQ-OBS-01", "PV-REQ-OBS-02", "PV-REQ-OBS-03",
    "PV-REQ-MEAS-01", "PV-REQ-MEAS-02", "PV-REQ-MEAS-03",
    "PV-REQ-PERF-01", "PV-REQ-ADJ-01", "PV-REQ-ADJ-02", "PV-REQ-ADJ-03",
    "PV-REQ-CTRL-01", "PV-REQ-CTRL-02", "PV-REQ-CTRL-03",
    "PV-REQ-COMM-01", "PV-REQ-COMM-02", "PV-REQ-DUAL-01", "PV-REQ-DUAL-02",
    "PV-REQ-TIME-01", "PV-REQ-STORE-01", "PV-REQ-OPS-01", "PV-REQ-SYS-01",
    "PV-REQ-SEC-01", "PV-REQ-SEC-02", "PV-REQ-SEC-03",
    "PV-REQ-HW-01", "PV-REQ-HW-02", "PV-REQ-EMC-01", "PV-REQ-REG-01",
]

ASDU_BY_KIND = {
    "遥测": {"M_ME_NC_1", "M_ME_NA_1", "M_IT_NA_1"},
    "遥信": {"M_SP_NA_1", "M_DP_NA_1"},
    "遥调": {"C_SE_NC_1", "C_SE_NA_1"},
    "遥控": {"C_SC_NA_1", "C_DC_NA_1"},
}

REQUIRED_IEC_NAMES = {
    "遥测": [
        "总有功功率", "总无功功率", "总发电量", "年发电量", "月发电量", "周发电量", "日发电量",
        "总有功功率目标值返回", "总无功功率目标值返回", "逆变器总数量", "逆变器开机数量",
        "逆变器1-有功功率", "逆变器1-电压", "逆变器1-功率因数", "逆变器1-总发电量", "无线信号强度",
    ],
    "遥信": ["逆变器1-运行状态", "远方就地状态", "AGC/AVC闭锁", "终端通信状态"],
    "遥调": ["总有功功率目标值", "总无功功率目标值", "功率因数设定值", "有功功率限值"],
    "遥控": ["逆变器1开机", "逆变器1关机"],
}


def validate_iec104(path, req_ids):
    rows, headers = read_csv(path)
    rel = os.path.relpath(path, ROOT)
    needed = ["ioa", "asdu_type", "kind", "req_id", "name", "scale", "min", "max", "select_execute", "readback_ioa", "policy"]
    for col in needed:
        if col not in headers:
            err(f"{rel}: 缺少列 {col}")
            return {"rows": [], "ioas": {}}
    ioas = {}
    names_by_kind = {}
    control_rows = []
    for i, row in enumerate(rows, start=2):
        where = f"{rel}:{i}"
        ioa = parse_int(row.get("ioa"), "ioa", where)
        if ioa is not None:
            if not (1 <= ioa <= 16777215):
                err(f"{where}: ioa 超范围: {ioa}")
            if ioa in ioas:
                err(f"{where}: ioa 重复: {ioa}")
            ioas[ioa] = row
        kind = (row.get("kind") or "").strip()
        asdu = (row.get("asdu_type") or "").strip()
        if kind not in ASDU_BY_KIND:
            err(f"{where}: kind 非法: {kind!r}")
        elif asdu not in ASDU_BY_KIND[kind]:
            err(f"{where}: {kind} 的 ASDU 类型非法: {asdu!r}")
        rid = (row.get("req_id") or "").strip()
        if rid not in req_ids:
            err(f"{where}: req_id 未在需求文档登记: {rid!r}")
        name = (row.get("name") or "").strip()
        if not name:
            err(f"{where}: name 为空")
        names_by_kind.setdefault(kind, set()).add(name)
        parse_float(row.get("scale"), "scale", where)
        mn = parse_float(row.get("min"), "min", where)
        mx = parse_float(row.get("max"), "max", where)
        if mn is not None and mx is not None and mn > mx:
            err(f"{where}: min > max")
        sel = (row.get("select_execute") or "").strip().lower()
        readback = (row.get("readback_ioa") or "").strip()
        policy = (row.get("policy") or "").strip()
        if kind in ("遥控", "遥调"):
            control_rows.append((where, name, sel, readback, policy))
            if sel != "yes":
                err(f"{where}: {kind} 必须 select_execute=yes")
            if not readback:
                err(f"{where}: {kind} 必须填 readback_ioa")
            if not policy:
                err(f"{where}: {kind} 必须填 policy")
            elif not any(k in policy for k in ("SBO", "防误")):
                warn(f"{where}: {kind} policy 建议包含 SBO/防误")
        else:
            if readback:
                err(f"{where}: 非控制点不应填 readback_ioa")
    for where, name, _sel, readback, _policy in control_rows:
        if not readback:
            continue
        rb = parse_int(readback, "readback_ioa", where)
        if rb is not None and rb not in ioas:
            err(f"{where}: readback_ioa={rb} 不在点表中")
        elif rb in ioas:
            rb_kind = (ioas[rb].get("kind") or "").strip()
            if rb_kind not in ("遥测", "遥信"):
                err(f"{where}: readback_ioa={rb} 类型应为遥测/遥信，实际 {rb_kind}")
    for kind, required in REQUIRED_IEC_NAMES.items():
        have = names_by_kind.get(kind, set())
        for name in required:
            if name not in have:
                err(f"{rel}: 缺少四可必需{kind}点: {name}")
    return {"rows": rows, "ioas": ioas}


def validate_modbus(path, req_ids):
    rows, headers = read_csv(path)
    rel = os.path.relpath(path, ROOT)
    needed = ["req_id", "key", "name", "fc", "register", "quantity", "data_type", "scale", "access", "control_policy", "readback"]
    for col in needed:
        if col not in headers:
            err(f"{rel}: 缺少列 {col}")
            return {"rows": []}
    keys = set()
    readbacks = []
    read_addrs = set()
    write_addrs = set()
    required_keys = {
        "status", "active_power", "reactive_power", "voltage", "current", "power_factor",
        "energy_total", "energy_year", "energy_month", "energy_week", "energy_day",
        "active_power_limit", "reactive_power_setpoint", "power_factor_setpoint",
        "start", "stop", "active_power_limit_set", "reactive_power_setpoint_set", "power_factor_setpoint_set",
    }
    for i, row in enumerate(rows, start=2):
        where = f"{rel}:{i}"
        key = (row.get("key") or "").strip()
        if not key:
            err(f"{where}: key 为空")
        elif key in keys:
            err(f"{where}: key 重复: {key}")
        keys.add(key)
        rid = (row.get("req_id") or "").strip()
        if rid not in req_ids:
            err(f"{where}: req_id 未在需求文档登记: {rid!r}")
        fc = parse_int(row.get("fc"), "fc", where)
        reg = parse_int(row.get("register"), "register", where)
        qty = parse_int(row.get("quantity"), "quantity", where)
        if qty is not None and qty <= 0:
            err(f"{where}: quantity 必须 >0")
        scale = parse_float(row.get("scale"), "scale", where)
        if scale is not None and scale <= 0:
            err(f"{where}: scale 必须 >0")
        dt = (row.get("data_type") or "").strip()
        if dt not in ("bool", "u16", "i16", "u32", "i32", "f32"):
            err(f"{where}: data_type 非法: {dt!r}")
        access = (row.get("access") or "").strip().lower()
        if access not in ("r", "rw"):
            err(f"{where}: access 必须 r/rw: {access!r}")
            continue
        if access == "r":
            if fc not in (1, 2, 3, 4):
                err(f"{where}: 只读点 fc 必须 01-04: {fc}")
            if reg is not None:
                read_addrs.add((fc, reg, qty))
        else:
            if fc not in (5, 6, 15, 16):
                err(f"{where}: 写点 fc 必须 05/06/15/16: {fc}")
            if reg is not None:
                write_addrs.add((fc, reg, qty))
            policy = (row.get("control_policy") or "").strip()
            rb = (row.get("readback") or "").strip()
            if not policy:
                err(f"{where}: 写点必须填 control_policy")
            elif not any(k in policy for k in ("SBO", "防误")):
                warn(f"{where}: 写点 policy 建议包含 SBO/防误")
            if not rb:
                err(f"{where}: 写点必须填 readback")
            else:
                readbacks.append((where, rb))
    for where, rb in readbacks:
        if rb not in keys:
            err(f"{where}: readback 点不存在: {rb}")
    for key in sorted(required_keys):
        if key not in keys:
            err(f"{rel}: 缺少必需点 key: {key}")
    for addr in sorted(read_addrs & write_addrs):
        err(f"{rel}: 读/写共用同一地址/FC，需确认设备语义: {addr}")
    # 同寄存器多写指令（如开/关机）允许但提示
    seen_write = {}
    for row in rows:
        if (row.get("access") or "").strip().lower() == "rw":
            try:
                sig = (int(str(row.get("fc")).strip(), 0), int(str(row.get("register")).strip(), 0))
            except Exception:
                continue
            seen_write.setdefault(sig, []).append((row.get("key") or "").strip())
    for sig, ks in seen_write.items():
        if len(ks) > 1:
            warn(f"{rel}: 写寄存器 {sig} 被多个指令使用 {ks}，需确认设备协议语义（如开机/关机共用寄存器）")
    if any("示例" in (row.get("note") or "") or "示例" in (row.get("name") or "") for row in rows):
        warn(f"{rel}: 含示例寄存器地址/说明，不能直接用于现场，必须替换为目标逆变器手册映射")
    return {"rows": rows}


def validate_profile(path, req_ids, cache):
    p = load_json(path)
    rel = os.path.relpath(path, ROOT)
    if not isinstance(p, dict):
        return None
    if p.get("schemaVersion") != 1 or p.get("profile") != "pv-four-observable":
        err(f"{rel}: schemaVersion/profile 不符（需 1 / pv-four-observable）")
    station = p.get("station") or {}
    hw = p.get("hardware") or {}
    ifaces = hw.get("interfaces") or {}
    ttype = station.get("terminalType")
    if ttype not in ("I", "II"):
        err(f"{rel}: station.terminalType 必须 I/II")
    if not station.get("id") or not station.get("name"):
        err(f"{rel}: station.id/name 必填")
    if not (str(station.get("gridRegion") or "").strip()):
        err(f"{rel}: station.gridRegion 必填（目标网省/调度细则）")
    # 接口（CSEE 基线）
    for k, low in (("rs485", 2), ("ethernet", 2)):
        v = ifaces.get(k)
        if not isinstance(v, int) or v < low:
            err(f"{rel}: hardware.interfaces.{k} 必须 >= {low}")
    wireless = ifaces.get("wireless") or []
    if "4g" not in wireless:
        err(f"{rel}: hardware.interfaces.wireless 必须包含 '4g'")
    if ttype == "I":
        if ifaces.get("acSampling") is not True:
            err(f"{rel}: I型必须 acSampling=true")
        if not isinstance(ifaces.get("digitalInputs"), int) or ifaces["digitalInputs"] < 4:
            err(f"{rel}: I型 digitalInputs 必须 >=4")
        if not isinstance(ifaces.get("relayOutputs"), int) or ifaces["relayOutputs"] < 2:
            err(f"{rel}: I型 relayOutputs 必须 >=2")
    elif ttype == "II" and ifaces.get("acSampling") is not False:
        err(f"{rel}: II型 acSampling 必须 false")
    hsec = hw.get("security") or {}
    algos = set(hsec.get("algorithms") or [])
    for a in ("SM2", "SM3", "SM4"):
        if a not in algos:
            err(f"{rel}: hardware.security.algorithms 缺少 {a}（国密基线，按地区要求）")
    if hsec.get("signedFirmware") is not True:
        err(f"{rel}: hardware.security.signedFirmware 必须 true")
    # 双通道
    ch = p.get("channels") or {}
    disp = ch.get("dispatch") or {}
    cloud = ch.get("cloud") or {}
    if disp.get("protocol") != "IEC104":
        err(f"{rel}: channels.dispatch.protocol 必须 IEC104（基线；101 按地区另配）")
    if disp.get("role") != "slave":
        err(f"{rel}: channels.dispatch.role 必须 slave（装置作为调度从站）")
    if cloud.get("protocol") != "MQTT":
        err(f"{rel}: channels.cloud.protocol 必须 MQTT（用户云）")
    if cloud.get("role") != "client":
        err(f"{rel}: channels.cloud.role 必须 client")
    if p.get("independentChannels") is not True:
        err(f"{rel}: independentChannels 必须 true（一发双收）")
    if not disp.get("apn") or not cloud.get("apn"):
        err(f"{rel}: dispatch/cloud 必须配置 APN")
    elif disp.get("apn") == cloud.get("apn"):
        err(f"{rel}: 调度与用户云必须使用不同 APN/通道（一发双收隔离）")
    if "cloud" in (disp.get("allowedControlSources") or []):
        err(f"{rel}: 调度通道 allowedControlSources 不得包含 cloud")
    if "dispatch" in (cloud.get("allowedControlSources") or []):
        err(f"{rel}: 用户云通道 allowedControlSources 不得包含 dispatch")
    if disp.get("selectExecute") is not True or disp.get("antiMisoperation") is not True:
        err(f"{rel}: 调度通道必须 selectExecute/antiMisoperation=true")
    dp = disp.get("controlPriority")
    if not isinstance(dp, (int, float)):
        err(f"{rel}: dispatch.controlPriority 必须为数字")
    if cloud.get("controlEnabled") is True:
        cp = cloud.get("controlPriority")
        if not isinstance(cp, (int, float)):
            err(f"{rel}: cloud.controlPriority 必须为数字")
        elif isinstance(dp, (int, float)) and not cp < dp:
            err(f"{rel}: 用户云控制优先级必须低于调度（当前 cloud={cp}, dispatch={dp}）")
    # 点表存在性
    for chan_name, chan in (("dispatch", disp), ("cloud", cloud)):
        pm = chan.get("pointMap")
        if not pm:
            err(f"{rel}: {chan_name}.pointMap 必须填写")
        else:
            full = os.path.join(PV_DIR, pm)
            if not os.path.exists(full):
                err(f"{rel}: {chan_name}.pointMap 文件不存在: {pm}")
            elif full not in cache:
                cache[full] = validate_iec104(full, req_ids)
    # 设备寄存器映射
    invs = (p.get("devices") or {}).get("inverters") or []
    if not invs:
        err(f"{rel}: devices.inverters 至少 1 台")
    for inv in invs:
        rm = inv.get("registerMap")
        if not rm:
            err(f"{rel}: 逆变器缺少 registerMap")
        else:
            full = os.path.join(PV_DIR, rm)
            if not os.path.exists(full):
                err(f"{rel}: registerMap 文件不存在: {rm}")
            elif full not in cache:
                cache[full] = validate_modbus(full, req_ids)
    # 采集/存储/时间
    acq = p.get("acquisition") or {}
    poll = acq.get("pollIntervalMs")
    if not isinstance(poll, (int, float)) or poll <= 0:
        err(f"{rel}: acquisition.pollIntervalMs 必须 >0")
    elif poll > 1000:
        err(f"{rel}: acquisition.pollIntervalMs={poll} > 1000ms，不满足秒级采集基线")
    rt = acq.get("readTimeoutMs")
    if isinstance(rt, (int, float)) and isinstance(poll, (int, float)) and rt >= poll:
        warn(f"{rel}: readTimeoutMs({rt}) >= pollIntervalMs({poll})，可能导致轮询重叠/滞后")
    if not isinstance(acq.get("historyRetentionDays"), (int, float)) or acq["historyRetentionDays"] < 365:
        err(f"{rel}: acquisition.historyRetentionDays 必须 >=365")
    drift = acq.get("timekeepingMaxDriftSecondsPerDay")
    if not isinstance(drift, (int, float)) or drift > 2:
        err(f"{rel}: timekeepingMaxDriftSecondsPerDay 必须 <=2s/d")
    if not (acq.get("timeSync") or []):
        err(f"{rel}: acquisition.timeSync 不能为空")
    st = p.get("storage") or {}
    if not isinstance(st.get("retentionDays"), (int, float)) or st["retentionDays"] < 365:
        err(f"{rel}: storage.retentionDays 必须 >=365")
    if st.get("eventLog") is not True:
        err(f"{rel}: storage.eventLog 必须 true")
    if st.get("encryptionAtRest") is not True:
        err(f"{rel}: storage.encryptionAtRest 必须 true")
    # 控制
    ctrl = p.get("control") or {}
    if ctrl.get("readOnly") is not False:
        err(f"{rel}: 四可装置 control.readOnly 必须 false（可按合同限制云远控权限）")
    feats = ctrl.get("features") or {}
    for f in ("inverterStartStop", "activePowerLimit", "reactivePowerSetpoint"):
        if feats.get(f) is not True:
            err(f"{rel}: control.features.{f} 必须 true")
    if feats.get("pccBreaker") is True and ttype != "I":
        err(f"{rel}: pccBreaker 仅 I 型允许")
    if ttype == "I" and feats.get("pccBreaker") is not True:
        warn(f"{rel}: I型未开启并网开关控制；CSEE 为“宜”，请按目标网省确认")
    anti = ctrl.get("antiMisoperation") or {}
    for f in ("requireSelectBeforeOperate", "requireFeedbackCheck", "requireOnline", "requireNoFault",
              "requireRemoteMode", "forbidDuringMaintenance", "forbidBroadcast", "requireCommandAuth"):
        if anti.get(f) is not True:
            err(f"{rel}: control.antiMisoperation.{f} 必须 true")
    ct = anti.get("commandTimeoutMs")
    if not isinstance(ct, (int, float)) or ct <= 0:
        err(f"{rel}: control.antiMisoperation.commandTimeoutMs 必须 >0")
    alloc = ctrl.get("allocation") or {}
    if not alloc.get("strategy"):
        err(f"{rel}: control.allocation.strategy 必填")
    for k in ("rampPercentPerSecond", "targetTolerancePercent"):
        v = alloc.get(k)
        if not isinstance(v, (int, float)) or v <= 0:
            err(f"{rel}: control.allocation.{k} 必须 >0")
    fs = ctrl.get("failSafe") or {}
    for k in ("onCommLoss", "onFault", "onGridDispatchLoss", "onCloudLoss"):
        if not fs.get(k):
            err(f"{rel}: control.failSafe.{k} 必填")
    # 安全
    sec = p.get("security") or {}
    for k in ("mutualAuth", "debugPortDisabled", "strongPassword", "auditLog"):
        if sec.get(k) is not True:
            err(f"{rel}: security.{k} 必须 true")
    for k in ("deviceCertificate", "encryptedTunnel", "updateSignature"):
        if not sec.get(k):
            err(f"{rel}: security.{k} 必填")
    # 需求追踪
    trace = (p.get("traceability") or {}).get("requirements") or []
    if not trace:
        err(f"{rel}: traceability.requirements 不能为空")
    for rid in trace:
        if rid not in req_ids:
            err(f"{rel}: traceability 引用未登记需求: {rid}")
    missing = [r for r in CORE_REQS if r not in set(trace)]
    if missing:
        err(f"{rel}: traceability 缺核心需求: {missing}")
    # 占位符
    n = placeholder_count(p)
    if n:
        warn(f"{rel}: 含 {n} 处待填写/示例占位符（模板，不可直接用于现场）")
    return {"terminalType": ttype, "path": rel}


def main():
    if not os.path.isdir(PV_DIR):
        err("缺少 deploy-templates/pv 目录")
        print("[pv-profile] FAILED")
        return 1
    req_ids = req_ids_from_doc()
    for rid in CORE_REQS:
        if rid not in req_ids:
            err(f"需求文档缺少核心需求 {rid}")
    cache = {}
    profiles = sorted(glob.glob(os.path.join(PV_DIR, "pv_profile.*.example.json")))
    if not profiles:
        err("deploy-templates/pv 下未找到 pv_profile.*.example.json")
    typed = {}
    for path in profiles:
        res = validate_profile(path, req_ids, cache)
        if res:
            typed[res["terminalType"]] = res
    if "I" not in typed:
        err("缺少 I 型（四可终端/网关）示例 profile")
    if "II" not in typed:
        err("缺少 II 型（DTU/采集控制棒）示例 profile")
    # 未被 profile 引用的模板也要校验
    for csv_path in sorted(glob.glob(os.path.join(PV_DIR, "*.example.csv"))):
        if csv_path not in cache:
            if "iec104" in os.path.basename(csv_path):
                cache[csv_path] = validate_iec104(csv_path, req_ids)
            elif "modbus" in os.path.basename(csv_path):
                cache[csv_path] = validate_modbus(csv_path, req_ids)
    n_iec = sum(len(v.get("rows", [])) for k, v in cache.items() if "iec104" in k)
    n_mb = sum(len(v.get("rows", [])) for k, v in cache.items() if "modbus" in k)
    print(f"[pv-profile] {ROOT}")
    print(f"[pv-profile] profiles={len(profiles)} (I={1 if 'I' in typed else 0}, II={1 if 'II' in typed else 0}), "
          f"iec104_points={n_iec}, modbus_points={n_mb}, req_ids={len(req_ids)}")
    for w in warnings:
        print(f"[warn] {w}")
    if errors:
        for e in errors:
            print(f"[FAIL] {e}", file=sys.stderr)
        print(f"[pv-profile] FAILED: {len(errors)} error(s), {len(warnings)} warning(s)", file=sys.stderr)
        return 1
    print(f"[pv-profile] PASS ({len(warnings)} warning(s); 示例模板不可直接用于现场)")
    return 0


if __name__ == "__main__":
    sys.exit(main())

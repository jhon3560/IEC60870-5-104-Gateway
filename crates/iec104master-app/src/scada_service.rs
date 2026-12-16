//! SCADA 服务层: 配置/运行时的全部操作,以纯函数形式提供。
//!
//! 两个消费方共用本层:
//! - Tauri 内嵌模式: scada_cmd.rs 的薄命令包装;
//! - 守护进程: scada_gatewayd 的 HTTP 处理器。
//!
//! 所有 DTO 使用 camelCase 序列化(前端对齐)。

use crate::scada_db::{Group, Link, Point, SoeRecord, Station, StationParams};
use crate::scada_runtime::{
    LinkStatusDto, ScadaState, StationDetailDto, StationStatusDto,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

fn err<T>(r: crate::scada_db::Result<T>) -> Result<T, String> {
    r.map_err(|e| e.to_string())
}

/// 配置变更钩子: 递增版本号并广播到集群对端(阶段 2 配置同步)。
fn config_changed(scada: &Arc<ScadaState>) {
    let _ = scada.db.bump_config_revision();
    if let Some(cm) = scada.runtime.cluster.read().unwrap().clone() {
        if let Ok(dump) = scada.db.export_config() {
            cm.broadcast_config(dump);
        }
    }
}

// ---------------------------------------------------------------------------
// DTO
// ---------------------------------------------------------------------------

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct TreeStation {
    pub id: i64,
    pub station_id: String,
    pub name: String,
    pub enabled: bool,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct TreeNode {
    pub id: i64,
    pub name: String,
    pub children: Vec<TreeNode>,
    pub stations: Vec<TreeStation>,
}

fn build_tree(groups: &[Group], stations: &[Station]) -> Vec<TreeNode> {
    fn node(g: &Group, groups: &[Group], stations: &[Station]) -> TreeNode {
        let children = groups
            .iter()
            .filter(|c| c.parent_id == Some(g.id))
            .map(|c| node(c, groups, stations))
            .collect();
        let stations = stations
            .iter()
            .filter(|s| s.group_id == g.id)
            .map(|s| TreeStation {
                id: s.id,
                station_id: s.station_id.clone(),
                name: s.name.clone(),
                enabled: s.enabled,
            })
            .collect();
        TreeNode { id: g.id, name: g.name.clone(), children, stations }
    }
    groups
        .iter()
        .filter(|g| g.parent_id.is_none())
        .map(|g| node(g, groups, stations))
        .collect()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupArgs {
    pub name: String,
    pub parent_id: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StationArgs {
    pub group_id: i64,
    pub station_id: String,
    pub name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkArgs {
    pub station_id: String,
    pub link_id: String,
    pub name: String,
    pub ip: String,
    pub port: u16,
    pub common_addr: u16,
    pub role: String,
    pub priority: i32,
    pub enabled: bool,
    pub use_tls: bool,
    pub ca_file: String,
    pub cert_file: String,
    pub key_file: String,
    pub accept_invalid_certs: bool,
    pub accept_invalid_hostnames: bool,
    pub tls_version: String,
    /// 链路协议(iec104 | iec102 | modbus_tcp | modbus_rtu),默认 iec104。
    #[serde(default = "default_protocol")]
    pub protocol: String,
    /// Modbus 从站号(unit id)。
    #[serde(default = "default_one")]
    pub modbus_slave_id: i32,
    /// Modbus RTU 串口波特率。
    #[serde(default = "default_9600")]
    pub modbus_baud: i32,
    /// Modbus RTU 数据位(5..8)。
    #[serde(default = "default_8")]
    pub modbus_data_bits: i32,
    /// Modbus RTU 停止位(1/2)。
    #[serde(default = "default_one")]
    pub modbus_stop_bits: i32,
    /// Modbus RTU 校验(none/odd/even)。
    #[serde(default = "default_parity")]
    pub modbus_parity: String,
}

fn default_protocol() -> String {
    "iec104".to_string()
}

fn default_one() -> i32 {
    1
}

fn default_9600() -> i32 {
    9600
}

fn default_8() -> i32 {
    8
}

fn default_parity() -> String {
    "none".to_string()
}

impl LinkArgs {
    pub fn to_link(&self, id: i64) -> Link {
        Link {
            id,
            station_id: self.station_id.clone(),
            link_id: self.link_id.clone(),
            name: self.name.clone(),
            ip: self.ip.clone(),
            port: self.port,
            common_addr: self.common_addr,
            role: self.role.clone(),
            priority: self.priority,
            enabled: self.enabled,
            use_tls: self.use_tls,
            ca_file: self.ca_file.clone(),
            cert_file: self.cert_file.clone(),
            key_file: self.key_file.clone(),
            accept_invalid_certs: self.accept_invalid_certs,
            accept_invalid_hostnames: self.accept_invalid_hostnames,
            tls_version: self.tls_version.clone(),
            protocol: self.protocol.clone(),
            modbus_slave_id: self.modbus_slave_id,
            modbus_baud: self.modbus_baud,
            modbus_data_bits: self.modbus_data_bits,
            modbus_stop_bits: self.modbus_stop_bits,
            modbus_parity: self.modbus_parity.clone(),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PointArgs {
    pub station_id: String,
    pub point_id: i32,
    pub target_name: String,
    pub category: String,
    pub asdu_type_id: i32,
    pub unit: String,
    pub scale: Option<f64>,
    pub offset: Option<f64>,
    pub invert: bool,
    pub range_lo: Option<f64>,
    pub range_hi: Option<f64>,
    /// Modbus 区(coil/discrete/input_reg/holding_reg),空=非 Modbus。
    #[serde(default)]
    pub modbus_area: String,
    /// Modbus 数据类型(u16/i16/u32/i32/f32 等),空=非 Modbus。
    #[serde(default)]
    pub modbus_data_type: String,
    /// Modbus 字节序(big/little/word_swap),默认 big。
    #[serde(default = "default_byte_order")]
    pub modbus_byte_order: String,
}

fn default_byte_order() -> String {
    "big".to_string()
}

impl PointArgs {
    pub fn to_point(&self, id: i64) -> Point {
        Point {
            id,
            station_id: self.station_id.clone(),
            point_id: self.point_id,
            target_name: self.target_name.clone(),
            category: self.category.clone(),
            asdu_type_id: self.asdu_type_id,
            unit: self.unit.clone(),
            scale: self.scale,
            offset: self.offset,
            invert: self.invert,
            range_lo: self.range_lo,
            range_hi: self.range_hi,
            modbus_area: self.modbus_area.clone(),
            modbus_data_type: self.modbus_data_type.clone(),
            modbus_byte_order: self.modbus_byte_order.clone(),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlArgs {
    pub station_id: String,
    pub kind: String,
    pub ioa: u32,
    pub value: f64,
    pub select: bool,
    pub qu: u8,
}

// ---------------------------------------------------------------------------
// 树/单位
// ---------------------------------------------------------------------------

pub fn get_tree(scada: &Arc<ScadaState>) -> Result<Vec<TreeNode>, String> {
    let groups = err(scada.db.list_groups())?;
    let stations = err(scada.db.list_stations())?;
    Ok(build_tree(&groups, &stations))
}

pub fn create_group(scada: &Arc<ScadaState>, args: GroupArgs) -> Result<Group, String> {
    let g = err(scada.db.create_group(&args.name, args.parent_id))?;
    config_changed(scada);
    Ok(g)
}

pub fn rename_group(scada: &Arc<ScadaState>, id: i64, name: String) -> Result<(), String> {
    err(scada.db.rename_group(id, &name))?;
    config_changed(scada);
    Ok(())
}

pub fn move_group(scada: &Arc<ScadaState>, id: i64, parent_id: Option<i64>) -> Result<(), String> {
    err(scada.db.move_group(id, parent_id))?;
    config_changed(scada);
    Ok(())
}

pub fn delete_group(scada: &Arc<ScadaState>, id: i64) -> Result<(), String> {
    err(scada.db.delete_group(id))?;
    config_changed(scada);
    Ok(())
}

// ---------------------------------------------------------------------------
// 子站
// ---------------------------------------------------------------------------

pub fn create_station(scada: &Arc<ScadaState>, args: StationArgs) -> Result<Station, String> {
    let s = err(scada.db.create_station(args.group_id, &args.station_id, &args.name))?;
    // C3：同 id 重建时解除删除墓碑，否则 reconcile 会被墓碑挡住。
    scada.runtime.clear_removed(&s.station_id);
    scada.runtime.reconcile(&s.station_id);
    config_changed(scada);
    Ok(s)
}

pub fn update_station(scada: &Arc<ScadaState>, id: i64, name: String, group_id: i64) -> Result<(), String> {
    err(scada.db.update_station(id, &name, group_id))?;
    config_changed(scada);
    Ok(())
}

/// 按数据库行 id 启停子站。
pub fn set_station_enabled_by_id(scada: &Arc<ScadaState>, id: i64, enabled: bool) -> Result<(), String> {
    let st = err(scada.db.list_stations())?
        .into_iter()
        .find(|s| s.id == id)
        .ok_or("子站不存在")?;
    err(scada.db.set_station_enabled(id, enabled))?;
    scada.runtime.reconcile(&st.station_id);
    config_changed(scada);
    Ok(())
}

/// 按业务编码启停子站。
pub fn set_station_enabled(scada: &Arc<ScadaState>, station_id: &str, enabled: bool) -> Result<(), String> {
    let st = err(scada.db.list_stations())?
        .into_iter()
        .find(|s| s.station_id == station_id)
        .ok_or("子站不存在")?;
    err(scada.db.set_station_enabled(st.id, enabled))?;
    scada.runtime.reconcile(station_id);
    config_changed(scada);
    Ok(())
}

pub fn delete_station(scada: &Arc<ScadaState>, id: i64) -> Result<(), String> {
    let st = err(scada.db.list_stations())?
        .into_iter()
        .find(|s| s.id == id)
        .ok_or("子站不存在")?;
    scada.runtime.remove_station(&st.station_id);
    err(scada.db.delete_station(id))?;
    config_changed(scada);
    Ok(())
}

// ---------------------------------------------------------------------------
// 链路
// ---------------------------------------------------------------------------

pub fn list_links(scada: &Arc<ScadaState>, station_id: &str) -> Result<Vec<Link>, String> {
    err(scada.db.list_links(station_id))
}

/// 链路配置基本校验(协议/IP/端口)。
fn validate_link_args(args: &LinkArgs) -> Result<(), String> {
    if args.link_id.trim().is_empty() {
        return Err("链路编码不能为空".into());
    }
    // 与 scada_runtime 的协议分派保持一致(新增协议时两处同改)。
    const PROTOCOLS: [&str; 7] = [
        "iec104", "modbus_tcp", "modbus_udp", "modbus_rtu", "iec102", "iec102_ft12", "opcua",
    ];
    if !PROTOCOLS.contains(&args.protocol.as_str()) {
        return Err(format!(
            "不支持的链路协议: {} (可选: {})",
            args.protocol,
            PROTOCOLS.join(" / ")
        ));
    }
    if args.ip.trim().is_empty() {
        return Err("链路地址(IP/串口设备路径)不能为空".into());
    }
    // 串口(RTU / FT1.2)端口字段无意义; 网络协议端口必须 1..=65535。
    let is_serial = matches!(args.protocol.as_str(), "modbus_rtu" | "iec102_ft12")
        || args.ip.starts_with("/dev/")
        || args.ip.starts_with("COM")
        || args.ip.starts_with(r"\\.\");
    if !is_serial && args.port == 0 {
        return Err("端口不能为 0".into());
    }
    if args.protocol == "modbus_tcp" || args.protocol == "modbus_udp" {
        if !(1..=247).contains(&args.modbus_slave_id) {
            return Err(format!("Modbus 从站号须在 1..=247, 实际 {}", args.modbus_slave_id));
        }
    }
    if args.protocol == "modbus_rtu" {
        if !(5..=8).contains(&args.modbus_data_bits) {
            return Err(format!("Modbus RTU 数据位须在 5..=8, 实际 {}", args.modbus_data_bits));
        }
        if args.modbus_stop_bits != 1 && args.modbus_stop_bits != 2 {
            return Err(format!("Modbus RTU 停止位须为 1 或 2, 实际 {}", args.modbus_stop_bits));
        }
        if !matches!(args.modbus_parity.as_str(), "none" | "odd" | "even") {
            return Err(format!("Modbus RTU 校验须为 none/odd/even, 实际 {}", args.modbus_parity));
        }
    }
    Ok(())
}

pub fn create_link(scada: &Arc<ScadaState>, args: LinkArgs) -> Result<Link, String> {
    validate_link_args(&args)?;
    let l = err(scada.db.create_link(&args.to_link(0)))?;
    scada.runtime.reconcile(&args.station_id);
    config_changed(scada);
    Ok(l)
}

pub fn update_link(scada: &Arc<ScadaState>, args: LinkArgs, id: i64) -> Result<(), String> {
    validate_link_args(&args)?;
    let old = err(scada.db.get_link(id))?.ok_or("链路不存在")?;
    let new = args.to_link(id);
    err(scada.db.update_link(&new))?;
    scada.runtime.reconcile(&old.station_id);
    if new.station_id != old.station_id {
        scada.runtime.reconcile(&new.station_id);
    }
    config_changed(scada);
    Ok(())
}

pub fn delete_link(scada: &Arc<ScadaState>, id: i64) -> Result<(), String> {
    let old = err(scada.db.get_link(id))?.ok_or("链路不存在")?;
    err(scada.db.delete_link(id))?;
    scada.runtime.reconcile(&old.station_id);
    config_changed(scada);
    Ok(())
}

pub fn set_link_enabled(scada: &Arc<ScadaState>, id: i64, enabled: bool) -> Result<(), String> {
    let old = err(scada.db.get_link(id))?.ok_or("链路不存在")?;
    let mut l = old.clone();
    l.enabled = enabled;
    err(scada.db.update_link(&l))?;
    scada.runtime.reconcile(&old.station_id);
    config_changed(scada);
    Ok(())
}

// ---------------------------------------------------------------------------
// 测点
// ---------------------------------------------------------------------------

pub fn list_points(scada: &Arc<ScadaState>, station_id: &str) -> Result<Vec<Point>, String> {
    err(scada.db.list_points(station_id))
}

pub fn create_point(scada: &Arc<ScadaState>, args: PointArgs) -> Result<Point, String> {
    let p = err(scada.db.create_point(&args.to_point(0)))?;
    scada.runtime.reconcile(&args.station_id);
    config_changed(scada);
    Ok(p)
}

pub fn update_point(scada: &Arc<ScadaState>, args: PointArgs, id: i64) -> Result<(), String> {
    let p = args.to_point(id);
    err(scada.db.update_point(&p))?;
    scada.runtime.reconcile(&p.station_id);
    config_changed(scada);
    Ok(())
}

pub fn delete_point(scada: &Arc<ScadaState>, id: i64) -> Result<(), String> {
    for s in err(scada.db.list_stations())? {
        let pts = err(scada.db.list_points(&s.station_id))?;
        if pts.iter().any(|p| p.id == id) {
            err(scada.db.delete_point(id))?;
            scada.runtime.reconcile(&s.station_id);
            config_changed(scada);
            return Ok(());
        }
    }
    err(scada.db.delete_point(id))
}

/// 单次批量导入/创建测点条数上限(P1-16): 与导入文档一致(10 万点),
/// 防超大批量请求把导入事务/DB 写拖垮。
pub const MAX_POINTS_PER_IMPORT: usize = 100_000;

pub fn bulk_create_points(
    scada: &Arc<ScadaState>,
    args: Vec<PointArgs>,
) -> Result<(usize, usize), String> {
    if args.len() > MAX_POINTS_PER_IMPORT {
        return Err(format!(
            "批量创建测点数量({})超过上限 {MAX_POINTS_PER_IMPORT}",
            args.len()
        ));
    }
    let pts: Vec<Point> = args.iter().map(|a| a.to_point(0)).collect();
    let (added, skipped) = err(scada.db.bulk_create_points(&pts))?;
    if let Some(first) = args.first() {
        scada.runtime.reconcile(&first.station_id);
    }
    config_changed(scada);
    Ok((added, skipped))
}

// ---------------------------------------------------------------------------
// 协议参数 / SOE
// ---------------------------------------------------------------------------

pub fn get_params(scada: &Arc<ScadaState>, station_id: &str) -> Result<StationParams, String> {
    err(scada.db.get_params(station_id))
}

pub fn save_params(scada: &Arc<ScadaState>, p: StationParams) -> Result<(), String> {
    if !(1..=2).contains(&p.asdu_addr_len) {
        return Err("ASDU 地址长度必须为 1 或 2".into());
    }
    if !(1..=2).contains(&p.cot_len) {
        return Err("传送原因长度必须为 1 或 2".into());
    }
    if !(1..=3).contains(&p.ioa_len) {
        return Err("信息体地址长度必须为 1/2/3".into());
    }
    if !(1..=16383).contains(&p.k) {
        return Err("k 须在 1..=16383 之间(序号比较半窗口约束)".into());
    }
    if !(1..=16383).contains(&p.w) {
        return Err("w 须在 1..=16383 之间".into());
    }
    if p.norm_divisor != 32768 && p.norm_divisor != 32767 {
        return Err("归一化值换算分母只能是 32768(标准)或 32767".into());
    }
    if !(0..=255).contains(&p.iec102_record) {
        return Err("IEC102 记录地址须在 0..=255".into());
    }
    if !(0..=2).contains(&p.iec102_link_addr_size) {
        return Err("IEC102 链路地址宽度只能是 0(自动)/1/2".into());
    }
    // 只允许"最老周期"类读命令(104/108/112/116, 无对象区); 地址范围/指定过去周期/
    // 时间范围类还需要 First/Last 或 From/To 时标, 目前未在站点参数里暴露。
    if !matches!(p.iec102_read_type, 104 | 108 | 112 | 116) {
        return Err(format!(
            "IEC102 召唤读命令类型仅支持 104/108/112/116(最老周期类), 实际 {}",
            p.iec102_read_type
        ));
    }
    err(scada.db.upsert_params(&p))?;
    scada.runtime.reconcile(&p.station_id);
    config_changed(scada);
    Ok(())
}

pub fn query_soe(
    scada: &Arc<ScadaState>,
    station_id: Option<&str>,
    before_id: Option<i64>,
    limit: Option<usize>,
) -> Result<Vec<SoeRecord>, String> {
    err(scada.db.query_soe(station_id, before_id, limit.unwrap_or(200)))
}

// ---------------------------------------------------------------------------
// 运行时状态
// ---------------------------------------------------------------------------

/// 全站状态(聚合视图): 集群模式下本地仅含本节点拥有的子站,
/// 其余从对端拉取(local=1 原始视图,避免节点间递归聚合)。
pub fn all_status(scada: &Arc<ScadaState>) -> Vec<StationStatusDto> {
    let cm = scada.runtime.cluster.read().unwrap().clone();
    let cfg_enabled = cm.as_ref().map(|c| c.config().enabled).unwrap_or(false);
    let my_node = cm.as_ref().map(|c| c.config().node_id.clone());

    let mut out: Vec<StationStatusDto> = if cfg_enabled {
        // 只保留本节点拥有的子站(注册但已让出的不展示,由对端聚合补齐)。
        let owned: std::collections::HashSet<String> =
            cm.as_ref().map(|c| c.owned_stations()).unwrap_or_default();
        scada
            .runtime
            .all_status()
            .into_iter()
            .filter(|s| owned.contains(&s.station_id))
            .map(|mut s| {
                s.owner_node = my_node.clone();
                s
            })
            .collect()
    } else {
        scada.runtime.all_status()
    };

    if let Some(cm) = &cm {
        if cfg_enabled {
            let local_ids: std::collections::HashSet<String> =
                out.iter().map(|s| s.station_id.clone()).collect();
            for p in cm.report().peers.into_iter().filter(|p| p.healthy) {
                let remote_ids: Vec<String> = p
                    .owned_stations
                    .iter()
                    .filter(|sid| !local_ids.contains(*sid))
                    .cloned()
                    .collect();
                if remote_ids.is_empty() {
                    continue;
                }
                // local=1: 对端只回本地原始视图,不再聚合(防递归)。
                if let Ok(body) = cm.http_get(&p.url, "/api/status?local=1") {
                    if let Ok(mut list) = serde_json::from_str::<Vec<StationStatusDto>>(&body) {
                        for st in list.drain(..) {
                            if remote_ids.contains(&st.station_id) {
                                let mut st2 = st;
                                st2.owner_node = Some(p.node_id.clone());
                                out.push(st2);
                            }
                        }
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| a.station_id.cmp(&b.station_id));
    out
}

/// 本节点原始状态(集群节点间互拉用,不做聚合)。
pub fn all_status_local(scada: &Arc<ScadaState>) -> Vec<StationStatusDto> {
    scada.runtime.all_status()
}

/// 子站是否由本节点采集(集群未启用=是)。
fn station_is_local(scada: &Arc<ScadaState>, station_id: &str) -> bool {
    scada
        .runtime
        .cluster
        .read()
        .unwrap()
        .as_ref()
        .map(|c| c.owns(station_id))
        .unwrap_or(true)
}

pub fn station_detail(scada: &Arc<ScadaState>, station_id: &str) -> Result<StationDetailDto, String> {
    if station_is_local(scada, station_id) {
        return scada.runtime.station_detail(station_id);
    }
    // 集群代理: 转发到拥有者节点。
    if let Some(cm) = scada.runtime.cluster.read().unwrap().clone() {
        if let Some(peer) = cm.owner_peer_of(station_id) {
            let body = cm.http_get(&peer, &format!("/api/stations/{station_id}/detail"))?;
            return serde_json::from_str(&body).map_err(|e| format!("对端响应解析失败: {e}"));
        }
    }
    Err(format!("子站 {station_id} 未在运行"))
}

pub fn list_link_status(scada: &Arc<ScadaState>, station_id: &str) -> Result<Vec<LinkStatusDto>, String> {
    if !station_is_local(scada, station_id) {
        if let Some(cm) = scada.runtime.cluster.read().unwrap().clone() {
            if let Some(peer) = cm.owner_peer_of(station_id) {
                let body = cm.http_get(&peer, &format!("/api/stations/{station_id}/links/status"))?;
                return serde_json::from_str(&body).map_err(|e| format!("对端响应解析失败: {e}"));
            }
        }
        return Err("子站未在运行".into());
    }
    let stations = scada.runtime.stations.read().unwrap();
    let st = stations.get(station_id).ok_or("子站未在运行")?;
    let links = st.links.read().unwrap();
    let mut out = Vec::new();
    for (lid, lr) in links.iter() {
        let cfg = lr.cfg();
        out.push(LinkStatusDto {
            link_id: lid.clone(),
            name: cfg.name.clone(),
            role: cfg.role.clone(),
            priority: cfg.priority,
            enabled: cfg.enabled,
            state: lr.state().as_str().to_string(),
            detail: lr.detail(),
            stats: lr.stats(),
        });
    }
    out.sort_by(|a, b| b.priority.cmp(&a.priority).then(a.link_id.cmp(&b.link_id)));
    Ok(out)
}

pub fn link_logs(
    scada: &Arc<ScadaState>,
    station_id: &str,
    link_id: &str,
) -> Result<Vec<iec104sim_core::log_entry::LogEntry>, String> {
    let stations = scada.runtime.stations.read().unwrap();
    let st = stations.get(station_id).ok_or("子站未在运行")?;
    let links = st.links.read().unwrap();
    let lr = links.get(link_id).ok_or("链路不存在")?;
    Ok(lr.log.get_all_blocking())
}

// ---------------------------------------------------------------------------
// 运行时操作(活跃链路,异步)
// ---------------------------------------------------------------------------

/// P1-14: 运行控制(总召/对时/计数量/遥控)前置集群归属校验。
/// 本节点不拥有该子站时返回明确错误,阻止 HA 所有权让出窗口内双节点同时
/// 遥控同一 RTU(读类接口有代理;控制类操作不做代理,避免双控窗口扩大)。
fn ensure_local_control(scada: &Arc<ScadaState>, station_id: &str) -> Result<(), String> {
    if station_is_local(scada, station_id) {
        return Ok(());
    }
    let owner = scada
        .runtime
        .cluster
        .read()
        .unwrap()
        .clone()
        .and_then(|cm| cm.owner_peer_of(station_id));
    match owner {
        Some(peer) => Err(format!("子站 {station_id} 由对端节点 {peer} 采集,请在对端执行控制")),
        None => Err(format!("子站 {station_id} 不由本节点采集,拒绝控制")),
    }
}

pub async fn send_gi(scada: &Arc<ScadaState>, station_id: &str) -> Result<(), String> {
    ensure_local_control(scada, station_id)?;
    let st = scada
        .runtime
        .stations
        .read()
        .unwrap()
        .get(station_id)
        .cloned()
        .ok_or_else(|| format!("子站 {station_id} 未在运行"))?;
    let active = st.active_link.read().unwrap().clone().ok_or("无活跃链路")?;
    let lr = st.links.read().unwrap().get(&active).cloned().ok_or("活跃链路不存在")?;
    lr.send_gi().await
}

pub async fn send_clock_sync(scada: &Arc<ScadaState>, station_id: &str) -> Result<(), String> {
    ensure_local_control(scada, station_id)?;
    let st = scada
        .runtime
        .stations
        .read()
        .unwrap()
        .get(station_id)
        .cloned()
        .ok_or_else(|| format!("子站 {station_id} 未在运行"))?;
    let active = st.active_link.read().unwrap().clone().ok_or("无活跃链路")?;
    let lr = st.links.read().unwrap().get(&active).cloned().ok_or("活跃链路不存在")?;
    lr.send_clock_sync().await
}

pub async fn send_counter_read(scada: &Arc<ScadaState>, station_id: &str) -> Result<(), String> {
    ensure_local_control(scada, station_id)?;
    let st = scada
        .runtime
        .stations
        .read()
        .unwrap()
        .get(station_id)
        .cloned()
        .ok_or_else(|| format!("子站 {station_id} 未在运行"))?;
    let active = st.active_link.read().unwrap().clone().ok_or("无活跃链路")?;
    let lr = st.links.read().unwrap().get(&active).cloned().ok_or("活跃链路不存在")?;
    lr.send_counter_read().await
}

pub async fn send_control(scada: &Arc<ScadaState>, args: ControlArgs) -> Result<(), String> {
    ensure_local_control(scada, &args.station_id)?;
    let st = scada
        .runtime
        .stations
        .read()
        .unwrap()
        .get(&args.station_id)
        .cloned()
        .ok_or_else(|| format!("子站 {} 未在运行", args.station_id))?;
    // IOA 必须能放进该子站布局的 ioa_len 字节(1/2/3 → 255/65535/16777215);
    // 超界会被 3 字节截断成另一个测点 —— 遥控发错点比报错危险得多(参数取自运行时缓存, 不查库)。
    let ioa_len = st.params.read().unwrap().ioa_len.clamp(1, 3) as u32;
    let max_ioa = (1u32 << (8 * ioa_len)) - 1;
    if args.ioa > max_ioa {
        return Err(format!(
            "IOA {} 超出该子站信息体地址长度({} 字节, 最大 {})",
            args.ioa, ioa_len, max_ioa
        ));
    }
    let active = st.active_link.read().unwrap().clone().ok_or("无活跃链路")?;
    let lr = st.links.read().unwrap().get(&active).cloned().ok_or("活跃链路不存在")?;
    lr.send_control(&args.kind, args.ioa, args.value, args.select, args.qu).await
}

// ---------------------------------------------------------------------------
// InfluxDB
// ---------------------------------------------------------------------------

const INFLUX_SETTING_KEY: &str = "influx_config";

pub fn get_influx_config(scada: &Arc<ScadaState>) -> crate::scada_influx::InfluxConfig {
    let mut cfg = scada.runtime.influx.config();
    // 脱敏: 密码不回显;前端约定"密码留空=保持不变"。
    cfg.password = String::new();
    cfg
}

pub fn get_influx_stats(scada: &Arc<ScadaState>) -> crate::scada_influx::InfluxStats {
    scada.runtime.influx.stats()
}

pub fn save_influx_config(
    scada: &Arc<ScadaState>,
    mut cfg: crate::scada_influx::InfluxConfig,
) -> Result<(), String> {
    cfg.validate()?;
    // 密码留空 = 保持不变(脱敏回显后的正常保存路径)。
    if cfg.password.is_empty() {
        cfg.password = scada.runtime.influx.config().password;
    }
    let json = serde_json::to_string(&cfg).map_err(|e| e.to_string())?;
    err(scada.db.set_setting(INFLUX_SETTING_KEY, &json))?;
    scada.runtime.influx.update_config(cfg);
    // 存储连接配置为节点本地,不广播对端。
    Ok(())
}

pub fn test_influx(cfg: crate::scada_influx::InfluxConfig) -> Result<String, String> {
    crate::scada_influx::InfluxSink::test(&cfg)
}

// ---------------------------------------------------------------------------
// MQTT
// ---------------------------------------------------------------------------

const MQTT_SETTING_KEY: &str = "mqtt_config";

pub fn get_mqtt_config(scada: &Arc<ScadaState>) -> crate::scada_mqtt::MqttConfig {
    let mut cfg = scada.runtime.mqtt.config();
    // 脱敏: 密码不回显;前端约定"密码留空=保持不变"。
    cfg.password = String::new();
    cfg
}

pub fn get_mqtt_stats(scada: &Arc<ScadaState>) -> crate::scada_mqtt::MqttStats {
    scada.runtime.mqtt.stats()
}

pub fn save_mqtt_config(
    scada: &Arc<ScadaState>,
    mut cfg: crate::scada_mqtt::MqttConfig,
) -> Result<(), String> {
    cfg.validate()?;
    // 密码留空 = 保持不变(脱敏回显后的正常保存路径)。
    if cfg.password.is_empty() {
        cfg.password = scada.runtime.mqtt.config().password;
    }
    let json = serde_json::to_string(&cfg).map_err(|e| e.to_string())?;
    err(scada.db.set_setting(MQTT_SETTING_KEY, &json))?;
    scada.runtime.mqtt.update_config(cfg);
    Ok(())
}

pub fn test_mqtt(cfg: crate::scada_mqtt::MqttConfig) -> Result<String, String> {
    crate::scada_mqtt::MqttSink::test(&cfg)
}

// ---------------------------------------------------------------------------
// 集群
// ---------------------------------------------------------------------------

const CLUSTER_SETTING_KEY: &str = "cluster_config";

pub fn get_cluster_config(scada: &Arc<ScadaState>) -> crate::scada_cluster::ClusterConfig {
    crate::scada_cluster::load_cluster_config(&scada.db)
}

pub fn save_cluster_config(
    scada: &Arc<ScadaState>,
    cfg: crate::scada_cluster::ClusterConfig,
) -> Result<(), String> {
    cfg.validate()?;
    let json = serde_json::to_string(&cfg).map_err(|e| e.to_string())?;
    err(scada.db.set_setting(CLUSTER_SETTING_KEY, &json))?;
    // 热更新集群配置并即时评估。
    if let Some(cm) = scada.runtime.cluster.read().unwrap().clone() {
        cm.update_config(cfg);
    }
    Ok(())
}

pub fn get_config_dump(scada: &Arc<ScadaState>) -> Result<crate::scada_db::ConfigDump, String> {
    let mut dump = err(scada.db.export_config())?;
    // P1-18: 脱敏 —— dump 携带的存储配置(JSON 串)不回显明文口令;
    // 集群启用的推送同步(broadcast_config)仍走 export_config 原样加密传输。
    if let Some(raw) = &dump.influx_config {
        if let Ok(mut cfg) = serde_json::from_str::<crate::scada_influx::InfluxConfig>(raw) {
            cfg.password.clear();
            if let Ok(redacted) = serde_json::to_string(&cfg) {
                dump.influx_config = Some(redacted);
            }
        }
    }
    Ok(dump)
}

/// 应用对端同步来的配置(仅当 revision 更新)。
pub fn apply_config_sync(
    scada: &Arc<ScadaState>,
    dump: crate::scada_db::ConfigDump,
) -> Result<(), String> {
    let local = scada.db.config_revision();
    if dump.revision <= local {
        return Ok(()); // 旧版本忽略
    }
    // C2：check 与 import 在 DB 同锁内完成；并发到达时只有更高 revision 生效。
    let applied = err(scada.db.import_config_if_newer(&dump))?;
    if !applied {
        log::info!(
            "忽略集群配置同步: rev {} 已不高于本地 {}（并发更新已生效）",
            dump.revision, scada.db.config_revision()
        );
        return Ok(());
    }
    log::info!("应用集群配置同步: rev {} -> {}", local, dump.revision);
    if let Some(cm) = scada.runtime.cluster.read().unwrap().clone() {
        cm.push_event("config_synced", &format!("应用同步配置 rev {}", dump.revision));
    }
    // 全站 reconcile 应用新配置(集群门控决定是否拉起)；导入可能恢复了
    // 之前被删除的同 id 子站，先解除删除墓碑（C3）。
    scada.runtime.clear_removed_all();
    for s in err(scada.db.list_stations())? {
        scada.runtime.reconcile(&s.station_id);
    }
    Ok(())
}

pub fn cluster_report(scada: &Arc<ScadaState>) -> crate::scada_cluster::ClusterReport {
    scada
        .runtime
        .cluster
        .read()
        .unwrap()
        .as_ref()
        .map(|c| c.report())
        .unwrap_or_else(|| crate::scada_cluster::ClusterReport {
            enabled: false,
            mode: "active_standby".into(),
            node_id: String::new(),
            priority: 0,
            eligible: true,
            role: "standalone".into(),
            owned_stations: vec![],
            peers: vec![],
            events: vec![],
            config_rev: 0,
        })
}

// ---------------------------------------------------------------------------
// 点表 CSV 导入导出
// ---------------------------------------------------------------------------

/// 点表 CSV 模板(带 BOM)。列与导入格式一致,含三行示例。
pub fn points_csv_template() -> String {
    let mut out = String::from("\u{FEFF}");
    // 以 # 开头的注释行导入时自动跳过(可直接拿模板填)。
    out.push_str("# 点表模板 —— 列说明(以 # 开头的行导入时忽略,可保留)\n");
    out.push_str("# pointId     点号 = IOA(协议 3 字节上限 16777215),必填\n");
    out.push_str("# targetName  点名(任意文本,展示用)\n");
    out.push_str("# category    分类: YX遥信 / YC遥测 / SOE / KWH电度\n");
    out.push_str("# asduTypeId  ASDU 类型 ID(决定如何解读字节,必填): 1=单点遥信 3=双点遥信 2=单点SOE 4=双点SOE 13=短浮点遥测 9=归一化 11=标度化 15=电度 5=步位置\n");
    out.push_str("# unit        单位: 纯显示标签,不影响数值与存库\n");
    out.push_str("# scale       比例系数: 工程值 = 原始值 x scale + offset —— 影响存库(SOE/时序库存的都是工程值)\n");
    out.push_str("# offset      偏移量(见上)\n");
    out.push_str("# invert      取反: 仅 YX 单点生效,0<->1(设备位语义与现场相反时填 true)—— 影响存库\n");
    out.push_str("# 留空即不变换: scale/offset 为空 = 原样入库;invert 填 false\n");
    out.push_str("pointId,targetName,category,asduTypeId,unit,scale,offset,invert\n");
    out.push_str("1,断路器合位,YX,1,,, ,false\n");
    out.push_str("101,有功功率,YC,13,MW,1.0,0.0,false\n");
    out.push_str("201,正向有功电度,KWH,15,kWh,1.0,0.0,false\n");
    out
}

/// 点表导出 CSV(带 BOM,Excel 打开中文不乱码)。
/// 列: pointId,targetName,category,asduTypeId,unit,scale,offset,invert
pub fn export_points_csv(scada: &Arc<ScadaState>, station_id: &str) -> Result<String, String> {
    let pts = err(scada.db.list_points(station_id))?;
    let mut out = String::from("\u{FEFF}");
    out.push_str("pointId,targetName,category,asduTypeId,unit,scale,offset,invert\n");
    for p in pts {
        out.push_str(&format!(
            "{},{},{},{},{},{},{},{}\n",
            p.point_id,
            csv_escape(&p.target_name),
            csv_escape(&p.category),
            p.asdu_type_id,
            csv_escape(&p.unit),
            p.scale.map(|v| v.to_string()).unwrap_or_default(),
            p.offset.map(|v| v.to_string()).unwrap_or_default(),
            p.invert,
        ));
    }
    Ok(out)
}

/// 点表导入 CSV。列同导出;空分类默认 YC,类型ID默认 0(自动)。
/// 返回 (新增, 跳过)。
pub fn import_points_csv(
    scada: &Arc<ScadaState>,
    station_id: &str,
    csv_text: &str,
    replace: bool,
) -> Result<(usize, usize), String> {
    let mut rdr = csv::ReaderBuilder::new()
        .flexible(true)
        .has_headers(false) // 首行可能是表头,手动跳过(不计数)
        .trim(csv::Trim::All)
        .from_reader(csv_text.as_bytes());
    let mut args: Vec<PointArgs> = Vec::new();
    let mut bad = 0usize;
    for rec in rdr.records() {
        let rec = match rec {
            Ok(r) => r,
            Err(_) => {
                bad += 1;
                continue;
            }
        };
        // 空行与 # 注释行静默跳过,不计坏行。
        if rec.iter().all(|f| f.trim().is_empty()) {
            continue;
        }
        if rec[0].trim_start().starts_with('#') {
            continue;
        }
        if rec.len() < 4 {
            bad += 1;
            continue;
        }
        // 表头行(pointId 开头)静默跳过,不计坏行。
        if &rec[0] == "pointId" {
            continue;
        }
        let pid: i32 = match rec[0].parse() {
            Ok(v) => v,
            Err(_) => {
                bad += 1;
                continue;
            }
        };
        let cat = if rec[2].is_empty() { "YC" } else { &rec[2] };
        let type_id: i32 = rec[3].parse().unwrap_or(0);
        let scale: Option<f64> = rec.get(5).and_then(|s| s.parse().ok());
        let offset: Option<f64> = rec.get(6).and_then(|s| s.parse().ok());
        let invert = rec.get(7).is_some_and(|s| s == "true" || s == "1" || s == "是");
        args.push(PointArgs {
            station_id: station_id.to_string(),
            point_id: pid,
            target_name: rec[1].to_string(),
            category: cat.to_string(),
            asdu_type_id: type_id,
            unit: rec.get(4).map(|s| s.to_string()).unwrap_or_default(),
            scale,
            offset,
            invert,
            range_lo: None,
            range_hi: None,
            modbus_area: String::new(),
            modbus_data_type: String::new(),
            modbus_byte_order: "big".into(),
        });
    }
    if args.is_empty() {
        return Err(format!("未解析到有效行(坏行 {bad})"));
    }
    // P1-16: 条数上限(与文档一致)。0 行已在上方拒绝;超限直接报错,
    // 覆盖模式下绝不会「先清后导」超限数据导致点表被清空后失败。
    if args.len() > MAX_POINTS_PER_IMPORT {
        return Err(format!(
            "CSV 有效行数({})超过上限 {MAX_POINTS_PER_IMPORT}",
            args.len()
        ));
    }
    let (added, skipped) = if replace {
        // 覆盖导入: 先清后导(单事务)。
        let pts: Vec<Point> = args.iter().map(|a| a.to_point(0)).collect();
        err(scada.db.import_points_replace(station_id, &pts))?
    } else {
        bulk_create_points(scada, args)?
    };
    scada.runtime.reconcile(station_id);
    config_changed(scada);
    // 坏行计入跳过数,前端可感知。
    Ok((added, skipped + bad))
}

/// 清空某子站全部测点。
pub fn delete_station_points(scada: &Arc<ScadaState>, station_id: &str) -> Result<usize, String> {
    let n = err(scada.db.delete_station_points(station_id))?;
    scada.runtime.reconcile(station_id);
    config_changed(scada);
    Ok(n)
}

/// 服务端离线报文解析(复用 iec104sim-core::decode),输入 hex 串返回结构化帧。
pub fn parse_frame_hex(hex: &str) -> Result<iec104sim_core::decode::ParsedFrame, String> {
    let bytes = iec104sim_core::tools::parse_hex_string(hex)
        .map_err(|e| format!("hex 解析失败: {e}"))?;
    iec104sim_core::decode::parse_frame_full(&bytes)
}

/// CSV 字段转义(含逗号/引号/换行时加引号)。
/// P1-20: 以公式注入前缀(= + - @ TAB CR)开头的单元格前置单引号,
/// 防止导出后被 Excel 按公式执行。
fn csv_escape(s: &str) -> String {
    let dangerous = s
        .chars()
        .next()
        .is_some_and(|c| matches!(c, '=' | '+' | '-' | '@' | '\t' | '\r'));
    if s.contains(',') || s.contains('"') || s.contains('\n') {
        format!(
            "\"{}{}\"",
            if dangerous { "'" } else { "" },
            s.replace('"', "\"\"")
        )
    } else if dangerous {
        format!("'{}", s)
    } else {
        s.to_string()
    }
}

// ---------------------------------------------------------------------------
// 趋势曲线(InfluxDB 历史查询)
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrendPoint {
    pub time_ms: i64,
    pub value: f64,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrendSeries {
    pub point_id: i32,
    pub name: String,
    pub unit: String,
    pub category: String,
    pub points: Vec<TrendPoint>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrendQuery {
    pub station_id: String,
    pub point_ids: String, // 逗号分隔
    pub from_ms: i64,
    pub to_ms: i64,
}

/// InfluxQL 字符串字面量转义(单引号/反斜杠)。
fn iql_escape(v: &str) -> String {
    v.replace('\\', "\\\\").replace('\'', "\\'")
}

/// MetricsQL 标签值转义(引号/反斜杠)。
fn mql_escape(v: &str) -> String {
    v.replace('\\', "\\\\").replace('"', "\\\"")
}

/// 毫秒时长 → InfluxDB GROUP BY time 时长串(如 30s / 5m / 2h / 1d)。
fn influx_duration(ms: i64) -> String {
    if ms >= 86_400_000 && ms % 86_400_000 == 0 {
        format!("{}d", ms / 86_400_000)
    } else if ms >= 3_600_000 && ms % 3_600_000 == 0 {
        format!("{}h", ms / 3_600_000)
    } else if ms >= 60_000 && ms % 60_000 == 0 {
        format!("{}m", ms / 60_000)
    } else if ms >= 1000 && ms % 1000 == 0 {
        format!("{}s", ms / 1000)
    } else {
        format!("{}ms", ms.max(1))
    }
}

/// 查询测点历史趋势(从 InfluxDB)。
pub fn trend_query(scada: &Arc<ScadaState>, q: TrendQuery) -> Result<Vec<TrendSeries>, String> {
    // 集群代理: 非本节点拥有的子站转发到拥有者节点(各节点数据库可能独立)。
    let owned_here = scada
        .runtime
        .cluster
        .read()
        .unwrap()
        .as_ref()
        .map(|c| c.owns(&q.station_id))
        .unwrap_or(true);
    if !owned_here {
        if let Some(cm) = scada.runtime.cluster.read().unwrap().clone() {
            if let Some(peer) = cm.owner_peer_of(&q.station_id) {
                let qs = format!(
                    "stationId={}&pointIds={}&fromMs={}&toMs={}",
                    q.station_id, q.point_ids, q.from_ms, q.to_ms
                );
                let body = cm.http_get(&peer, &format!("/api/trend?{qs}"))?;
                return serde_json::from_str(&body).map_err(|e| format!("对端响应解析失败: {e}"));
            }
        }
        return Err(format!("子站 {} 无拥有节点在线", q.station_id));
    }
    let cfg = scada.runtime.influx.config();
    if !cfg.enabled {
        return Err("InfluxDB 未启用: 请先在「全局存储」配置并启用".into());
    }
    let ids: Vec<i32> = q
        .point_ids
        .split(',')
        .filter_map(|s| s.trim().parse().ok())
        .collect();
    if ids.is_empty() {
        return Err("未选择测点".into());
    }
    if q.to_ms <= q.from_ms {
        return Err("时间范围无效".into());
    }
    if ids.len() > 16 {
        return Err("最多同时查询 16 个测点".into());
    }
    // 注入防护: station_id 必须先存在于配置库(白名单),注入值到不了查询串。
    let station_exists = err(scada.db.list_stations())?
        .iter()
        .any(|st| st.station_id == q.station_id);
    if !station_exists {
        return Err(format!("子站 {} 不存在", q.station_id));
    }

    let pts = err(scada.db.list_points(&q.station_id))?;
    let agent = ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(10))
        .build();
    let span = q.to_ms - q.from_ms;
    // 目标每序列 ≤ 2000 点: 跨度超过 3000 秒时下采样。
    let downsample = span / 1000 > 3000;
    let step_ms = (span / 2000).max(1);
    let is_victoria = cfg.storage_type == "victoria";

    let mut out = Vec::with_capacity(ids.len());
    for pid in ids {
        let pt = pts
            .iter()
            .find(|p| p.point_id == pid)
            .ok_or_else(|| format!("测点 {pid} 未配置"))?;
        let measurement = crate::scada_influx::category_measurement(&pt.category);
        if is_victoria {
            // MetricsQL: metric 名 = measurement_field,tags → labels,db 参数 → db label。
            let metric = format!("{measurement}_value");
            let expr = format!(
                "{metric}{{db=\"{db}\",station_id=\"{sid}\",point_id=\"{pid}\"}}",
                db = mql_escape(&cfg.database),
                sid = mql_escape(&q.station_id),
            );
            let step_s = ((step_ms + 999) / 1000).max(1);
            let query_base = cfg.query_url.clone().unwrap_or_else(|| cfg.url.clone());
            let qpath = if cfg.vm_cluster {
                "/select/0/prometheus/api/v1/query_range"
            } else {
                "/api/v1/query_range"
            };
            let mut req = agent
                .get(&format!("{}{}", query_base.trim_end_matches('/'), qpath))
                .query("query", &expr)
                .query("start", &(q.from_ms / 1000).to_string())
                .query("end", &(q.to_ms / 1000).to_string())
                .query("step", &step_s.to_string());
            if let Some(auth) = cfg.auth_header() {
                req = req.set("Authorization", &auth);
            }
            let resp = req
                .call()
                .map_err(|e| format!("查询 VictoriaMetrics 失败: {e}"))?
                .into_string()
                .map_err(|e| e.to_string())?;
            let parsed: serde_json::Value = serde_json::from_str(&resp)
                .map_err(|e| format!("VictoriaMetrics 响应解析失败: {e}"))?;
            let mut points = Vec::new();
            if let Some(result) = parsed["data"]["result"][0].as_object() {
                if let Some(values) = result["values"].as_array() {
                    for row in values {
                        if let (Some(t), Some(v)) = (row[0].as_f64(), row[1].as_str()) {
                            if let Ok(vf) = v.parse::<f64>() {
                                points.push(TrendPoint { time_ms: (t * 1000.0) as i64, value: vf });
                            }
                        }
                    }
                }
            }
            out.push(TrendSeries {
                point_id: pid,
                name: pt.target_name.clone(),
                unit: pt.unit.clone(),
                category: pt.category.clone(),
                points,
            });
            continue;
        }
        let select = if downsample {
            format!(
                "SELECT MEAN(value) FROM \"{measurement}\" WHERE station_id='{sid}' AND point_id='{pid}' AND time >= {from}ms AND time <= {to}ms GROUP BY time({dur}) fill(none) tz('UTC')",
                sid = iql_escape(&q.station_id),
                from = q.from_ms,
                to = q.to_ms,
                dur = influx_duration(step_ms),
            )
        } else {
            format!(
                "SELECT value FROM \"{measurement}\" WHERE station_id='{sid}' AND point_id='{pid}' AND time >= {from}ms AND time <= {to}ms tz('UTC')",
                sid = iql_escape(&q.station_id),
                from = q.from_ms,
                to = q.to_ms,
            )
        };
        let mut req = agent
            .get(&format!("{}/query", cfg.url.trim_end_matches('/')))
            .query("db", &cfg.database)
            .query("epoch", "ms")
            .query("q", &select);
        if let Some(auth) = cfg.auth_header() {
            req = req.set("Authorization", &auth);
        }
        let resp = req
            .call()
            .map_err(|e| format!("查询 InfluxDB 失败: {e}"))?
            .into_string()
            .map_err(|e| e.to_string())?;
        let parsed: serde_json::Value =
            serde_json::from_str(&resp).map_err(|e| format!("InfluxDB 响应解析失败: {e}"))?;
        let mut points = Vec::new();
        if let Some(series) = parsed["results"][0]["series"][0].as_object() {
            if let Some(values) = series["values"].as_array() {
                for row in values {
                    if let (Some(t), Some(v)) = (row[0].as_i64(), row[1].as_f64()) {
                        points.push(TrendPoint { time_ms: t, value: v });
                    }
                }
            }
        }
        out.push(TrendSeries {
            point_id: pid,
            name: pt.target_name.clone(),
            unit: pt.unit.clone(),
            category: pt.category.clone(),
            points,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod csv_import_tests {
    use super::*;
    use crate::scada_db::Database;

    #[test]
    fn import_skips_comments_and_blank_lines() {
        let db = Arc::new(Database::open_in_memory().unwrap());
        let scada = ScadaState::new(db);
        scada.db.create_group("g", None).unwrap();
        scada.db.create_station(1, "RTU1", "站").unwrap();
        let csv = "\u{FEFF}# 注释行\n\npointId,targetName,category,asduTypeId,unit,scale,offset,invert\n7,开关,YX,1,,, ,true\n8,电压,YC,13,kV,0.1,2.0,false\n";
        let (ok, bad) = import_points_csv(&scada, "RTU1", csv, false).unwrap();
        assert_eq!((ok, bad), (2, 0), "注释/空行/表头应跳过,两条数据行入库");
        let pts = scada.db.list_points("RTU1").unwrap();
        assert_eq!(pts.len(), 2);
        let p7 = pts.iter().find(|p| p.point_id == 7).unwrap();
        assert!(p7.invert);
        let p8 = pts.iter().find(|p| p.point_id == 8).unwrap();
        assert_eq!(p8.scale, Some(0.1));
        assert_eq!(p8.offset, Some(2.0));
    }

    /// 并发佐证: 批量导入 1000 点放在 spawn_blocking(与 gatewayd REST 处理器一致)
    /// 里执行,当前 Tokio worker 仍能及时响应(不被同步 SQLite 事务循环阻塞)。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bulk_import_in_spawn_blocking_does_not_block_worker() {
        use std::time::{Duration, Instant};
        let db = Arc::new(Database::open_in_memory().unwrap());
        let scada = Arc::new(ScadaState::new(db));
        scada.db.create_group("g", None).unwrap();
        scada.db.create_station(1, "RTU1", "站").unwrap();
        let args: Vec<PointArgs> = (0..1000)
            .map(|i| PointArgs {
                station_id: "RTU1".into(),
                point_id: i,
                target_name: format!("P{i}"),
                category: "YC".into(),
                asdu_type_id: 13,
                unit: "".into(),
                scale: None,
                offset: None,
                invert: false,
                range_lo: None,
                range_hi: None,
                modbus_area: String::new(),
                modbus_data_type: String::new(),
                modbus_byte_order: "big".into(),
            })
            .collect();

        let sc = scada.clone();
        let started = Instant::now();
        // 模拟 gatewayd 的 spawn_blocking_result: 重写操作进阻塞线程池。
        let handle = tokio::task::spawn_blocking(move || bulk_create_points(&sc, args));

        // 当前 worker 立即能继续干活(若同步阻塞,这里会卡到导入结束)。
        tokio::time::sleep(Duration::from_millis(10)).await;
        let worker_free_elapsed = started.elapsed();

        let (added, _) = handle.await.unwrap().unwrap();
        assert_eq!(added, 1000);
        // 佐证: worker 在导入进行期间即可响应(远小于导入耗时的量级)。
        assert!(
            worker_free_elapsed < Duration::from_secs(1),
            "worker 被阻塞 {worker_free_elapsed:?}"
        );
    }

    /// P1-16: 批量创建/CSV 导入条数超过上限直接拒绝,不触碰 DB(覆盖模式
    /// 下绝不会先清后导超限数据导致点表被清空后失败)。
    #[test]
    fn bulk_import_rejects_over_limit() {        let db = Arc::new(Database::open_in_memory().unwrap());
        let scada = ScadaState::new(db);
        scada.db.create_group("g", None).unwrap();
        scada.db.create_station(1, "RTU1", "站").unwrap();
        let args: Vec<PointArgs> = (0..=MAX_POINTS_PER_IMPORT)
            .map(|i| PointArgs {
                station_id: "RTU1".into(),
                point_id: i as i32,
                target_name: format!("P{i}"),
                category: "YC".into(),
                asdu_type_id: 13,
                unit: "".into(),
                scale: None,
                offset: None,
                invert: false,
                range_lo: None,
                range_hi: None,
                modbus_area: String::new(),
                modbus_data_type: String::new(),
                modbus_byte_order: "big".into(),
            })
            .collect();
        let err = bulk_create_points(&scada, args).unwrap_err();
        assert!(err.contains("上限"), "应提示超过上限: {err}");
        assert_eq!(
            scada.db.list_points("RTU1").unwrap().len(),
            0,
            "超限请求不得写入任何测点"
        );

        // CSV 路径同一上限: 超限直接拒绝,不落入覆盖导入。
        let mut csv = String::new();
        for i in 0..=MAX_POINTS_PER_IMPORT {
            csv.push_str(&format!("{i},测点{i},YC,13\n"));
        }
        let err2 = import_points_csv(&scada, "RTU1", &csv, true).unwrap_err();
        assert!(err2.contains("上限"), "CSV 应提示超过上限: {err2}");
        assert_eq!(
            scada.db.list_points("RTU1").unwrap().len(),
            0,
            "超限 CSV 不得清空/写入点表"
        );
    }

    /// P1-20: 导出 CSV 的公式注入前缀(= + - @ TAB CR)被前置单引号中和。
    #[test]
    fn csv_escape_neutralizes_formula_injection() {
        for (input, expected) in [
            ("正常名称", "正常名称"),
            ("=SUM(A1)", "'=SUM(A1)"),
            ("+2+3", "'+2+3"),
            ("-1+2", "'-1+2"),
            ("@SUM(B2)", "'@SUM(B2)"),
            ("\tINDIRECT(...)", "'\tINDIRECT(...)"),
            ("\rEVIL", "'\rEVIL"),
            ("a,b", "\"a,b\""),
            ("=A1,B", "\"'=A1,B\""),
            ("\"x\"", "\"\"\"x\"\"\""),
        ] {
            assert_eq!(csv_escape(input), expected, "输入: {input:?}");
        }
    }
}

// ---------------------------------------------------------------------------
// P1-14: 运行控制集群归属校验
// ---------------------------------------------------------------------------

#[cfg(test)]
mod cluster_control_gating_tests {
    use super::*;
    use crate::scada_cluster::{ClusterConfig, ClusterManager};
    use crate::scada_db::Database;

    /// 集群启用但本节点非活跃(standby): 总召/遥控必须拒绝,不能双节点同控。
    #[tokio::test]
    async fn control_ops_reject_non_owned_station_in_cluster() {
        let db = Arc::new(Database::open_in_memory().unwrap());
        let scada = Arc::new(ScadaState::new(db.clone()));
        scada.db.create_group("g", None).unwrap();
        scada.db.create_station(1, "RTU1", "站").unwrap();

        // 集群启用、active_standby、本节点 role 非 active → RTU1 非本节点采集。
        let mut cfg = ClusterConfig::default();
        cfg.enabled = true;
        cfg.mode = "active_standby".into();
        let cm = ClusterManager::new(cfg, db, scada.runtime.clone(), String::new());
        assert!(!cm.owns("RTU1"), "standby 节点不应拥有 RTU1");
        *scada.runtime.cluster.write().unwrap() = Some(cm);

        for (name, res) in [
            ("send_gi", send_gi(&scada, "RTU1").await),
            ("send_clock_sync", send_clock_sync(&scada, "RTU1").await),
            ("send_counter_read", send_counter_read(&scada, "RTU1").await),
        ] {
            let err = res.unwrap_err();
            assert!(
                err.contains("不由本节点采集") || err.contains("由对端"),
                "{name} 应拒绝非本节点控制的子站,实际: {err}"
            );
        }
        let args = ControlArgs {
            station_id: "RTU1".into(),
            kind: "single".into(),
            ioa: 1,
            value: 0.0,
            select: false,
            qu: 0,
        };
        let err = send_control(&scada, args).await.unwrap_err();
        assert!(
            err.contains("不由本节点采集") || err.contains("由对端"),
            "send_control 应拒绝非本节点控制的子站,实际: {err}"
        );
    }

    /// 集群未启用(单机)时控制放行: 不出现归属拒绝,而是走到「无活跃链路」等运行时错误。
    #[tokio::test]
    async fn control_ops_allowed_when_cluster_disabled() {
        let db = Arc::new(Database::open_in_memory().unwrap());
        let scada = Arc::new(ScadaState::new(db.clone()));
        scada.db.create_group("g", None).unwrap();
        scada.db.create_station(1, "RTU1", "站").unwrap();

        // 不挂集群(默认 None)→ station_is_local 恒为 true,控制放行到运行层。
        let err = send_gi(&scada, "RTU1").await.unwrap_err();
        assert!(
            err.contains("未在运行") || err.contains("无活跃链路") || err.contains("活跃链路不存在"),
            "单机模式应放行到运行时错误,不得出现归属拒绝,实际: {err}"
        );
        assert!(!err.contains("不由本节点采集") && !err.contains("由对端"), "实际: {err}");
    }
}

// ---------------------------------------------------------------------------
// P1-18: config-dump 脱敏
// ---------------------------------------------------------------------------

#[cfg(test)]
mod config_dump_tests {
    use super::*;
    use crate::scada_db::Database;

    /// P1-18: config-dump 携带的存储配置不回显明文口令。
    #[test]
    fn config_dump_redacts_influx_password() {
        let db = Arc::new(Database::open_in_memory().unwrap());
        let scada = Arc::new(ScadaState::new(db.clone()));
        scada.db.create_group("g", None).unwrap();
        scada.db.create_station(1, "RTU1", "站").unwrap();
        // 同步存储开启、带明文口令的存储配置入库。
        let cfg = crate::scada_influx::InfluxConfig {
            storage_type: "influx".into(),
            enabled: true,
            url: "http://127.0.0.1:8086".into(),
            query_url: None,
            vm_cluster: false,
            database: "scada".into(),
            username: "root".into(),
            password: "super-secret-pw".into(),
            snapshot_interval_s: 60,
            sync_storage: true,
        };
        let raw = serde_json::to_string(&cfg).unwrap();
        db.set_setting("influx_config", &raw).unwrap();

        let dump = get_config_dump(&scada).unwrap();
        let redacted = dump.influx_config.expect("sync_storage 开启应携带 influx_config");
        assert!(
            !redacted.contains("super-secret-pw"),
            "dump 不得含明文口令: {redacted}"
        );
        let parsed: crate::scada_influx::InfluxConfig =
            serde_json::from_str(&redacted).unwrap();
        assert_eq!(parsed.password, "", "口令应被置空");
        assert_eq!(parsed.username, "root", "用户名等其余字段保留");
    }
}

#[cfg(test)]
mod link_validation_tests {
    use super::*;

    fn base_args() -> LinkArgs {
        LinkArgs {
            station_id: "S1".into(),
            link_id: "L1".into(),
            name: "主链路".into(),
            ip: "192.168.1.10".into(),
            port: 2404,
            common_addr: 1,
            role: "main".into(),
            priority: 1,
            enabled: true,
            use_tls: false,
            ca_file: String::new(),
            cert_file: String::new(),
            key_file: String::new(),
            accept_invalid_certs: false,
            accept_invalid_hostnames: false,
            tls_version: "auto".into(),
            protocol: "iec104".into(),
            modbus_slave_id: 1,
            modbus_baud: 9600,
            modbus_data_bits: 8,
            modbus_stop_bits: 1,
            modbus_parity: "none".into(),
        }
    }

    #[test]
    fn validate_link_args_rejects_bad_config() {
        assert!(validate_link_args(&base_args()).is_ok());

        let mut a = base_args();
        a.protocol = "bogus".into();
        assert!(validate_link_args(&a).is_err(), "未知协议应拒绝");

        let mut a = base_args();
        a.ip = "  ".into();
        assert!(validate_link_args(&a).is_err(), "空地址应拒绝");

        let mut a = base_args();
        a.port = 0;
        assert!(validate_link_args(&a).is_err(), "网络协议端口 0 应拒绝");

        // 串口 RTU 不要求端口
        let mut a = base_args();
        a.protocol = "modbus_rtu".into();
        a.ip = "/dev/ttyUSB0".into();
        a.port = 0;
        assert!(validate_link_args(&a).is_ok(), "串口链路端口无意义");

        let mut a = base_args();
        a.protocol = "modbus_tcp".into();
        a.modbus_slave_id = 248;
        assert!(validate_link_args(&a).is_err(), "Modbus 从站号越界应拒绝");

        let mut a = base_args();
        a.protocol = "modbus_rtu".into();
        a.ip = "/dev/ttyUSB0".into();
        a.modbus_data_bits = 9;
        assert!(validate_link_args(&a).is_err());
        a.modbus_data_bits = 8;
        a.modbus_stop_bits = 3;
        assert!(validate_link_args(&a).is_err());
        a.modbus_stop_bits = 1;
        a.modbus_parity = "mark".into();
        assert!(validate_link_args(&a).is_err());
    }
}

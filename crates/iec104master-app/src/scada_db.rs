//! SCADA 配置存储 (SQLite)。
//!
//! v2 数据模型:
//! - `stations.station_id` (TEXT 业务码) 作为全库外键,`stations.id` 仅为内部 rowid;
//! - 每条链路可独立启停 (`links.enabled`);
//! - 点表含分类/ASDU 类型/工程变换/量程;
//! - `station_params` 在创建子站时自动 seed 默认行;
//! - `soe_archive` 保存 SOE 事件归档(独立写线程见 scada_runtime)。

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;

#[derive(Debug, thiserror::Error)]
pub enum ScadaError {
    #[error("数据库错误: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("锁错误: {0}")]
    Lock(String),
    #[error("记录不存在: {0}")]
    NotFound(String),
    #[error("业务冲突: {0}")]
    Conflict(String),
}

impl From<std::sync::PoisonError<std::sync::MutexGuard<'_, Connection>>> for ScadaError {
    fn from(e: std::sync::PoisonError<std::sync::MutexGuard<'_, Connection>>) -> Self {
        ScadaError::Lock(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, ScadaError>;

// ---------------------------------------------------------------------------
// 实体
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Group {
    pub id: i64,
    pub name: String,
    pub parent_id: Option<i64>,
    pub sort_order: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Station {
    pub id: i64,
    pub station_id: String,
    pub group_id: i64,
    pub name: String,
    /// 是否随程序启动(持久化的期望运行态)。
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Link {
    pub id: i64,
    pub station_id: String,
    pub link_id: String,
    pub name: String,
    pub ip: String,
    pub port: u16,
    pub common_addr: u16,
    /// primary | backup | bypass
    pub role: String,
    pub priority: i32,
    pub enabled: bool,
    /// 链路协议(iec104 | iec102 | iec102_ft12 | modbus_tcp | modbus_rtu | modbus_udp | opcua)。
    /// `iec102` 是「102 ASDU 套 104 APCI」历史方言;`iec102_ft12` 是标准 FT1.2 链路层。
    pub protocol: String,
    // TLS
    pub use_tls: bool,
    pub ca_file: String,
    pub cert_file: String,
    pub key_file: String,
    pub accept_invalid_certs: bool,
    /// 接受与主机名不匹配的证书(现场证书 CN/SAN 为设备序列号时开启)。
    pub accept_invalid_hostnames: bool,
    pub tls_version: String,
    // Modbus 参数
    /// Modbus 从站号(unit id)。
    pub modbus_slave_id: i32,
    /// Modbus RTU 串口波特率。
    pub modbus_baud: i32,
    /// Modbus RTU 数据位(5..8)。
    pub modbus_data_bits: i32,
    /// Modbus RTU 停止位(1/2)。
    pub modbus_stop_bits: i32,
    /// Modbus RTU 校验(none/odd/even)。
    pub modbus_parity: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Point {
    pub id: i64,
    pub station_id: String,
    pub point_id: i32,
    pub target_name: String,
    /// YX | YC | SOE | KWH
    pub category: String,
    /// IEC104 类型标识 (如 1=M_SP_NA_1, 13=M_ME_NC_1)。0 = 自动匹配。
    pub asdu_type_id: i32,
    pub unit: String,
    pub scale: Option<f64>,
    pub offset: Option<f64>,
    pub invert: bool,
    pub range_lo: Option<f64>,
    pub range_hi: Option<f64>,
    /// Modbus 区(coil/discrete/input_reg/holding_reg),空=非 Modbus。
    pub modbus_area: String,
    /// Modbus 数据类型(u16/i16/u32/i32/f32 等),空=非 Modbus。
    pub modbus_data_type: String,
    /// Modbus 字节序(big/little/word_swap),默认 big。
    pub modbus_byte_order: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StationParams {
    pub station_id: String,
    pub asdu_addr_len: i32,
    pub cot_len: i32,
    pub ioa_len: i32,
    pub t0: i32,
    pub t1: i32,
    pub t2: i32,
    pub t3: i32,
    pub k: i32,
    pub w: i32,
    /// 总召/计数量召唤是否携带 IOA=0（2026-12 审计 IEC104-01）：
    /// **1 = 标准帧（携带 IOA=0，默认）**；0 = 省略 IOA（仅个别非标方言，
    /// 标准从站/lib60870 会拒绝无 IOA 的总召帧甚至断链）。
    pub gi_ioa: i32,
    pub gi_interval: i32,
    pub counter_interval: i32,
    pub clock_sync_interval: i32,
    /// 归一化值(NVA)换算分母: 32768(标准, 默认) 或 32767(部分厂商把 0x7FFF 当 +1.0)。
    #[serde(default = "default_norm_divisor")]
    pub norm_divisor: i32,
    /// IEC102(FT1.2) 召唤用的记录地址: 1=结算周期起(默认)/11..13 积分周期/21..23 日/
    /// 31..33 月/41..43 年/50..55 单点。
    #[serde(default = "default_iec102_record")]
    pub iec102_record: i32,
    /// IEC102(FT1.2) 链路地址宽度: 0=自动(地址≤255 用 1 字节, 否则 2)/1/2。
    #[serde(default)]
    pub iec102_link_addr_size: i32,
    /// IEC102(FT1.2) 召唤读命令类型: 104=最老周期(默认), 105=最老周期+地址范围,
    /// 106=指定过去周期, 120..123=时间范围。
    #[serde(default = "default_iec102_read_type")]
    pub iec102_read_type: i32,
    /// STARTDT 兼容（2026-12 审计）：0 = 标准（发 STARTDT ACT 后等待 CON，最长 t1；
    /// 不回应 STARTDT 的从站会在 GI/遥控时报超时）；1 = 兼容不响应 STARTDT 的非标 RTU
    /// （跳过 STARTDT CON 等待，仍发送 STARTDT ACT；其余流控/序号不变）。默认 0。
    #[serde(default)]
    pub startdt_compat: i32,
}

fn default_norm_divisor() -> i32 { 32768 }
fn default_iec102_record() -> i32 { 1 }
fn default_iec102_read_type() -> i32 { 104 }

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SoeRecord {
    pub id: i64,
    pub station_id: String,
    /// ISO8601 UTC
    pub ts: String,
    pub point_id: i32,
    pub target_name: String,
    /// 信号分类(YX/SOE/KWH/YC),同号段 YX/YC 变位事件据此区分。
    #[serde(default)]
    pub category: String,
    pub old_value: String,
    pub new_value: String,
    pub quality: String,
    pub source_link: String,
    /// 链路协议(iec104 | iec102 | iec102_ft12 | modbus_tcp | modbus_rtu | modbus_udp | opcua)。
    pub protocol: String,
}

// ---------------------------------------------------------------------------
// 数据库
// ---------------------------------------------------------------------------

const SCHEMA_VERSION: i32 = 15;

/// 探测表是否存在(P1-30: 迁移幂等 —— 表可能因历史崩溃残留缺失,
/// 相关索引/重建逻辑按存在性跳过,避免 no such table 中断迁移)。
fn table_exists(conn: &rusqlite::Connection, name: &str) -> Result<bool> {
    let n: i64 = conn.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
        params![name],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

pub struct Database {
    pub conn: Mutex<Connection>,
}

impl Database {
    pub fn open(path: PathBuf) -> Result<Self> {
        let conn = Connection::open(&path)?;
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; PRAGMA busy_timeout=5000;")?;
        let db = Database { conn: Mutex::new(conn) };
        db.migrate()?;
        Ok(db)
    }

    /// 测试用:打开内存库。
    #[cfg(test)]
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch("PRAGMA foreign_keys=ON; PRAGMA busy_timeout=5000;")?;
        let db = Database { conn: Mutex::new(conn) };
        db.migrate()?;
        Ok(db)
    }

    fn migrate(&self) -> Result<()> {
        let mut conn = self.conn.lock()?;
        let ver: i32 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if ver >= SCHEMA_VERSION {
            return Ok(());
        }
        // P1-30: 每个版本段用独立事务包裹(execute_batch 改 transaction.execute_batch)。
        // 段内任一步失败整体回滚(含 user_version),迁移中途崩溃后可安全重跑;
        // v6→v7 的 DROP points + RENAME 之间崩溃不再残留不可重入中间态。
        if ver < 2 {
            let tx = conn.transaction()?;
            // 预发布阶段:旧版 schema 直接重建(无生产数据)。
            tx.execute_batch(
                r#"
                DROP TABLE IF EXISTS soe_archive;
                DROP TABLE IF EXISTS station_params;
                DROP TABLE IF EXISTS points;
                DROP TABLE IF EXISTS links;
                DROP TABLE IF EXISTS stations;
                DROP TABLE IF EXISTS groups;
                DROP TABLE IF EXISTS app_settings;

                CREATE TABLE groups (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    name TEXT NOT NULL,
                    parent_id INTEGER,
                    sort_order INTEGER DEFAULT 0
                );
                CREATE TABLE stations (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    station_id TEXT NOT NULL UNIQUE,
                    group_id INTEGER NOT NULL,
                    name TEXT NOT NULL DEFAULT '',
                    enabled INTEGER NOT NULL DEFAULT 1,
                    FOREIGN KEY (group_id) REFERENCES groups(id) ON DELETE CASCADE
                );
                CREATE TABLE links (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    station_id TEXT NOT NULL,
                    link_id TEXT NOT NULL,
                    name TEXT NOT NULL DEFAULT '',
                    ip TEXT NOT NULL DEFAULT '127.0.0.1',
                    port INTEGER NOT NULL DEFAULT 2404,
                    common_addr INTEGER NOT NULL DEFAULT 1,
                    role TEXT NOT NULL DEFAULT 'primary',
                    priority INTEGER NOT NULL DEFAULT 100,
                    enabled INTEGER NOT NULL DEFAULT 1,
                    use_tls INTEGER NOT NULL DEFAULT 0,
                    ca_file TEXT NOT NULL DEFAULT '',
                    cert_file TEXT NOT NULL DEFAULT '',
                    key_file TEXT NOT NULL DEFAULT '',
                    accept_invalid_certs INTEGER NOT NULL DEFAULT 0,
                    accept_invalid_hostnames INTEGER NOT NULL DEFAULT 0,
                    tls_version TEXT NOT NULL DEFAULT 'auto',
                    UNIQUE(station_id, link_id),
                    FOREIGN KEY (station_id) REFERENCES stations(station_id) ON DELETE CASCADE
                );
                CREATE TABLE points (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    station_id TEXT NOT NULL,
                    point_id INTEGER NOT NULL,
                    target_name TEXT NOT NULL DEFAULT '',
                    category TEXT NOT NULL DEFAULT 'YC',
                    asdu_type_id INTEGER NOT NULL DEFAULT 0,
                    unit TEXT NOT NULL DEFAULT '',
                    scale REAL,
                    offset REAL,
                    invert INTEGER NOT NULL DEFAULT 0,
                    range_lo REAL,
                    range_hi REAL,
                    UNIQUE(station_id, point_id, category),
                    FOREIGN KEY (station_id) REFERENCES stations(station_id) ON DELETE CASCADE
                );
                CREATE TABLE station_params (
                    station_id TEXT PRIMARY KEY,
                    asdu_addr_len INTEGER NOT NULL DEFAULT 2,
                    cot_len INTEGER NOT NULL DEFAULT 2,
                    ioa_len INTEGER NOT NULL DEFAULT 3,
                    t0 INTEGER NOT NULL DEFAULT 30,
                    t1 INTEGER NOT NULL DEFAULT 15,
                    t2 INTEGER NOT NULL DEFAULT 10,
                    t3 INTEGER NOT NULL DEFAULT 20,
                    k INTEGER NOT NULL DEFAULT 12,
                    w INTEGER NOT NULL DEFAULT 8,
                    gi_ioa INTEGER NOT NULL DEFAULT 1,
                    startdt_compat INTEGER NOT NULL DEFAULT 0,
                    gi_interval INTEGER NOT NULL DEFAULT 0,
                    counter_interval INTEGER NOT NULL DEFAULT 0,
                    clock_sync_interval INTEGER NOT NULL DEFAULT 0,
                    FOREIGN KEY (station_id) REFERENCES stations(station_id) ON DELETE CASCADE
                );
                CREATE TABLE soe_archive (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    station_id TEXT NOT NULL,
                    ts TEXT NOT NULL,
                    point_id INTEGER NOT NULL,
                    target_name TEXT NOT NULL DEFAULT '',
                    old_value TEXT NOT NULL DEFAULT '',
                    new_value TEXT NOT NULL DEFAULT '',
                    quality TEXT NOT NULL DEFAULT '',
                    source_link TEXT NOT NULL DEFAULT ''
                );
                "#,
            )?;
            tx.commit()?;
        }
        // v2 → v5: 应用设置表(InfluxDB 配置等)+ 用户表(登录鉴权)。
        {
            let tx = conn.transaction()?;
            tx.execute_batch(
                r#"
                CREATE TABLE IF NOT EXISTS app_settings (
                    key TEXT PRIMARY KEY,
                    value TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS users (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    username TEXT NOT NULL UNIQUE,
                    password_hash TEXT NOT NULL,
                    created_at TEXT NOT NULL
                );
                "#,
            )?;
            // P1-30: 索引按表存在性创建 —— 历史崩溃残留(如 v6→v7 中途
            // DROP 了 points)下重跑迁移,不得因 no such table 中断。
            if table_exists(&tx, "soe_archive")? {
                tx.execute_batch(
                    "CREATE INDEX IF NOT EXISTS idx_soe_station_ts ON soe_archive(station_id, ts DESC);",
                )?;
            }
            if table_exists(&tx, "points")? {
                tx.execute_batch(
                    "CREATE INDEX IF NOT EXISTS idx_points_station ON points(station_id);",
                )?;
            }
            tx.execute_batch("PRAGMA user_version = 5;")?;
            tx.commit()?;
        }
        // v5 → v6: links.accept_invalid_hostnames 补列(H5,已有库)。
        {
            let tx = conn.transaction()?;
            let mut has_col = false;
            let mut stmt = tx.prepare("PRAGMA table_info(links)")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
            for name in rows.flatten() {
                if name == "accept_invalid_hostnames" {
                    has_col = true;
                }
            }
            if !has_col {
                tx.execute_batch(
                    "ALTER TABLE links ADD COLUMN accept_invalid_hostnames INTEGER NOT NULL DEFAULT 0;",
                )?;
            }
            drop(stmt);
            tx.execute_batch("PRAGMA user_version = 6;")?;
            tx.commit()?;
        }
        // v6 → v7: 点表唯一约束由 (station_id, point_id) 放宽为
        // (station_id, point_id, category),支持 YX/YC 同号段(牟平现场)。
        // SQLite 无法 ALTER 唯一约束,需重建 points 表。
        // P1-30: 整体包事务(DROP points 与 RENAME 之间崩溃自动回滚,不再残留
        // 「points 已删、points_new 有数据、user_version 仍 6」的不可重入中间态);
        // 执行前探测表存在性,兜底恢复旧版崩溃留下的历史残留(与 v7→v8 幂等模式一致)。
        {
            let tx = conn.transaction()?;
            let points_exists = table_exists(&tx, "points")?;
            let points_new_exists = table_exists(&tx, "points_new")?;
            if !points_exists {
                // 旧版崩溃残留: points 已被 DROP。points_new 有数据 → 恢复为 points;
                // 两表皆无(异常空库)→ 重建空表保底。
                if points_new_exists {
                    tx.execute_batch("ALTER TABLE points_new RENAME TO points;")?;
                } else {
                    tx.execute_batch(
                        "CREATE TABLE points (
                            id INTEGER PRIMARY KEY AUTOINCREMENT,
                            station_id TEXT NOT NULL,
                            point_id INTEGER NOT NULL,
                            target_name TEXT NOT NULL DEFAULT '',
                            category TEXT NOT NULL DEFAULT 'YC',
                            asdu_type_id INTEGER NOT NULL DEFAULT 0,
                            unit TEXT NOT NULL DEFAULT '',
                            scale REAL,
                            offset REAL,
                            invert INTEGER NOT NULL DEFAULT 0,
                            range_lo REAL,
                            range_hi REAL,
                            UNIQUE(station_id, point_id, category),
                            FOREIGN KEY (station_id) REFERENCES stations(station_id) ON DELETE CASCADE
                        );",
                    )?;
                }
                tx.execute_batch(
                    "CREATE INDEX IF NOT EXISTS idx_points_station ON points(station_id);",
                )?;
                tx.execute_batch("PRAGMA user_version = 7;")?;
                tx.commit()?;
            } else {
                tx.execute_batch(
                    r#"
                    DROP TABLE IF EXISTS points_new;
                    CREATE TABLE points_new (
                        id INTEGER PRIMARY KEY AUTOINCREMENT,
                        station_id TEXT NOT NULL,
                        point_id INTEGER NOT NULL,
                        target_name TEXT NOT NULL DEFAULT '',
                        category TEXT NOT NULL DEFAULT 'YC',
                        asdu_type_id INTEGER NOT NULL DEFAULT 0,
                        unit TEXT NOT NULL DEFAULT '',
                        scale REAL,
                        offset REAL,
                        invert INTEGER NOT NULL DEFAULT 0,
                        range_lo REAL,
                        range_hi REAL,
                        UNIQUE(station_id, point_id, category),
                        FOREIGN KEY (station_id) REFERENCES stations(station_id) ON DELETE CASCADE
                    );
                    INSERT INTO points_new
                        SELECT id, station_id, point_id, target_name, category, asdu_type_id,
                               unit, scale, offset, invert, range_lo, range_hi FROM points;
                    DROP TABLE points;
                    ALTER TABLE points_new RENAME TO points;
                    CREATE INDEX IF NOT EXISTS idx_points_station ON points(station_id);
                    "#,
                )?;
                tx.execute_batch("PRAGMA user_version = 7;")?;
                tx.commit()?;
            }
        }
        // v7 → v8: soe_archive 增加 category 列 —— 同号段 YX/YC 变位事件按
        // point_id 无法区分信号族,归档/查询时带上分类避免歧义。
        // 幂等: 若迁移中途崩溃(ALTER 成功但 user_version 未落盘),重跑时
        // 先探测列是否存在,已存在则跳过 ALTER,避免 duplicate column 报错。
        {
            let tx = conn.transaction()?;
            let mut has_col = false;
            let mut stmt = tx.prepare("PRAGMA table_info(soe_archive)")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
            for name in rows.flatten() {
                if name == "category" {
                    has_col = true;
                }
            }
            if !has_col {
                tx.execute_batch(
                    "ALTER TABLE soe_archive ADD COLUMN category TEXT NOT NULL DEFAULT '';",
                )?;
            }
            drop(stmt);
            tx.execute_batch("PRAGMA user_version = 8;")?;
            tx.commit()?;
        }
        // v8 → v9: links 增加 protocol 列 —— 多协议支持打底(Modbus/IEC102)。
        // 幂等: 探测列是否存在,已存在则跳过 ALTER(迁移中途崩溃可重跑)。
        {
            let tx = conn.transaction()?;
            let mut has_col = false;
            let mut stmt = tx.prepare("PRAGMA table_info(links)")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
            for name in rows.flatten() {
                if name == "protocol" {
                    has_col = true;
                }
            }
            if !has_col {
                tx.execute_batch(
                    "ALTER TABLE links ADD COLUMN protocol TEXT NOT NULL DEFAULT 'iec104';",
                )?;
            }
            drop(stmt);
            tx.execute_batch("PRAGMA user_version = 9;")?;
            tx.commit()?;
        }
        // v9 → v10: points 增加 Modbus 点表三列(area/数据类型/字节序)。
        // 幂等: 逐列探测,已存在则跳过 ALTER。
        {
            let tx = conn.transaction()?;
            let cols = [
                ("modbus_area", "TEXT NOT NULL DEFAULT ''"),
                ("modbus_data_type", "TEXT NOT NULL DEFAULT ''"),
                ("modbus_byte_order", "TEXT NOT NULL DEFAULT 'big'"),
            ];
            for (name, ddl) in cols {
                let mut has_col = false;
                let mut stmt = tx.prepare("PRAGMA table_info(points)")?;
                let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
                for n in rows.flatten() {
                    if n == name {
                        has_col = true;
                    }
                }
                if !has_col {
                    tx.execute_batch(&format!(
                        "ALTER TABLE points ADD COLUMN {name} {ddl};",
                    ))?;
                }
            }
            tx.execute_batch("PRAGMA user_version = 10;")?;
            tx.commit()?;
        }
        // v10 → v11: links 增加 Modbus 串口/从站参数五列。
        // 幂等: 逐列探测,已存在则跳过 ALTER。
        {
            let tx = conn.transaction()?;
            let cols = [
                ("modbus_slave_id", "INTEGER NOT NULL DEFAULT 1"),
                ("modbus_baud", "INTEGER NOT NULL DEFAULT 9600"),
                ("modbus_data_bits", "INTEGER NOT NULL DEFAULT 8"),
                ("modbus_stop_bits", "INTEGER NOT NULL DEFAULT 1"),
                ("modbus_parity", "TEXT NOT NULL DEFAULT 'none'"),
            ];
            for (name, ddl) in cols {
                let mut has_col = false;
                let mut stmt = tx.prepare("PRAGMA table_info(links)")?;
                let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
                for n in rows.flatten() {
                    if n == name {
                        has_col = true;
                    }
                }
                if !has_col {
                    tx.execute_batch(&format!(
                        "ALTER TABLE links ADD COLUMN {name} {ddl};",
                    ))?;
                }
            }
            tx.execute_batch("PRAGMA user_version = 11;")?;
            tx.commit()?;
        }
        // v11 → v12: soe_archive 增加 protocol 列 —— SOE 事件带上溯源协议
        // (与 EngineeredPoint.protocol 对齐,soe_line 写出 protocol tag)。
        // 幂等: 探测列是否存在,已存在则跳过 ALTER(迁移中途崩溃可重跑)。
        {
            let tx = conn.transaction()?;
            let mut has_col = false;
            let mut stmt = tx.prepare("PRAGMA table_info(soe_archive)")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
            for name in rows.flatten() {
                if name == "protocol" {
                    has_col = true;
                }
            }
            if !has_col {
                tx.execute_batch(
                    "ALTER TABLE soe_archive ADD COLUMN protocol TEXT NOT NULL DEFAULT '';",
                )?;
            }
            drop(stmt);
            tx.execute_batch("PRAGMA user_version = 12;")?;
            tx.commit()?;
        }
        // v12 → v13: station_params 增加 norm_divisor(归一化值换算分母, 默认 32768 标准)。
        // 幂等: 探测列是否存在, 已存在则跳过 ALTER。
        {
            let tx = conn.transaction()?;
            let mut has_col = false;
            let mut stmt = tx.prepare("PRAGMA table_info(station_params)")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
            for name in rows.flatten() {
                if name == "norm_divisor" {
                    has_col = true;
                }
            }
            drop(stmt);
            if !has_col {
                tx.execute_batch(
                    "ALTER TABLE station_params ADD COLUMN norm_divisor INTEGER NOT NULL DEFAULT 32768;",
                )?;
            }
            tx.execute_batch("PRAGMA user_version = 13;")?;
            tx.commit()?;
        }
        // v13 → v14: station_params 增加 IEC102(FT1.2) 三项配置(记录地址/链路地址宽度/读命令类型)。
        {
            let tx = conn.transaction()?;
            let mut have: std::collections::HashSet<String> = std::collections::HashSet::new();
            let mut stmt = tx.prepare("PRAGMA table_info(station_params)")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
            for name in rows.flatten() {
                have.insert(name);
            }
            drop(stmt);
            if !have.contains("iec102_record") {
                tx.execute_batch(
                    "ALTER TABLE station_params ADD COLUMN iec102_record INTEGER NOT NULL DEFAULT 1;",
                )?;
            }
            if !have.contains("iec102_link_addr_size") {
                tx.execute_batch(
                    "ALTER TABLE station_params ADD COLUMN iec102_link_addr_size INTEGER NOT NULL DEFAULT 0;",
                )?;
            }
            if !have.contains("iec102_read_type") {
                tx.execute_batch(
                    "ALTER TABLE station_params ADD COLUMN iec102_read_type INTEGER NOT NULL DEFAULT 104;",
                )?;
            }
            tx.execute_batch("PRAGMA user_version = 14;")?;
            tx.commit()?;
        }
        // v14 → v15（2026-12 审计 IEC104-01）：旧默认 gi_ioa=0 实际发送“无 IOA 的非标
        // 总召帧”，标准从站（lib60870 等）会拒绝/断链；迁移为默认 1（标准 IOA=0）。
        // 若现场确为省略 IOA 的非标方言，请在参数页把“总召 IOA”改回 0。
        {
            let tx = conn.transaction()?;
            // 幂等：先补 startdt_compat 列（旧库 v14 无此列；新库建表已含）。
            let mut have_startdt = false;
            {
                let mut stmt = tx.prepare("PRAGMA table_info(station_params)")?;
                let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
                for name in rows.flatten() {
                    if name == "startdt_compat" { have_startdt = true; }
                }
            }
            if !have_startdt {
                tx.execute_batch(
                    "ALTER TABLE station_params ADD COLUMN startdt_compat INTEGER NOT NULL DEFAULT 0;",
                )?;
            }
            tx.execute_batch("UPDATE station_params SET gi_ioa = 1 WHERE gi_ioa = 0;")?;
            tx.execute_batch("PRAGMA user_version = 15;")?;
            tx.commit()?;
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // 应用设置(键值)
    // -----------------------------------------------------------------------

    pub fn get_setting(&self, key: &str) -> Result<Option<String>> {
        let conn = self.conn.lock()?;
        conn.query_row(
            "SELECT value FROM app_settings WHERE key=?1",
            params![key],
            |r| r.get(0),
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.conn.lock()?.execute(
            "INSERT INTO app_settings (key, value) VALUES (?1, ?2) \
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // 单位
    // -----------------------------------------------------------------------

    pub fn list_groups(&self) -> Result<Vec<Group>> {
        let conn = self.conn.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, name, parent_id, sort_order FROM groups ORDER BY sort_order, id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(Group {
                id: row.get(0)?,
                name: row.get(1)?,
                parent_id: row.get(2)?,
                sort_order: row.get(3)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn create_group(&self, name: &str, parent_id: Option<i64>) -> Result<Group> {
        let conn = self.conn.lock()?;
        conn.execute(
            "INSERT INTO groups (name, parent_id) VALUES (?1, ?2)",
            params![name, parent_id],
        )?;
        let id = conn.last_insert_rowid();
        Ok(Group { id, name: name.to_string(), parent_id, sort_order: 0 })
    }

    pub fn rename_group(&self, id: i64, name: &str) -> Result<()> {
        let n = self.conn.lock()?.execute(
            "UPDATE groups SET name=?1 WHERE id=?2",
            params![name, id],
        )?;
        if n == 0 { return Err(ScadaError::NotFound(format!("单位 {id}"))); }
        Ok(())
    }

    pub fn move_group(&self, id: i64, parent_id: Option<i64>) -> Result<()> {
        // 禁止把自己挂到自己/自己的子孙下,否则树环。
        let mut cur = parent_id;
        while let Some(p) = cur {
            if p == id { return Err(ScadaError::Conflict("不能移动到自身或子孙单位下".into())); }
            let conn = self.conn.lock()?;
            cur = conn
                .query_row("SELECT parent_id FROM groups WHERE id=?1", params![p], |r| r.get(0))
                .optional()?
                .flatten();
        }
        let n = self.conn.lock()?.execute(
            "UPDATE groups SET parent_id=?1 WHERE id=?2",
            params![parent_id, id],
        )?;
        if n == 0 { return Err(ScadaError::NotFound(format!("单位 {id}"))); }
        Ok(())
    }

    pub fn delete_group(&self, id: i64) -> Result<()> {
        // 子单位上移一级,再删(级联删除其子站)。
        let conn = self.conn.lock()?;
        let parent: Option<i64> = conn
            .query_row("SELECT parent_id FROM groups WHERE id=?1", params![id], |r| r.get(0))
            .optional()?
            .flatten();
        conn.execute(
            "UPDATE groups SET parent_id=?1 WHERE parent_id=?2",
            params![parent, id],
        )?;
        conn.execute("DELETE FROM groups WHERE id=?1", params![id])?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // 子站
    // -----------------------------------------------------------------------

    pub fn list_stations(&self) -> Result<Vec<Station>> {
        let conn = self.conn.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, station_id, group_id, name, enabled FROM stations ORDER BY station_id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(Station {
                id: row.get(0)?,
                station_id: row.get(1)?,
                group_id: row.get(2)?,
                name: row.get(3)?,
                enabled: row.get::<_, i32>(4)? != 0,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn get_station(&self, station_id: &str) -> Result<Option<Station>> {
        let conn = self.conn.lock()?;
        conn.query_row(
            "SELECT id, station_id, group_id, name, enabled FROM stations WHERE station_id=?1",
            params![station_id],
            |row| {
                Ok(Station {
                    id: row.get(0)?,
                    station_id: row.get(1)?,
                    group_id: row.get(2)?,
                    name: row.get(3)?,
                    enabled: row.get::<_, i32>(4)? != 0,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn create_station(&self, group_id: i64, station_id: &str, name: &str) -> Result<Station> {
        let station_id = station_id.trim();
        if station_id.is_empty() {
            return Err(ScadaError::Conflict("子站编码不能为空".into()));
        }
        let mut conn = self.conn.lock()?;
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO stations (group_id, station_id, name) VALUES (?1, ?2, ?3)",
            params![group_id, station_id, name],
        )?;
        let id = tx.last_insert_rowid();
        // seed 默认协议参数,保证 scada_get_params 永远可查。
        tx.execute(
            "INSERT INTO station_params (station_id) VALUES (?1)",
            params![station_id],
        )?;
        tx.commit()?;
        Ok(Station { id, station_id: station_id.to_string(), group_id, name: name.to_string(), enabled: true })
    }

    pub fn update_station(&self, id: i64, name: &str, group_id: i64) -> Result<()> {
        let n = self.conn.lock()?.execute(
            "UPDATE stations SET name=?1, group_id=?2 WHERE id=?3",
            params![name, group_id, id],
        )?;
        if n == 0 { return Err(ScadaError::NotFound(format!("子站 {id}"))); }
        Ok(())
    }

    pub fn set_station_enabled(&self, id: i64, enabled: bool) -> Result<()> {
        let n = self.conn.lock()?.execute(
            "UPDATE stations SET enabled=?1 WHERE id=?2",
            params![enabled as i32, id],
        )?;
        if n == 0 { return Err(ScadaError::NotFound(format!("子站 {id}"))); }
        Ok(())
    }

    pub fn delete_station(&self, id: i64) -> Result<()> {
        self.conn.lock()?.execute("DELETE FROM stations WHERE id=?1", params![id])?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // 链路
    // -----------------------------------------------------------------------

    pub fn list_links(&self, station_id: &str) -> Result<Vec<Link>> {
        let conn = self.conn.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, station_id, link_id, name, ip, port, common_addr, role, priority, enabled, \
             use_tls, ca_file, cert_file, key_file, accept_invalid_certs, accept_invalid_hostnames, tls_version, protocol, modbus_slave_id, modbus_baud, modbus_data_bits, modbus_stop_bits, modbus_parity \
             FROM links WHERE station_id=?1 ORDER BY priority DESC, id",
        )?;
        let rows = stmt.query_map(params![station_id], |row| {
            Ok(Link {
                id: row.get(0)?,
                station_id: row.get(1)?,
                link_id: row.get(2)?,
                name: row.get(3)?,
                ip: row.get(4)?,
                port: row.get(5)?,
                common_addr: row.get(6)?,
                role: row.get(7)?,
                priority: row.get(8)?,
                enabled: row.get::<_, i32>(9)? != 0,
                use_tls: row.get::<_, i32>(10)? != 0,
                ca_file: row.get(11)?,
                cert_file: row.get(12)?,
                key_file: row.get(13)?,
                accept_invalid_certs: row.get::<_, i32>(14)? != 0,
                accept_invalid_hostnames: row.get::<_, i32>(15)? != 0,
                tls_version: row.get(16)?,
                protocol: row.get(17)?,
                modbus_slave_id: row.get(18)?,
                modbus_baud: row.get(19)?,
                modbus_data_bits: row.get(20)?,
                modbus_stop_bits: row.get(21)?,
                modbus_parity: row.get(22)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn get_link(&self, link_id_db: i64) -> Result<Option<Link>> {
        let conn = self.conn.lock()?;
        conn.query_row(
            "SELECT id, station_id, link_id, name, ip, port, common_addr, role, priority, enabled, \
             use_tls, ca_file, cert_file, key_file, accept_invalid_certs, accept_invalid_hostnames, tls_version, protocol, modbus_slave_id, modbus_baud, modbus_data_bits, modbus_stop_bits, modbus_parity \
             FROM links WHERE id=?1",
            params![link_id_db],
            |row| {
                Ok(Link {
                    id: row.get(0)?,
                    station_id: row.get(1)?,
                    link_id: row.get(2)?,
                    name: row.get(3)?,
                    ip: row.get(4)?,
                    port: row.get(5)?,
                    common_addr: row.get(6)?,
                    role: row.get(7)?,
                    priority: row.get(8)?,
                    enabled: row.get::<_, i32>(9)? != 0,
                    use_tls: row.get::<_, i32>(10)? != 0,
                    ca_file: row.get(11)?,
                    cert_file: row.get(12)?,
                    key_file: row.get(13)?,
                    accept_invalid_certs: row.get::<_, i32>(14)? != 0,
                    accept_invalid_hostnames: row.get::<_, i32>(15)? != 0,
                    tls_version: row.get(16)?,
                    protocol: row.get(17)?,
                    modbus_slave_id: row.get(18)?,
                    modbus_baud: row.get(19)?,
                    modbus_data_bits: row.get(20)?,
                    modbus_stop_bits: row.get(21)?,
                    modbus_parity: row.get(22)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn create_link(&self, link: &Link) -> Result<Link> {
        let conn = self.conn.lock()?;
        conn.execute(
            "INSERT INTO links (station_id, link_id, name, ip, port, common_addr, role, priority, enabled, \
             use_tls, ca_file, cert_file, key_file, accept_invalid_certs, accept_invalid_hostnames, tls_version, protocol, \
             modbus_slave_id, modbus_baud, modbus_data_bits, modbus_stop_bits, modbus_parity) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22)",
            params![
                link.station_id, link.link_id, link.name, link.ip, link.port, link.common_addr,
                link.role, link.priority, link.enabled as i32,
                link.use_tls as i32, link.ca_file, link.cert_file, link.key_file,
                link.accept_invalid_certs as i32, link.accept_invalid_hostnames as i32, link.tls_version, link.protocol,
                link.modbus_slave_id, link.modbus_baud, link.modbus_data_bits, link.modbus_stop_bits, link.modbus_parity,
            ],
        )?;
        let id = conn.last_insert_rowid();
        Ok(Link { id, ..link.clone() })
    }

    pub fn update_link(&self, link: &Link) -> Result<()> {
        let n = self.conn.lock()?.execute(
            "UPDATE links SET link_id=?1, name=?2, ip=?3, port=?4, common_addr=?5, role=?6, \
             priority=?7, enabled=?8, use_tls=?9, ca_file=?10, cert_file=?11, key_file=?12, \
             accept_invalid_certs=?13, accept_invalid_hostnames=?14, tls_version=?15, protocol=?16, \
             modbus_slave_id=?17, modbus_baud=?18, modbus_data_bits=?19, modbus_stop_bits=?20, modbus_parity=?21 WHERE id=?22",
            params![
                link.link_id, link.name, link.ip, link.port, link.common_addr,
                link.role, link.priority, link.enabled as i32,
                link.use_tls as i32, link.ca_file, link.cert_file, link.key_file,
                link.accept_invalid_certs as i32, link.accept_invalid_hostnames as i32, link.tls_version, link.protocol,
                link.modbus_slave_id, link.modbus_baud, link.modbus_data_bits, link.modbus_stop_bits, link.modbus_parity, link.id,
            ],
        )?;
        if n == 0 { return Err(ScadaError::NotFound(format!("链路 {}", link.id))); }
        Ok(())
    }

    pub fn delete_link(&self, id: i64) -> Result<()> {
        self.conn.lock()?.execute("DELETE FROM links WHERE id=?1", params![id])?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // 测点
    // -----------------------------------------------------------------------

    pub fn list_points(&self, station_id: &str) -> Result<Vec<Point>> {
        let conn = self.conn.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, station_id, point_id, target_name, category, asdu_type_id, unit, \
             scale, offset, invert, range_lo, range_hi, modbus_area, modbus_data_type, modbus_byte_order \
             FROM points WHERE station_id=?1 ORDER BY point_id",
        )?;
        let rows = stmt.query_map(params![station_id], |row| {
            Ok(Point {
                id: row.get(0)?,
                station_id: row.get(1)?,
                point_id: row.get(2)?,
                target_name: row.get(3)?,
                category: row.get(4)?,
                asdu_type_id: row.get(5)?,
                unit: row.get(6)?,
                scale: row.get(7)?,
                offset: row.get(8)?,
                invert: row.get::<_, i32>(9)? != 0,
                range_lo: row.get(10)?,
                range_hi: row.get(11)?,
                modbus_area: row.get(12)?,
                modbus_data_type: row.get(13)?,
                modbus_byte_order: row.get(14)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn create_point(&self, p: &Point) -> Result<Point> {
        let conn = self.conn.lock()?;
        conn.execute(
            "INSERT INTO points (station_id, point_id, target_name, category, asdu_type_id, unit, \
             scale, offset, invert, range_lo, range_hi, modbus_area, modbus_data_type, modbus_byte_order) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
            params![
                p.station_id, p.point_id, p.target_name, p.category, p.asdu_type_id, p.unit,
                p.scale, p.offset, p.invert as i32, p.range_lo, p.range_hi,
                p.modbus_area, p.modbus_data_type, p.modbus_byte_order,
            ],
        )?;
        let id = conn.last_insert_rowid();
        Ok(Point { id, ..p.clone() })
    }

    pub fn update_point(&self, p: &Point) -> Result<()> {
        let n = self.conn.lock()?.execute(
            "UPDATE points SET point_id=?1, target_name=?2, category=?3, asdu_type_id=?4, unit=?5, \
             scale=?6, offset=?7, invert=?8, range_lo=?9, range_hi=?10, \
             modbus_area=?11, modbus_data_type=?12, modbus_byte_order=?13 WHERE id=?14",
            params![
                p.point_id, p.target_name, p.category, p.asdu_type_id, p.unit,
                p.scale, p.offset, p.invert as i32, p.range_lo, p.range_hi,
                p.modbus_area, p.modbus_data_type, p.modbus_byte_order, p.id,
            ],
        )?;
        if n == 0 { return Err(ScadaError::NotFound(format!("测点 {}", p.id))); }
        Ok(())
    }

    pub fn delete_point(&self, id: i64) -> Result<()> {
        self.conn.lock()?.execute("DELETE FROM points WHERE id=?1", params![id])?;
        Ok(())
    }

    /// 清空某子站全部测点。返回删除行数。
    pub fn delete_station_points(&self, station_id: &str) -> Result<usize> {
        let n = self
            .conn
            .lock()?
            .execute("DELETE FROM points WHERE station_id=?1", params![station_id])?;
        Ok(n)
    }

    /// 覆盖导入: 单事务内先清空该站测点再插入。返回 (新增数, 跳过数)。
    pub fn import_points_replace(&self, station_id: &str, points: &[Point]) -> Result<(usize, usize)> {
        let mut conn = self.conn.lock()?;
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM points WHERE station_id=?1", params![station_id])?;
        let mut added = 0usize;
        let mut skipped = 0usize;
        for p in points {
            let res = tx.execute(
                "INSERT OR IGNORE INTO points (station_id, point_id, target_name, category, \
                 asdu_type_id, unit, scale, offset, invert, range_lo, range_hi, \
                 modbus_area, modbus_data_type, modbus_byte_order) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
                params![
                    p.station_id, p.point_id, p.target_name, p.category, p.asdu_type_id, p.unit,
                    p.scale, p.offset, p.invert as i32, p.range_lo, p.range_hi,
                    p.modbus_area, p.modbus_data_type, p.modbus_byte_order,
                ],
            )?;
            if res > 0 { added += 1; } else { skipped += 1; }
        }
        tx.commit()?;
        Ok((added, skipped))
    }

    /// 批量导入测点:同一子站内 (station_id, point_id, category) 冲突时跳过。
    /// 返回 (新增数, 跳过数)。
    pub fn bulk_create_points(&self, points: &[Point]) -> Result<(usize, usize)> {
        let mut conn = self.conn.lock()?;
        let tx = conn.transaction()?;
        let mut added = 0;
        let mut skipped = 0;
        for p in points {
            let res = tx.execute(
                "INSERT OR IGNORE INTO points (station_id, point_id, target_name, category, \
                 asdu_type_id, unit, scale, offset, invert, range_lo, range_hi, \
                 modbus_area, modbus_data_type, modbus_byte_order) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
                params![
                    p.station_id, p.point_id, p.target_name, p.category, p.asdu_type_id, p.unit,
                    p.scale, p.offset, p.invert as i32, p.range_lo, p.range_hi,
                    p.modbus_area, p.modbus_data_type, p.modbus_byte_order,
                ],
            )?;
            if res > 0 { added += 1; } else { skipped += 1; }
        }
        tx.commit()?;
        Ok((added, skipped))
    }

    // -----------------------------------------------------------------------
    // 协议参数
    // -----------------------------------------------------------------------

    pub fn get_params(&self, station_id: &str) -> Result<StationParams> {
        let conn = self.conn.lock()?;
        conn.query_row(
            "SELECT station_id, asdu_addr_len, cot_len, ioa_len, t0, t1, t2, t3, k, w, \
             gi_ioa, gi_interval, counter_interval, clock_sync_interval, norm_divisor, \
             iec102_record, iec102_link_addr_size, iec102_read_type, startdt_compat \
             FROM station_params WHERE station_id=?1",
            params![station_id],
            |row| {
                Ok(StationParams {
                    station_id: row.get(0)?,
                    asdu_addr_len: row.get(1)?,
                    cot_len: row.get(2)?,
                    ioa_len: row.get(3)?,
                    t0: row.get(4)?,
                    t1: row.get(5)?,
                    t2: row.get(6)?,
                    t3: row.get(7)?,
                    k: row.get(8)?,
                    w: row.get(9)?,
                    gi_ioa: row.get(10)?,
                    gi_interval: row.get(11)?,
                    counter_interval: row.get(12)?,
                    clock_sync_interval: row.get(13)?,
                    norm_divisor: row.get(14)?,
                    iec102_record: row.get(15)?,
                    iec102_link_addr_size: row.get(16)?,
                    iec102_read_type: row.get(17)?,
                    startdt_compat: row.get(18)?,
                })
            },
        )
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows =>
                ScadaError::NotFound(format!("子站 {station_id} 的参数")),
            other => other.into(),
        })
    }

    pub fn upsert_params(&self, p: &StationParams) -> Result<()> {
        self.conn.lock()?.execute(
            "INSERT INTO station_params (station_id, asdu_addr_len, cot_len, ioa_len, t0, t1, t2, \
             t3, k, w, gi_ioa, gi_interval, counter_interval, clock_sync_interval, norm_divisor, \
             iec102_record, iec102_link_addr_size, iec102_read_type, startdt_compat) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19) \
             ON CONFLICT(station_id) DO UPDATE SET \
             asdu_addr_len=excluded.asdu_addr_len, cot_len=excluded.cot_len, ioa_len=excluded.ioa_len, \
             t0=excluded.t0, t1=excluded.t1, t2=excluded.t2, t3=excluded.t3, \
             k=excluded.k, w=excluded.w, gi_ioa=excluded.gi_ioa, \
             gi_interval=excluded.gi_interval, counter_interval=excluded.counter_interval, \
             clock_sync_interval=excluded.clock_sync_interval, norm_divisor=excluded.norm_divisor, \
             iec102_record=excluded.iec102_record, iec102_link_addr_size=excluded.iec102_link_addr_size, \
             iec102_read_type=excluded.iec102_read_type, startdt_compat=excluded.startdt_compat",
            params![
                p.station_id, p.asdu_addr_len, p.cot_len, p.ioa_len, p.t0, p.t1, p.t2, p.t3,
                p.k, p.w, p.gi_ioa, p.gi_interval, p.counter_interval, p.clock_sync_interval,
                p.norm_divisor, p.iec102_record, p.iec102_link_addr_size, p.iec102_read_type,
                p.startdt_compat,
            ],
        )?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // SOE 归档
    // -----------------------------------------------------------------------

    pub fn insert_soe(&self, r: &SoeRecord) -> Result<i64> {
        let conn = self.conn.lock()?;
        conn.execute(
            "INSERT INTO soe_archive (station_id, ts, point_id, target_name, category, old_value, \
             new_value, quality, source_link, protocol) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                r.station_id, r.ts, r.point_id, r.target_name, r.category, r.old_value,
                r.new_value, r.quality, r.source_link, r.protocol,
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// 批量写 SOE(独立写线程调用,单事务)。
    pub fn bulk_insert_soe(&self, rs: &[SoeRecord]) -> Result<()> {
        let mut conn = self.conn.lock()?;
        let tx = conn.transaction()?;
        for r in rs {
            tx.execute(
                "INSERT INTO soe_archive (station_id, ts, point_id, target_name, category, \
                 old_value, new_value, quality, source_link, protocol) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                params![
                    r.station_id, r.ts, r.point_id, r.target_name, r.category, r.old_value,
                    r.new_value, r.quality, r.source_link, r.protocol,
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// 查询 SOE 归档。`station_id` 为 None 查全部;`limit` 上限 5000。
    pub fn query_soe(
        &self,
        station_id: Option<&str>,
        before_id: Option<i64>,
        limit: usize,
    ) -> Result<Vec<SoeRecord>> {
        let conn = self.conn.lock()?;
        let limit = limit.min(5000) as i64;
        let rows = match (station_id, before_id) {
            (Some(s), Some(b)) => {
                let mut stmt = conn.prepare(
                    "SELECT id, station_id, ts, point_id, target_name, category, old_value, \
                     new_value, quality, source_link, protocol FROM soe_archive WHERE station_id=?1 AND id<?2 \
                     ORDER BY id DESC LIMIT ?3",
                )?;
                let rows = stmt.query_map(params![s, b, limit], |row| soe_from_row(row))?;
                rows.collect::<std::result::Result<Vec<_>, _>>()?
            }
            (Some(s), None) => {
                let mut stmt = conn.prepare(
                    "SELECT id, station_id, ts, point_id, target_name, category, old_value, \
                     new_value, quality, source_link, protocol FROM soe_archive WHERE station_id=?1 \
                     ORDER BY id DESC LIMIT ?2",
                )?;
                let rows = stmt.query_map(params![s, limit], |row| soe_from_row(row))?;
                rows.collect::<std::result::Result<Vec<_>, _>>()?
            }
            (None, Some(b)) => {
                let mut stmt = conn.prepare(
                    "SELECT id, station_id, ts, point_id, target_name, category, old_value, \
                     new_value, quality, source_link, protocol FROM soe_archive WHERE id<?1 \
                     ORDER BY id DESC LIMIT ?2",
                )?;
                let rows = stmt.query_map(params![b, limit], |row| soe_from_row(row))?;
                rows.collect::<std::result::Result<Vec<_>, _>>()?
            }
            (None, None) => {
                let mut stmt = conn.prepare(
                    "SELECT id, station_id, ts, point_id, target_name, category, old_value, \
                     new_value, quality, source_link, protocol FROM soe_archive ORDER BY id DESC LIMIT ?1",
                )?;
                let rows = stmt.query_map(params![limit], |row| soe_from_row(row))?;
                rows.collect::<std::result::Result<Vec<_>, _>>()?
            }
        };
        Ok(rows)
    }
}

fn soe_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SoeRecord> {
    Ok(SoeRecord {
        id: row.get(0)?,
        station_id: row.get(1)?,
        ts: row.get(2)?,
        point_id: row.get(3)?,
        target_name: row.get(4)?,
        category: row.get(5)?,
        old_value: row.get(6)?,
        new_value: row.get(7)?,
        quality: row.get(8)?,
        source_link: row.get(9)?,
        protocol: row.get(10)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_link(station_id: &str, link_id: &str) -> Link {
        Link {
            id: 0,
            station_id: station_id.to_string(),
            link_id: link_id.to_string(),
            name: format!("链路{link_id}"),
            ip: "127.0.0.1".into(),
            port: 2404,
            common_addr: 1,
            role: "primary".into(),
            priority: 100,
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

    fn sample_point(station_id: &str, point_id: i32) -> Point {
        Point {
            id: 0,
            station_id: station_id.to_string(),
            point_id,
            target_name: format!("P{point_id}"),
            category: "YX".into(),
            asdu_type_id: 1,
            unit: String::new(),
            scale: Some(1.0),
            offset: Some(0.0),
            invert: false,
            range_lo: None,
            range_hi: None,
            modbus_area: String::new(),
            modbus_data_type: String::new(),
            modbus_byte_order: "big".into(),
        }
    }

    #[test]
    fn station_creation_seeds_params() {
        let db = Database::open_in_memory().unwrap();
        let g = db.create_group("华北", None).unwrap();
        let s = db.create_station(g.id, "RTU001", "1号机组").unwrap();
        let p = db.get_params(&s.station_id).unwrap();
        assert_eq!(p.asdu_addr_len, 2);
        assert_eq!(p.ioa_len, 3);
        assert_eq!(p.t0, 30);
    }

    #[test]
    fn station_id_unique_conflict() {
        let db = Database::open_in_memory().unwrap();
        let g = db.create_group("g", None).unwrap();
        db.create_station(g.id, "RTU001", "a").unwrap();
        assert!(db.create_station(g.id, "RTU001", "b").is_err());
    }

    #[test]
    fn link_crud_and_cascade() {
        let db = Database::open_in_memory().unwrap();
        let g = db.create_group("g", None).unwrap();
        let s = db.create_station(g.id, "RTU001", "a").unwrap();
        let l = db.create_link(&sample_link(&s.station_id, "L1")).unwrap();
        assert_eq!(db.list_links(&s.station_id).unwrap().len(), 1);

        // update
        let mut l2 = l.clone();
        l2.port = 2500;
        l2.priority = 200;
        db.update_link(&l2).unwrap();
        assert_eq!(db.list_links(&s.station_id).unwrap()[0].port, 2500);

        // unique (station, link_id)
        assert!(db.create_link(&sample_link(&s.station_id, "L1")).is_err());

        // delete
        db.delete_link(l.id).unwrap();
        assert!(db.list_links(&s.station_id).unwrap().is_empty());

        // cascade on station delete
        let l3 = db.create_link(&sample_link(&s.station_id, "L2")).unwrap();
        db.delete_station(s.id).unwrap();
        assert!(db.get_link(l3.id).unwrap().is_none());
        assert!(db.get_params("RTU001").is_err());
    }

    #[test]
    fn point_crud_bulk_and_params_upsert() {
        let db = Database::open_in_memory().unwrap();
        let g = db.create_group("g", None).unwrap();
        let s = db.create_station(g.id, "RTU001", "a").unwrap();

        let p = db.create_point(&sample_point(&s.station_id, 1)).unwrap();
        assert_eq!(db.list_points(&s.station_id).unwrap().len(), 1);

        let mut p2 = p.clone();
        p2.scale = Some(0.5);
        db.update_point(&p2).unwrap();
        assert_eq!(db.list_points(&s.station_id).unwrap()[0].scale, Some(0.5));

        // unique (station, point_id, category)
        assert!(db.create_point(&sample_point(&s.station_id, 1)).is_err());
        // 同 point_id 不同分类(YX vs YC)允许共存(P1-1)。
        let mut yc = sample_point(&s.station_id, 1);
        yc.category = "YC".into();
        yc.asdu_type_id = 13;
        let yc_point = db.create_point(&yc).unwrap();
        assert_eq!(db.list_points(&s.station_id).unwrap().len(), 2);
        db.delete_point(yc_point.id).unwrap();

        db.delete_point(p.id).unwrap();
        assert!(db.list_points(&s.station_id).unwrap().is_empty());

        // bulk with conflicts
        let pts = vec![
            sample_point(&s.station_id, 1),
            sample_point(&s.station_id, 1),
            sample_point(&s.station_id, 2),
        ];
        let (added, skipped) = db.bulk_create_points(&pts).unwrap();
        assert_eq!((added, skipped), (2, 1));

        // params upsert
        let mut pr = db.get_params(&s.station_id).unwrap();
        pr.ioa_len = 2;
        pr.t1 = 5;
        db.upsert_params(&pr).unwrap();
        let pr2 = db.get_params(&s.station_id).unwrap();
        assert_eq!(pr2.ioa_len, 2);
        assert_eq!(pr2.t1, 5);
    }

    #[test]
    fn cluster_import_config_keeps_protocol_and_modbus_columns() {
        // 回归 P1-9:集群 import_config 的 INSERT 曾缺 protocol/modbus_* 列,
        // 同步后 Modbus/IEC102/OPCUA 链路回退 iec104、点表映射清空 → HA 切换后按错误协议采集。
        let db = Database::open_in_memory().unwrap();
        let g = db.create_group("g", None).unwrap();
        let s = db.create_station(g.id, "RTU001", "a").unwrap();
        let mut link = sample_link(&s.station_id, "MB1");
        link.protocol = "modbus_tcp".into();
        link.modbus_slave_id = 7;
        link.modbus_baud = 19200;
        link.modbus_data_bits = 8;
        link.modbus_stop_bits = 2;
        link.modbus_parity = "even".into();
        db.create_link(&link).unwrap();
        let mut pt = sample_point(&s.station_id, 100);
        pt.modbus_area = "holding".into();
        pt.modbus_data_type = "u16".into();
        pt.modbus_byte_order = "little".into();
        db.create_point(&pt).unwrap();

        // 导出 → 导入到全新库(模拟集群同步)。
        let dump = db.export_config().unwrap();
        let db2 = Database::open_in_memory().unwrap();
        db2.import_config(&dump).unwrap();

        let l2 = db2.list_links(&s.station_id).unwrap().remove(0);
        assert_eq!(l2.protocol, "modbus_tcp", "protocol 列必须保留");
        assert_eq!(l2.modbus_slave_id, 7);
        assert_eq!(l2.modbus_baud, 19200);
        assert_eq!(l2.modbus_data_bits, 8);
        assert_eq!(l2.modbus_stop_bits, 2);
        assert_eq!(l2.modbus_parity, "even");
        let p2 = db2.list_points(&s.station_id).unwrap().remove(0);
        assert_eq!(p2.modbus_area, "holding", "modbus_area 列必须保留");
        assert_eq!(p2.modbus_data_type, "u16");
        assert_eq!(p2.modbus_byte_order, "little");
    }

    #[test]
    fn group_tree_operations() {
        let db = Database::open_in_memory().unwrap();
        let root = db.create_group("华北", None).unwrap();
        let child = db.create_group("风陵渡", Some(root.id)).unwrap();
        let leaf = db.create_group("1号机组", Some(child.id)).unwrap();

        // move 不能造成环
        assert!(db.move_group(root.id, Some(leaf.id)).is_err());
        // 正常移动
        db.move_group(leaf.id, Some(root.id)).unwrap();
        assert_eq!(db.list_groups().unwrap().iter().find(|g| g.id == leaf.id).unwrap().parent_id, Some(root.id));

        // 删除中间层:子单位上移
        db.delete_group(child.id).unwrap();
        let groups = db.list_groups().unwrap();
        assert!(groups.iter().all(|g| g.id != child.id));
    }

    /// v7→v8 迁移幂等性: 模拟「ALTER 已成功但 user_version 未落盘」后重跑
    /// migrate(),不应因 duplicate column 报错,且 category 列正常读写。
    /// (SCHEMA_VERSION 现为 9,重跑会一路迁移到 9,故断言最终版本为 9。)
    #[test]
    fn migrate_v7_to_v8_is_idempotent() {
        let db = Database::open_in_memory().unwrap();
        // 模拟迁移中途崩溃: 库已是 v8 结构(category 列已存在),但 user_version 回退到 7。
        {
            let conn = db.conn.lock().unwrap();
            conn.execute_batch("PRAGMA user_version = 7;").unwrap();
        }
        // 重跑迁移不应报错。
        db.migrate().unwrap();
        let ver: i32 = db
            .conn
            .lock()
            .unwrap()
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ver, 15, "重跑迁移后 user_version 应为 15(当前 SCHEMA_VERSION)");
        // category 列仍可正常写入/查询。
        let g = db.create_group("g", None).unwrap();
        let s = db.create_station(g.id, "RTU001", "a").unwrap();
        let rec = SoeRecord {
            id: 0,
            station_id: s.station_id.clone(),
            ts: "2026-01-01T00:00:00Z".into(),
            point_id: 1,
            target_name: "开关".into(),
            category: "YX".into(),
            old_value: "0".into(),
            new_value: "1".into(),
            quality: "OK".into(),
            source_link: "L1".into(),
            protocol: "iec104".into(),
        };
        db.insert_soe(&rec).unwrap();
        let q = db.query_soe(Some(&s.station_id), None, 10).unwrap();
        assert_eq!(q.len(), 1);
        assert_eq!(q[0].category, "YX");
    }

    /// v6→v7 迁移幂等性(P1-30): 模拟旧版崩溃残留 —— points 已被 DROP、
    /// points_new 残留有数据、user_version 仍 6;重跑 migrate() 应兜底恢复
    /// (points_new → points,数据不丢),并继续迁移到最新版本不报错。
    /// 事务化后新崩溃在段内自动回滚,不会再生此残留;此处验证对历史残留的兜底。
    #[test]
    fn migrate_v6_to_v7_is_idempotent() {
        let db = Database::open_in_memory().unwrap();
        let g = db.create_group("g", None).unwrap();
        let s = db.create_station(g.id, "RTU001", "a").unwrap();
        db.create_point(&sample_point(&s.station_id, 1)).unwrap();
        db.create_point(&sample_point(&s.station_id, 2)).unwrap();
        db.create_point(&sample_point(&s.station_id, 3)).unwrap();
        {
            let conn = db.conn.lock().unwrap();
            // 模拟旧版崩溃残留: points 已删,points_new 残留(带数据),user_version 仍 6。
            conn.execute_batch(
                "ALTER TABLE points RENAME TO points_new; PRAGMA user_version = 6;",
            )
            .unwrap();
        }
        db.migrate().unwrap();
        let ver: i32 = db
            .conn
            .lock()
            .unwrap()
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ver, 15, "重跑迁移后 user_version 应为 15(当前 SCHEMA_VERSION)");
        // points 恢复且原 3 个测点数据仍在。
        let pts = db.list_points(&s.station_id).unwrap();
        assert_eq!(pts.len(), 3, "points_new 数据应恢复到 points");
        assert!(pts.iter().any(|p| p.point_id == 2));
        // v7 唯一约束 (station_id, point_id, category) 生效(同号同分类重复被拒)。
        let dup = sample_point(&s.station_id, 1);
        assert!(db.create_point(&dup).is_err(), "同号同分类重复应被唯一约束拒绝");
    }

    /// v8→v9 迁移幂等性: 模拟「protocol 列已 ALTER 但 user_version 未落盘」后重跑,
    /// 不应因 duplicate column 报错,且 protocol 列正常读写(默认 'iec104')。
    #[test]
    fn migrate_v8_to_v9_is_idempotent() {
        let db = Database::open_in_memory().unwrap();
        // 模拟迁移中途崩溃: 库已是 v9 结构(protocol 列已存在),但 user_version 回退到 8。
        {
            let conn = db.conn.lock().unwrap();
            conn.execute_batch("PRAGMA user_version = 8;").unwrap();
        }
        db.migrate().unwrap();
        let ver: i32 = db
            .conn
            .lock()
            .unwrap()
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ver, 15, "重跑迁移后 user_version 应为 15");
        // protocol 列可读写,默认 'iec104'。
        let g = db.create_group("g", None).unwrap();
        let s = db.create_station(g.id, "RTU001", "a").unwrap();
        let mut l = sample_link(&s.station_id, "L1");
        assert_eq!(l.protocol, "iec104");
        db.create_link(&l).unwrap();
        let links = db.list_links(&s.station_id).unwrap();
        assert_eq!(links[0].protocol, "iec104");
        // 更新 protocol 字段贯通。
        l.id = links[0].id;
        l.protocol = "modbus_tcp".into();
        db.update_link(&l).unwrap();
        assert_eq!(db.list_links(&s.station_id).unwrap()[0].protocol, "modbus_tcp");
    }

    /// v9→v10 迁移幂等性: 模拟「modbus 三列已 ALTER 但 user_version 未落盘」后重跑,
    /// 不应因 duplicate column 报错,且三列正常读写(默认空/"big")。
    #[test]
    fn migrate_v9_to_v10_is_idempotent() {
        let db = Database::open_in_memory().unwrap();
        {
            let conn = db.conn.lock().unwrap();
            conn.execute_batch("PRAGMA user_version = 9;").unwrap();
        }
        db.migrate().unwrap();
        let ver: i32 = db
            .conn
            .lock()
            .unwrap()
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ver, 15, "重跑迁移后 user_version 应为 15");
        let g = db.create_group("g", None).unwrap();
        let s = db.create_station(g.id, "RTU001", "a").unwrap();
        let mut p = sample_point(&s.station_id, 1);
        assert_eq!(p.modbus_area, "");
        assert_eq!(p.modbus_byte_order, "big");
        db.create_point(&p).unwrap();
        // 更新三字段贯通。
        p.id = db.list_points(&s.station_id).unwrap()[0].id;
        p.modbus_area = "holding_reg".into();
        p.modbus_data_type = "f32".into();
        p.modbus_byte_order = "word_swap".into();
        db.update_point(&p).unwrap();
        let got = db.list_points(&s.station_id).unwrap();
        assert_eq!(got[0].modbus_area, "holding_reg");
        assert_eq!(got[0].modbus_data_type, "f32");
        assert_eq!(got[0].modbus_byte_order, "word_swap");
    }

    /// v10→v11 迁移幂等性: 模拟「modbus 五列已 ALTER 但 user_version 未落盘」后重跑,
    /// 不应因 duplicate column 报错,且五列正常读写(默认值)。
    #[test]
    fn migrate_v10_to_v11_is_idempotent() {
        let db = Database::open_in_memory().unwrap();
        {
            let conn = db.conn.lock().unwrap();
            conn.execute_batch("PRAGMA user_version = 10;").unwrap();
        }
        db.migrate().unwrap();
        let ver: i32 = db
            .conn
            .lock()
            .unwrap()
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ver, 15, "重跑迁移后 user_version 应为 15");
        let g = db.create_group("g", None).unwrap();
        let s = db.create_station(g.id, "RTU001", "a").unwrap();
        let mut l = sample_link(&s.station_id, "L1");
        assert_eq!(l.modbus_slave_id, 1);
        assert_eq!(l.modbus_baud, 9600);
        assert_eq!(l.modbus_parity, "none");
        db.create_link(&l).unwrap();
        l.id = db.list_links(&s.station_id).unwrap()[0].id;
        l.modbus_slave_id = 7;
        l.modbus_baud = 115200;
        l.modbus_parity = "even".into();
        db.update_link(&l).unwrap();
        let got = db.list_links(&s.station_id).unwrap();
        assert_eq!(got[0].modbus_slave_id, 7);
        assert_eq!(got[0].modbus_baud, 115200);
        assert_eq!(got[0].modbus_parity, "even");
    }

    #[test]
    fn soe_archive_roundtrip() {
        let db = Database::open_in_memory().unwrap();
        let g = db.create_group("g", None).unwrap();
        let s = db.create_station(g.id, "RTU001", "a").unwrap();
        let recs: Vec<SoeRecord> = (0..10)
            .map(|i| SoeRecord {
                id: 0,
                station_id: s.station_id.clone(),
                ts: format!("2026-01-01T00:00:{i:02}.000Z"),
                point_id: i,
                target_name: format!("P{i}"),
                category: "YX".into(),
                old_value: "0".into(),
                new_value: "1".into(),
                quality: "OK".into(),
                source_link: "L1".into(),
                protocol: "iec104".into(),
            })
            .collect();
        db.bulk_insert_soe(&recs).unwrap();
        let q = db.query_soe(Some(&s.station_id), None, 100).unwrap();
        assert_eq!(q.len(), 10);
        assert_eq!(q[0].point_id, 9, "倒序:最新在前");
        // before_id 分页
        let oldest_id = q[9].id;
        let q2 = db.query_soe(Some(&s.station_id), Some(oldest_id), 100).unwrap();
        assert!(q2.is_empty());
    }
}

// -----------------------------------------------------------------------
// 集群配置同步(阶段 2): 全量导出/导入 + 版本号
// -----------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigDump {
    pub revision: i64,
    pub groups: Vec<Group>,
    pub stations: Vec<Station>,
    pub links: Vec<Link>,
    pub points: Vec<Point>,
    pub params: Vec<StationParams>,
    /// 存储连接配置(JSON 字符串): 仅当 sync_storage 开启时携带,
    /// 否则 None(节点独立数据库)。
    #[serde(default)]
    pub influx_config: Option<String>,
}

impl Database {
    /// 配置版本号(集群同步用): 严格单调递增（2026-12 并发审计 C2）。
    /// 旧实现仅按 毫秒*1000+随机尾数，同一毫秒并发 bump 会倒序；现在在
    /// 同一连接锁内读当前值并保证 `rev > cur`，跨节点时钟偏斜也不会倒退。
    pub fn bump_config_revision(&self) -> Result<i64> {
        let conn = self.conn.lock()?;
        let cur: i64 = conn
            .query_row(
                "SELECT value FROM app_settings WHERE key='config_rev'",
                [],
                |r| r.get::<_, String>(0),
            )
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let mut rev = chrono::Utc::now().timestamp_millis() * 1000 + rand::random::<u16>() as i64 % 1000;
        if rev <= cur { rev = cur.saturating_add(1); }
        conn.execute(
            "INSERT INTO app_settings (key, value) VALUES ('config_rev', ?1) \
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![rev.to_string()],
        )?;
        Ok(rev)
    }

    pub fn config_revision(&self) -> i64 {
        self.get_setting("config_rev")
            .ok()
            .flatten()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0)
    }

    /// 全量导出配置(不含 SOE 归档与集群配置——集群配置按节点各自维护)。
    pub fn export_config(&self) -> Result<ConfigDump> {
        let mut dump = ConfigDump {
            revision: self.config_revision(),
            groups: self.list_groups()?,
            stations: self.list_stations()?,
            links: vec![],
            points: vec![],
            params: vec![],
            influx_config: None,
        };
        // 存储配置: 仅在节点选择"同步存储"时携带。
        if let Ok(Some(raw)) = self.get_setting("influx_config") {
            if let Ok(cfg) = serde_json::from_str::<crate::scada_influx::InfluxConfig>(&raw) {
                if cfg.sync_storage {
                    dump.influx_config = Some(raw);
                }
            }
        }
        for s in &dump.stations {
            dump.links.extend(self.list_links(&s.station_id)?);
            dump.points.extend(self.list_points(&s.station_id)?);
            if let Ok(p) = self.get_params(&s.station_id) {
                dump.params.push(p);
            }
        }
        Ok(dump)
    }

    /// 全量导入配置(整体替换配置表,单事务;SOE/集群设置不动)。
    /// 用于人工导入/恢复等显式覆盖场景；集群同步请用 `import_config_if_newer`。
    pub fn import_config(&self, dump: &ConfigDump) -> Result<()> {
        let mut conn = self.conn.lock()?;
        Self::import_config_with_conn(&mut conn, dump)
    }

    /// 仅当 `dump.revision > 当前 config_rev` 时导入（2026-12 并发审计 C2）。
    /// 比较与写入在同一 `conn` 锁 + 同一事务内完成：慢拉取返回的旧配置不会
    /// 再覆盖期间已同步的新配置。返回 true=已导入；false=对端配置过期，忽略。
    pub fn import_config_if_newer(&self, dump: &ConfigDump) -> Result<bool> {
        let mut conn = self.conn.lock()?;
        let cur: i64 = conn
            .query_row(
                "SELECT value FROM app_settings WHERE key='config_rev'",
                [],
                |r| r.get::<_, String>(0),
            )
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        if dump.revision <= cur {
            return Ok(false);
        }
        Self::import_config_with_conn(&mut conn, dump)?;
        Ok(true)
    }

    fn import_config_with_conn(conn: &mut rusqlite::Connection, dump: &ConfigDump) -> Result<()> {
        let tx = conn.transaction()?;
        tx.execute_batch(
            "DELETE FROM points; DELETE FROM links; DELETE FROM station_params; \
             DELETE FROM stations; DELETE FROM groups;",
        )?;
        // 单位先建(保留 id 以便子站挂载)。
        for g in &dump.groups {
            tx.execute(
                "INSERT INTO groups (id, name, parent_id, sort_order) VALUES (?1,?2,?3,?4)",
                params![g.id, g.name, g.parent_id, g.sort_order],
            )?;
        }
        for s in &dump.stations {
            tx.execute(
                "INSERT INTO stations (id, station_id, group_id, name, enabled) VALUES (?1,?2,?3,?4,?5)",
                params![s.id, s.station_id, s.group_id, s.name, s.enabled as i32],
            )?;
        }
        for p in &dump.params {
            tx.execute(
                "INSERT INTO station_params (station_id, asdu_addr_len, cot_len, ioa_len, t0, t1, t2, t3, k, w, gi_ioa, gi_interval, counter_interval, clock_sync_interval, norm_divisor, iec102_record, iec102_link_addr_size, iec102_read_type, startdt_compat) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19)",
                params![
                    p.station_id, p.asdu_addr_len, p.cot_len, p.ioa_len, p.t0, p.t1, p.t2, p.t3,
                    p.k, p.w, p.gi_ioa, p.gi_interval, p.counter_interval, p.clock_sync_interval,
                    p.norm_divisor, p.iec102_record, p.iec102_link_addr_size, p.iec102_read_type,
                    p.startdt_compat,
                ],
            )?;
        }
        for l in &dump.links {
            tx.execute(
                "INSERT INTO links (id, station_id, link_id, name, ip, port, common_addr, role, priority, enabled, \
                 use_tls, ca_file, cert_file, key_file, accept_invalid_certs, accept_invalid_hostnames, tls_version, protocol, \
                 modbus_slave_id, modbus_baud, modbus_data_bits, modbus_stop_bits, modbus_parity) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23)",
                params![
                    l.id, l.station_id, l.link_id, l.name, l.ip, l.port, l.common_addr,
                    l.role, l.priority, l.enabled as i32,
                    l.use_tls as i32, l.ca_file, l.cert_file, l.key_file,
                    l.accept_invalid_certs as i32, l.accept_invalid_hostnames as i32, l.tls_version, l.protocol,
                    l.modbus_slave_id, l.modbus_baud, l.modbus_data_bits, l.modbus_stop_bits, l.modbus_parity,
                ],
            )?;
        }
        for p in &dump.points {
            tx.execute(
                "INSERT INTO points (id, station_id, point_id, target_name, category, asdu_type_id, unit, scale, offset, invert, range_lo, range_hi, modbus_area, modbus_data_type, modbus_byte_order) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)",
                params![
                    p.id, p.station_id, p.point_id, p.target_name, p.category, p.asdu_type_id,
                    p.unit, p.scale, p.offset, p.invert as i32, p.range_lo, p.range_hi,
                    p.modbus_area, p.modbus_data_type, p.modbus_byte_order,
                ],
            )?;
        }
        if let Some(ic) = &dump.influx_config {
            tx.execute(
                "INSERT INTO app_settings (key, value) VALUES ('influx_config', ?1) \
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params![ic],
            )?;
        }
        tx.execute(
            "INSERT INTO app_settings (key, value) VALUES ('config_rev', ?1) \
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![dump.revision.to_string()],
        )?;
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod audit_c2_tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn config_revision_is_strictly_monotonic_under_concurrency() {
        let db = Arc::new(Database::open_in_memory().unwrap());
        let mut handles = Vec::new();
        for _ in 0..8 {
            let db = db.clone();
            handles.push(std::thread::spawn(move || {
                (0..20).map(|_| db.bump_config_revision().unwrap()).collect::<Vec<i64>>()
            }));
        }
        let mut all: Vec<i64> = handles.into_iter().flat_map(|h| h.join().unwrap()).collect();
        assert_eq!(all.len(), 160);
        let max = *all.iter().max().unwrap();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), 160, "并发 bump 不得产生重复 revision");
        assert_eq!(db.config_revision(), max, "最终 revision 应为最大值（不得回退）");
    }

    #[test]
    fn import_config_if_newer_ignores_stale_dump_atomically() {
        let db = Database::open_in_memory().unwrap();
        // 先写入 rev=100 的基线配置
        let mut base = db.export_config().unwrap();
        base.revision = 100;
        db.import_config(&base).unwrap();
        assert_eq!(db.config_revision(), 100);

        // 慢拉取返回的旧 dump(rev=50) 必须被忽略，不得覆盖当前配置
        let mut stale = db.export_config().unwrap();
        stale.revision = 50;
        let group = Group { id: 99, name: "STALE".into(), parent_id: None, sort_order: 0 };
        stale.groups.push(group);
        assert!(!db.import_config_if_newer(&stale).unwrap());
        assert_eq!(db.config_revision(), 100);
        assert!(db.list_groups().unwrap().iter().all(|g| g.name != "STALE"));

        // 更新的 dump(rev=200) 生效
        let mut newer = db.export_config().unwrap();
        newer.revision = 200;
        newer.groups.push(Group { id: 100, name: "NEW".into(), parent_id: None, sort_order: 1 });
        assert!(db.import_config_if_newer(&newer).unwrap());
        assert_eq!(db.config_revision(), 200);
        assert!(db.list_groups().unwrap().iter().any(|g| g.name == "NEW"));

        // 相同 revision 不重复导入
        assert!(!db.import_config_if_newer(&newer).unwrap());
    }
    #[test]
    fn gi_ioa_defaults_to_standard_and_v14_migrates_to_standard() {
        // 新库默认：标准总召帧携带 IOA=0（IEC104-01）
        let db = Database::open_in_memory().unwrap();
        let g = db.create_group("G", None).unwrap();
        let s = db.create_station(g.id, "S1", "S1").unwrap();
        let p0 = db.get_params(&s.station_id).unwrap();
        assert_eq!(p0.gi_ioa, 1, "new station default must be standard GI (IOA=0)");
        assert_eq!(p0.startdt_compat, 0, "STARTDT compat defaults to standard (0)");

        // 旧库 v14：无 startdt_compat 列且默认 gi_ioa=0（非标帧）→ 迁移后补列、gi_ioa=1
        db.conn
            .lock()
            .unwrap()
            .execute_batch(
                "ALTER TABLE station_params DROP COLUMN startdt_compat; \
                 UPDATE station_params SET gi_ioa = 0; PRAGMA user_version = 14;",
            )
            .unwrap();
        db.migrate().unwrap();
        let p1 = db.get_params(&s.station_id).unwrap();
        assert_eq!(p1.gi_ioa, 1, "v14 default 0 must migrate to standard 1");
        assert_eq!(p1.startdt_compat, 0, "migrated v14 DB gets startdt_compat=0 (standard)");

        // STARTDT compat 可配置并往返
        let mut p2 = p1.clone();
        p2.startdt_compat = 1;
        db.upsert_params(&p2).unwrap();
        assert_eq!(db.get_params(&s.station_id).unwrap().startdt_compat, 1);
        let ver: i32 = db
            .conn
            .lock()
            .unwrap()
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ver, 15, "migration should land on SCHEMA_VERSION 15");
    }
}

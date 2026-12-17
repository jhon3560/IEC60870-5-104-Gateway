//! SQLite 历史/事件/命令/审计存储（WAL；按保留期清理）。
use crate::state::{AuditRecord, CommandRecord, EventRecord, HistoryRow};
use rusqlite::{params, Connection};
use std::path::Path;
use std::sync::Mutex;

pub struct Storage {
    conn: Mutex<Connection>,
    retention_days: u32,
}

impl Storage {
    pub fn open(path: &str, retention_days: u32) -> Result<Self, String> {
        if let Some(parent) = Path::new(path).parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("创建数据目录失败 {}: {e}", parent.display()))?;
            }
        }
        let conn = Connection::open(path).map_err(|e| format!("打开数据库失败 {path}: {e}"))?;
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(|e| e.to_string())?;
        conn.pragma_update(None, "synchronous", "NORMAL")
            .map_err(|e| e.to_string())?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS history (
                ts INTEGER NOT NULL, inv_id TEXT NOT NULL,
                active_power REAL, reactive_power REAL, voltage REAL, current REAL,
                pf REAL, energy_total REAL
            );
            CREATE INDEX IF NOT EXISTS idx_history_ts ON history(inv_id, ts);
            CREATE TABLE IF NOT EXISTS events (
                ts INTEGER NOT NULL, level TEXT NOT NULL, kind TEXT NOT NULL,
                message TEXT NOT NULL, data TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_events_ts ON events(ts);
            CREATE TABLE IF NOT EXISTS commands (
                id TEXT PRIMARY KEY, ts INTEGER NOT NULL, finished_ts INTEGER,
                source TEXT NOT NULL, action TEXT NOT NULL, target TEXT NOT NULL,
                value REAL, priority INTEGER NOT NULL, state TEXT NOT NULL, message TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_commands_ts ON commands(ts);
            CREATE TABLE IF NOT EXISTS audit (
                ts INTEGER NOT NULL, source TEXT NOT NULL, actor TEXT NOT NULL,
                action TEXT NOT NULL, target TEXT NOT NULL, detail TEXT NOT NULL, result TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_audit_ts ON audit(ts);",
        ).map_err(|e| format!("初始化表失败: {e}"))?;
        Ok(Self {
            conn: Mutex::new(conn),
            retention_days,
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn insert_history(&self, ts: i64, inv_id: &str, row: &HistoryRow) -> Result<(), String> {
        let c = self.lock();
        c.execute(
            "INSERT INTO history(ts, inv_id, active_power, reactive_power, voltage, current, pf, energy_total) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![ts, inv_id, row.active_power_kw, row.reactive_power_kvar, row.voltage_v, row.current_a, row.power_factor, row.energy_total_kwh],
        ).map(|_| ()).map_err(|e| format!("写历史失败: {e}"))
    }

    pub fn insert_event(&self, e: &EventRecord) -> Result<(), String> {
        let data = e.data.as_ref().map(|v| v.to_string());
        let c = self.lock();
        c.execute(
            "INSERT INTO events(ts, level, kind, message, data) VALUES (?1,?2,?3,?4,?5)",
            params![e.ts, e.level, e.kind, e.message, data],
        )
        .map(|_| ())
        .map_err(|e| format!("写事件失败: {e}"))
    }

    pub fn upsert_command(&self, c: &CommandRecord) -> Result<(), String> {
        let db = self.lock();
        db.execute(
            "INSERT INTO commands(id, ts, finished_ts, source, action, target, value, priority, state, message)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)
             ON CONFLICT(id) DO UPDATE SET finished_ts=excluded.finished_ts, state=excluded.state, message=excluded.message",
            params![c.id, c.ts, c.finished_ts, c.source, c.action, c.target, c.value, c.priority, c.state, c.message],
        ).map(|_| ()).map_err(|e| format!("写命令记录失败: {e}"))
    }

    pub fn insert_audit(&self, a: &AuditRecord) -> Result<(), String> {
        let db = self.lock();
        db.execute(
            "INSERT INTO audit(ts, source, actor, action, target, detail, result) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![a.ts, a.source, a.actor, a.action, a.target, a.detail, a.result],
        ).map(|_| ()).map_err(|e| format!("写审计失败: {e}"))
    }

    pub fn recent_events(&self, limit: usize) -> Vec<EventRecord> {
        let db = self.lock();
        let mut stmt = match db.prepare("SELECT ts, level, kind, message, data FROM events ORDER BY ts DESC, rowid DESC LIMIT ?1") { Ok(s) => s, Err(_) => return Vec::new() };
        let rows = stmt.query_map(params![limit as i64], |r| {
            let data: Option<String> = r.get(4)?;
            Ok(EventRecord {
                ts: r.get(0)?,
                level: r.get(1)?,
                kind: r.get(2)?,
                message: r.get(3)?,
                data: data.and_then(|s| serde_json::from_str(&s).ok()),
            })
        });
        match rows {
            Ok(it) => it.filter_map(|r| r.ok()).collect(),
            Err(_) => Vec::new(),
        }
    }

    pub fn recent_commands(&self, limit: usize) -> Vec<CommandRecord> {
        let db = self.lock();
        let mut stmt = match db.prepare("SELECT id, ts, finished_ts, source, action, target, value, priority, state, message FROM commands ORDER BY ts DESC, rowid DESC LIMIT ?1") { Ok(s) => s, Err(_) => return Vec::new() };
        let rows = stmt.query_map(params![limit as i64], |r| {
            Ok(CommandRecord {
                id: r.get(0)?,
                ts: r.get(1)?,
                finished_ts: r.get(2)?,
                source: r.get(3)?,
                action: r.get(4)?,
                target: r.get(5)?,
                value: r.get(6)?,
                priority: r.get(7)?,
                state: r.get(8)?,
                message: r.get(9)?,
            })
        });
        match rows {
            Ok(it) => it.filter_map(|r| r.ok()).collect(),
            Err(_) => Vec::new(),
        }
    }

    pub fn recent_audit(&self, limit: usize) -> Vec<AuditRecord> {
        let db = self.lock();
        let mut stmt = match db.prepare("SELECT ts, source, actor, action, target, detail, result FROM audit ORDER BY ts DESC, rowid DESC LIMIT ?1") { Ok(s) => s, Err(_) => return Vec::new() };
        let rows = stmt.query_map(params![limit as i64], |r| {
            Ok(AuditRecord {
                ts: r.get(0)?,
                source: r.get(1)?,
                actor: r.get(2)?,
                action: r.get(3)?,
                target: r.get(4)?,
                detail: r.get(5)?,
                result: r.get(6)?,
            })
        });
        match rows {
            Ok(it) => it.filter_map(|r| r.ok()).collect(),
            Err(_) => Vec::new(),
        }
    }

    /// 查询聚合历史（inv_id="station"），按时间升序；用于趋势图。
    pub fn history_since(&self, since_ms: i64, limit: usize) -> Vec<HistoryRow> {
        let db = self.lock();
        let mut stmt = match db.prepare("SELECT ts, active_power, reactive_power, voltage, current, pf, energy_total FROM history WHERE inv_id='station' AND ts>=?1 ORDER BY ts ASC LIMIT ?2") { Ok(s) => s, Err(_) => return Vec::new() };
        let rows = stmt.query_map(params![since_ms, limit as i64], |r| {
            Ok(HistoryRow {
                ts: r.get(0)?,
                active_power_kw: r.get(1)?,
                reactive_power_kvar: r.get(2)?,
                voltage_v: r.get(3)?,
                current_a: r.get(4)?,
                power_factor: r.get(5)?,
                energy_total_kwh: r.get(6)?,
            })
        });
        match rows {
            Ok(it) => it.filter_map(|r| r.ok()).collect(),
            Err(_) => Vec::new(),
        }
    }

    pub fn prune(&self, now_ms: i64) -> Result<(usize, usize, usize, usize), String> {
        let cutoff = now_ms - self.retention_days as i64 * 86_400_000;
        let db = self.lock();
        let h = db
            .execute("DELETE FROM history WHERE ts < ?1", params![cutoff])
            .map_err(|e| e.to_string())?;
        let e = db
            .execute("DELETE FROM events WHERE ts < ?1", params![cutoff])
            .map_err(|e| e.to_string())?;
        let c = db
            .execute("DELETE FROM commands WHERE ts < ?1", params![cutoff])
            .map_err(|e| e.to_string())?;
        let a = db
            .execute("DELETE FROM audit WHERE ts < ?1", params![cutoff])
            .map_err(|e| e.to_string())?;
        Ok((h, e, c, a))
    }

    pub fn retention_days(&self) -> u32 {
        self.retention_days
    }

    #[cfg(test)]
    pub fn count_history(&self) -> i64 {
        self.lock()
            .query_row("SELECT COUNT(*) FROM history", [], |r| r.get(0))
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_db(name: &str) -> String {
        let p = std::env::temp_dir().join(format!(
            "pv-gw-test-{}-{}-{}.db",
            name,
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        p.to_string_lossy().to_string()
    }

    #[test]
    fn history_events_commands_and_prune() {
        let path = tmp_db("storage");
        let s = Storage::open(&path, 1).unwrap();
        let row = HistoryRow {
            ts: 1000,
            active_power_kw: 12.5,
            reactive_power_kvar: 1.0,
            voltage_v: 230.0,
            current_a: 20.0,
            power_factor: 0.99,
            energy_total_kwh: 100.0,
        };
        s.insert_history(1000, "station", &row).unwrap();
        s.insert_event(&EventRecord {
            ts: 1000,
            level: "info".into(),
            kind: "test".into(),
            message: "hello".into(),
            data: None,
        })
        .unwrap();
        s.upsert_command(&CommandRecord {
            id: "c1".into(),
            ts: 1000,
            finished_ts: None,
            source: "local".into(),
            action: "start".into(),
            target: "inv-01".into(),
            value: None,
            priority: 60,
            state: "pending".into(),
            message: "".into(),
        })
        .unwrap();
        s.insert_audit(&AuditRecord {
            ts: 1000,
            source: "local".into(),
            actor: "admin".into(),
            action: "start".into(),
            target: "inv-01".into(),
            detail: "ok".into(),
            result: "accepted".into(),
        })
        .unwrap();
        assert_eq!(s.recent_events(10).len(), 1);
        assert_eq!(s.recent_commands(10).len(), 1);
        assert_eq!(s.recent_audit(10).len(), 1);
        assert_eq!(s.history_since(0, 100).len(), 1);
        // 保留 1 天，插入 2 天前历史并清理
        s.insert_history(1000, "station", &row).unwrap();
        let now = 3 * 86_400_000i64;
        let (h, ..) = s.prune(now).unwrap();
        assert!(h >= 1, "old history pruned");
        let _ = std::fs::remove_file(&path);
    }
}

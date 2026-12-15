//! 用户认证: Argon2id 密码哈希 + 服务端会话表(Cookie 鉴权)。
//!
//! - 单用户起步(admin),密码 Argon2id 加盐哈希存 SQLite;
//! - 会话存服务端内存表(session_id → 用户/过期),登出即失效;
//!   WS 连接周期性校验会话,失效由服务端主动断开;
//! - 登录失败限速: 同一来源连续 5 次失败锁 60 秒;
//! - 机器通道(SCADA_GATEWAY_TOKEN)与本模块并存,由网关中间件统一判定。

use crate::scada_db::Database;
use argon2::password_hash::{rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use rand::Rng;
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const DEFAULT_USER: &str = "admin";
pub const DEFAULT_PASSWORD: &str = "hxzn@8888";
pub const SESSION_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
/// P2-38: 登录失败计数表上限 —— 超限淘汰最旧键,防 (ip, username) 组合
/// 被海量用户名撑大内存(单 IP 换用户名刷表)。
pub const MAX_FAIL_ENTRIES: usize = 4096;

// ---------------------------------------------------------------------------
// 密码哈希
// ---------------------------------------------------------------------------

pub fn hash_password(pwd: &str) -> Result<String, String> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(pwd.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| format!("密码哈希失败: {e}"))
}

pub fn verify_password(pwd: &str, hash: &str) -> bool {
    PasswordHash::new(hash)
        .ok()
        .and_then(|parsed| Argon2::default().verify_password(pwd.as_bytes(), &parsed).ok())
        .is_some()
}

/// 用户不存在时也走一遍 argon2(对一个固定的假哈希校验), 让"用户名不存在"与
/// "密码错误"两条路径耗时相近 —— 否则靠响应时间就能枚举有效用户名(2026-12 审计)。
fn verify_password_dummy(pwd: &str) {
    // 现算一个真实的 argon2 哈希(只做一次)再校验, 这样参数与真实校验完全一致,
    // 耗时才对齐; 该哈希不对应任何账户。
    static DUMMY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let h = DUMMY.get_or_init(|| hash_password("iec104sim-dummy-password-never-matches").unwrap_or_default());
    if !h.is_empty() {
        let _ = verify_password(pwd, h);
    }
}

// ---------------------------------------------------------------------------
// 会话
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct Session {
    username: String,
    expires_at: Instant,
    /// 登录时是否仍在使用默认密码(未改密前拒绝配置写/遥控)。
    default_pwd: bool,
}

pub struct AuthManager {
    db: Arc<Database>,
    sessions: RwLock<HashMap<String, Session>>,
    /// 登录限速: (ip, username) → (失败次数, 最近失败时刻)。
    /// 连续 5 次失败锁 60 秒;gc 清理超 1 小时未活动的项;
    /// P2-38: 表容量封顶 MAX_FAIL_ENTRIES,超限淘汰最旧键。
    fails: RwLock<HashMap<(String, String), (u32, Instant)>>,
    /// 同一 IP 的总失败次数(跨用户名): 防止换着用户名刷 argon2 烧 CPU
    /// (每个用户名 5 次/分 的限制拦不住"每个用户名试 5 次就换下一个")。
    fails_by_ip: RwLock<HashMap<String, (u32, Instant)>>,
}

/// 单 (ip, username) 60 秒内最多失败次数。
const MAX_FAILS_PER_KEY: u32 = 5;
/// 单 IP 60 秒内总失败次数上限(跨用户名)。
const MAX_FAILS_PER_IP: u32 = 30;
const FAIL_WINDOW: Duration = Duration::from_secs(60);

impl AuthManager {
    pub fn new(db: Arc<Database>) -> Arc<Self> {
        let am = Arc::new(Self {
            db,
            sessions: RwLock::new(HashMap::new()),
            fails: RwLock::new(HashMap::new()),
            fails_by_ip: RwLock::new(HashMap::new()),
        });
        am.ensure_default_user();
        am
    }

    /// 首次启动(users 表为空)时种入默认用户 admin / hxzn@8888。
    fn ensure_default_user(&self) {
        let empty = self
            .db
            .get_setting("__users_seeded")
            .ok()
            .flatten()
            .is_none();
        if !empty {
            // 兼容: 用查询判断
        }
        let has_user = self
            .db
            .conn
            .lock()
            .map(|c| {
                c.query_row("SELECT COUNT(*) FROM users", [], |r| r.get::<_, i64>(0))
                    .unwrap_or(0)
            })
            .unwrap_or(0)
            > 0;
        if !has_user {
            if let Ok(h) = hash_password(DEFAULT_PASSWORD) {
                let _ = self.db.conn.lock().map(|c| {
                    c.execute(
                        "INSERT INTO users (username, password_hash, created_at) VALUES (?1, ?2, ?3)",
                        rusqlite::params![DEFAULT_USER, h, chrono::Utc::now().to_rfc3339()],
                    )
                });
                log::info!("已创建默认用户 admin(初始密码见部署文档)");
            }
        }
    }

    /// 记一次登录失败: 更新 (ip, username) 与 ip 两级计数并封顶淘汰。
    fn note_failure(&self, ip: &str, username: &str) {
        let mut fails = self.fails.write().unwrap();
        let key = (ip.to_string(), username.to_string());
        let e = fails.entry(key).or_insert((0, Instant::now()));
        e.0 += 1;
        e.1 = Instant::now();
        // P2-38: 表容量上限 —— (ip, username) 组合可被海量用户名撑大,
        // 超限淘汰最旧一条(刚写入的是最新,不会被误删)。
        if fails.len() > MAX_FAIL_ENTRIES {
            if let Some(oldest_key) = fails
                .iter()
                .min_by_key(|(_, (_, last))| *last)
                .map(|(k, _)| k.clone())
            {
                fails.remove(&oldest_key);
            }
        }
        drop(fails);
        let mut by_ip = self.fails_by_ip.write().unwrap();
        let e = by_ip.entry(ip.to_string()).or_insert((0, Instant::now()));
        e.0 += 1;
        e.1 = Instant::now();
        if by_ip.len() > MAX_FAIL_ENTRIES {
            if let Some(oldest) = by_ip.iter().min_by_key(|(_, (_, last))| *last).map(|(k, _)| k.clone()) {
                by_ip.remove(&oldest);
            }
        }
    }

    /// 校验用户名密码;成功返回 session_id。
    /// 失败限速: 单 (ip, username) 5 次/60 秒;单 IP 30 次/60 秒(跨用户名)。
    pub fn login(&self, ip: &str, username: &str, password: &str) -> Result<String, String> {
        // 限速检查
        {
            let fails = self.fails.read().unwrap();
            let key = (ip.to_string(), username.to_string());
            if let Some((n, last)) = fails.get(&key) {
                if *n >= MAX_FAILS_PER_KEY && last.elapsed() < FAIL_WINDOW {
                    return Err(format!(
                        "登录失败次数过多,请 {} 秒后再试",
                        (FAIL_WINDOW.as_secs() - last.elapsed().as_secs()).max(1)
                    ));
                }
            }
            if let Some((n, last)) = self.fails_by_ip.read().unwrap().get(ip) {
                if *n >= MAX_FAILS_PER_IP && last.elapsed() < FAIL_WINDOW {
                    return Err(format!(
                        "该来源登录失败过于频繁,请 {} 秒后再试",
                        (FAIL_WINDOW.as_secs() - last.elapsed().as_secs()).max(1)
                    ));
                }
            }
        }
        let hash: Option<String> = self
            .db
            .conn
            .lock()
            .map_err(|e| e.to_string())?
            .query_row(
                "SELECT password_hash FROM users WHERE username=?1",
                rusqlite::params![username],
                |r| r.get(0),
            )
            .ok();
        let ok = match hash.as_deref() {
            Some(h) => verify_password(password, h),
            None => {
                // 与"密码错误"路径耗时对齐(防用户名枚举计时侧信道)。
                verify_password_dummy(password);
                false
            }
        };
        if !ok {
            self.note_failure(ip, username);
            return Err("用户名或密码错误".into());
        }
        self.fails.write().unwrap().remove(&(ip.to_string(), username.to_string()));
        self.fails_by_ip.write().unwrap().remove(ip);

        // 签发会话(票据即 session_id,可作 Bearer 用于桌面壳跨源访问)。
        let default_pwd = self.using_default_password(username);
        let sid: String = (0..32)
            .map(|_| rand::thread_rng().sample(rand::distr::Alphanumeric) as char)
            .collect();
        self.sessions.write().unwrap().insert(
            sid.clone(),
            Session { username: username.to_string(), expires_at: Instant::now() + SESSION_TTL, default_pwd },
        );
        Ok(sid)
    }

    /// 校验会话(滑动续期);返回 (用户名, 是否默认密码)。
    pub fn validate_session(&self, sid: &str) -> Option<(String, bool)> {
        let mut sessions = self.sessions.write().unwrap();
        let s = sessions.get_mut(sid)?;
        if Instant::now() >= s.expires_at {
            sessions.remove(sid);
            return None;
        }
        s.expires_at = Instant::now() + SESSION_TTL;
        Some((s.username.clone(), s.default_pwd))
    }

    /// 登出: 删除会话。
    pub fn logout(&self, sid: &str) {
        self.sessions.write().unwrap().remove(sid);
    }

    /// 修改密码(须登录态;校验旧密码)。
    /// P0-8: 复杂度从「仅 ≥6 位」提升为「≥8 位且同时含字母和数字」。
    pub fn change_password(&self, username: &str, old: &str, new: &str) -> Result<(), String> {
        if new.chars().count() < 8 {
            return Err("新密码至少 8 位".into());
        }
        let has_letter = new.chars().any(|c| c.is_ascii_alphabetic());
        let has_digit = new.chars().any(|c| c.is_ascii_digit());
        if !(has_letter && has_digit) {
            return Err("新密码须同时包含字母和数字".into());
        }
        let hash: Option<String> = self
            .db
            .conn
            .lock()
            .map_err(|e| e.to_string())?
            .query_row(
                "SELECT password_hash FROM users WHERE username=?1",
                rusqlite::params![username],
                |r| r.get(0),
            )
            .ok();
        let cur = hash.ok_or("用户不存在")?;
        if !verify_password(old, &cur) {
            return Err("旧密码不正确".into());
        }
        let new_hash = hash_password(new)?;
        self.db
            .conn
            .lock()
            .map_err(|e| e.to_string())?
            .execute(
                "UPDATE users SET password_hash=?1 WHERE username=?2",
                rusqlite::params![new_hash, username],
            )
            .map_err(|e| e.to_string())?;
        // 改密成功: 该用户全部既有会话解除 default_pwd 限制,
        // 避免"已改密仍 403/提示失真"。
        self.sessions.write().unwrap().iter_mut().for_each(|(_, s)| {
            if s.username == username {
                s.default_pwd = false;
            }
        });
        Ok(())
    }

    /// 当前是否仍在使用默认密码。
    pub fn using_default_password(&self, username: &str) -> bool {
        let hash: Option<String> = self
            .db
            .conn
            .lock()
            .ok()
            .and_then(|c| {
                c.query_row(
                    "SELECT password_hash FROM users WHERE username=?1",
                    rusqlite::params![username],
                    |r| r.get(0),
                )
                .ok()
            });
        hash.map(|h| verify_password(DEFAULT_PASSWORD, &h)).unwrap_or(false)
    }

    /// 会话总数(状态展示用)。
    pub fn session_count(&self) -> usize {
        self.sessions.read().unwrap().len()
    }

    /// 清理过期会话 + 超 1 小时未活动的限速记录(由网关周期任务调用)。
    pub fn gc(&self) {
        let now = Instant::now();
        self.sessions.write().unwrap().retain(|_, s| now < s.expires_at);
        self.fails.write().unwrap().retain(|_, (_, last)| last.elapsed() < Duration::from_secs(3600));
    }

    /// 时间戳辅助(日志)。
    #[allow(dead_code)]
    fn now_ms() -> u128 {
        SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis()
    }
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_hash_roundtrip() {
        let h = hash_password("hxzn@8888").unwrap();
        assert!(verify_password("hxzn@8888", &h));
        assert!(!verify_password("wrong", &h));
        assert!(!h.contains("hxzn@8888"), "哈希不得含明文");
    }

    #[test]
    fn session_lifecycle() {
        let db = Arc::new(Database::open_in_memory().unwrap());
        let am = AuthManager::new(db);
        // 默认用户已种入
        let sid = am.login("127.0.0.1", "admin", "hxzn@8888").unwrap();
        assert_eq!(am.validate_session(&sid), Some(("admin".into(), true)), "默认密码会话应标记 default_pwd");
        am.logout(&sid);
        assert_eq!(am.validate_session(&sid), None, "登出后会话立即失效");
    }

    #[test]
    fn login_unknown_user_still_costs_argon2_time() {
        use std::time::Instant;
        let db = Arc::new(Database::open(std::env::temp_dir().join(format!("auth_dummy_{}.db", std::process::id()))).unwrap());
        let auth = AuthManager::new(db);
        // 已知用户错密码
        let t0 = Instant::now();
        let _ = auth.login("1.1.1.1", "admin", "wrong-password");
        let known = t0.elapsed();
        // 未知用户: 也必须走一遍 argon2(耗时同量级, 否则可枚举用户名)
        let t1 = Instant::now();
        let _ = auth.login("1.1.1.2", "no-such-user-xyz", "wrong-password");
        let unknown = t1.elapsed();
        assert!(
            unknown.as_millis() >= known.as_millis() / 2 && unknown.as_millis() >= 1,
            "未知用户路径耗时应与已知用户同量级(known={known:?}, unknown={unknown:?})"
        );
    }

    #[test]
    fn login_rate_limit() {
        let db = Arc::new(Database::open_in_memory().unwrap());
        let am = AuthManager::new(db);
        for _ in 0..5 {
            assert!(am.login("10.0.0.1", "admin", "bad").is_err());
        }
        // 第 6 次被锁定
        assert!(am.login("10.0.0.1", "admin", "bad").unwrap_err().contains("次数过多"));
        // 正确密码也被锁(同源同用户)
        assert!(am.login("10.0.0.1", "admin", "hxzn@8888").is_err());
        // 其他来源不受影响
        assert!(am.login("10.0.0.2", "admin", "hxzn@8888").is_ok());
    }

    /// P2-38: fails 表容量上限 —— 海量 (ip, username) 组合不撑大内存,
    /// 超限淘汰最旧键,最近键保留。
    #[test]
    fn login_fail_table_bounded() {
        let db = Arc::new(Database::open_in_memory().unwrap());
        let am = AuthManager::new(db);
        // 灌入超过上限的不同 (ip, username) 失败组合(每个键独立计数)。
        // 直接灌计数(login 每次失败都要跑 argon2, 4160 次会跑几分钟;
        // 这里要测的是"表封顶+淘汰", 与 argon2 无关)。
        for i in 0..(MAX_FAIL_ENTRIES + 64) {
            let ip = format!("10.0.{}.{}", i / 250, i % 250);
            let user = format!("u{i}");
            am.note_failure(&ip, &user);
        }
        let n = am.fails.read().unwrap().len();
        assert!(n <= MAX_FAIL_ENTRIES, "fails 表不得超上限,实际 {n}");
        let fails = am.fails.read().unwrap();
        // 最旧键(首个灌入的 u0)应已被淘汰,最近键仍保留。
        assert!(
            !fails.contains_key(&("10.0.0.0".to_string(), "u0".to_string())),
            "最旧键应被淘汰"
        );
        let last_i = MAX_FAIL_ENTRIES + 63;
        assert!(
            fails.contains_key(&(
                format!("10.0.{}.{}", last_i / 250, last_i % 250),
                format!("u{last_i}")
            )),
            "最近键应保留"
        );
    }

    #[test]
    fn change_password_flow() {
        let db = Arc::new(Database::open_in_memory().unwrap());
        let am = AuthManager::new(db);
        assert!(am.change_password("admin", "wrong", "newpass1").is_err());
        // 改密前登录的会话带 default_pwd 标记
        let sid = am.login("127.0.0.1", "admin", "hxzn@8888").unwrap();
        assert_eq!(am.validate_session(&sid), Some(("admin".into(), true)));
        am.change_password("admin", "hxzn@8888", "newpass1").unwrap();
        // 改密成功后: 旧密码失效、既有会话立即解除 default_pwd 限制
        assert!(am.login("127.0.0.1", "admin", "hxzn@8888").is_err());
        assert!(am.login("127.0.0.1", "admin", "newpass1").is_ok());
        assert_eq!(am.validate_session(&sid), Some(("admin".into(), false)), "改密后既有会话不再被 403 拦");
    }

    /// P0-8 回归: 口令复杂度 ≥8 位且同时含字母和数字。
    #[test]
    fn change_password_complexity_policy() {
        let db = Arc::new(Database::open_in_memory().unwrap());
        let am = AuthManager::new(db);
        // 太短(<8)
        assert!(am.change_password("admin", "hxzn@8888", "abc1234").is_err(), "7 位应拒绝");
        // 长度够但纯数字
        assert!(am.change_password("admin", "hxzn@8888", "12345678").is_err(), "纯数字应拒绝");
        // 长度够但纯字母
        assert!(am.change_password("admin", "hxzn@8888", "abcdefgh").is_err(), "纯字母应拒绝");
        // 长度够且含字母+数字 → 通过(改密成功)
        assert!(am.change_password("admin", "hxzn@8888", "scada2026x").is_ok(), "含字母数字应通过");
        assert!(am.login("127.0.0.1", "admin", "hxzn@8888").is_err(), "旧密码应失效");
        assert!(am.login("127.0.0.1", "admin", "scada2026x").is_ok());
    }
}

//! IEC 60870-5-102 **标准 ASDU 层**(电能量累计量)。
//!
//! 与 [`crate::iec102`](私有方言:RRI 2 字节 + 每对象 CP56)不同,这里是标准布局:
//!
//! ```text
//! type(1) | VSQ(1) | cause(1) | common address(1|2) | record address(1) | objects ... | [time a(5)]
//! ```
//!
//! 对象(`M_IT_TA_2..M_IT_TM_2`):
//! ```text
//! 信息对象地址(1) | 累计值(2/3/4 字节小端) | 质量描述符(1) | [签名(1)]
//! ```
//! 整条 ASDU 末尾一个**公共时标** `time a`(CP40Time2a,5 字节)。
//!
//! 依据(可与 `docs/IEC102_FT12.md` 对照):
//! - 参考实现 `github.com/otfabric/go-iec60870-5/iec102`(MIT):`asdu.go` / `bodies.go` / `time.go` / `types.go`;
//! - 其转引的 Beckhoff TS650x 手册(§3.2 报文结构、§4.25 累计量/单点布局、§9.1.8 记录地址、
//!   §9.1.10 类型标识、§9.1.11 传送原因、§9.1.12/13 时标)。
//!
//! 覆盖范围(诚实边界):本文件只编解码 **累计量(2..13)**、**单点带时标(1)** 与
//! **读命令(100..123)**;其余类型(70 M_EI_NA_2 / 71 / 72 / 私有类型)原样保留为
//! [`Body::Raw`],可原字节回写。签名不做校验(手册未定义算法)。

pub const SIZE_TIME_A: usize = 5;
pub const SIZE_TIME_B: usize = 7;
/// 单帧可容纳的最大 ASDU(FT1.2 L 上限 255 − 控制域 1 − 链路地址 1)。
pub const MAX_ASDU: usize = 253;

// ---------------------------------------------------------------------------
// 传送原因(cause,1 字节)
// ---------------------------------------------------------------------------
pub mod cause {
    pub const SPONTANEOUS: u8 = 3;
    pub const INITIALIZED: u8 = 4;
    pub const REQUEST: u8 = 5;
    pub const ACTIVATION: u8 = 6;
    pub const ACTIVATION_CON: u8 = 7;
    pub const DEACTIVATION: u8 = 8;
    pub const DEACTIVATION_CON: u8 = 9;
    pub const ACTIVATION_TERM: u8 = 10;
    pub const NO_RECORD: u8 = 13;
    pub const UNKNOWN_TYPE: u8 = 14;
    pub const UNKNOWN_RECORD_NUM: u8 = 15;
    pub const UNKNOWN_RECORD_ADDR: u8 = 16;
    pub const NO_OBJECT: u8 = 17;
    pub const NO_PERIOD: u8 = 18;
    pub const NEGATIVE: u8 = 0x40;
    pub const TEST: u8 = 0x80;

    /// 去掉 P/N 与 T 位的 cause 本体。
    pub fn code(c: u8) -> u8 {
        c & 0x3F
    }
    pub fn negative(c: u8) -> bool {
        c & NEGATIVE != 0
    }
    pub fn test(c: u8) -> bool {
        c & TEST != 0
    }
    /// 拒绝:P/N 置位,或 cause 落在 13..=18。
    pub fn refusal(c: u8) -> bool {
        negative(c) || (13..=18).contains(&code(c))
    }
}

// ---------------------------------------------------------------------------
// 记录地址(record address,1 字节)
// ---------------------------------------------------------------------------
pub mod record {
    pub const DEFAULT: u8 = 0;
    pub const ACCOUNTING_PERIOD: u8 = 1;
    pub const PERIOD1: u8 = 11;
    pub const PERIOD2: u8 = 12;
    pub const PERIOD3: u8 = 13;
    pub const DAILY1: u8 = 21;
    pub const DAILY2: u8 = 22;
    pub const DAILY3: u8 = 23;
    pub const MONTHLY1: u8 = 31;
    pub const MONTHLY2: u8 = 32;
    pub const MONTHLY3: u8 = 33;
    pub const YEARLY1: u8 = 41;
    pub const YEARLY2: u8 = 42;
    pub const YEARLY3: u8 = 43;
    pub const OLDEST_SINGLE: u8 = 50;
    pub const ALL_SINGLE: u8 = 51;
    pub const SINGLE_PART1: u8 = 52;
    pub const PRIVATE_START: u8 = 128;
}

// ---------------------------------------------------------------------------
// 类型标识
// ---------------------------------------------------------------------------
pub mod type_id {
    use super::{SIZE_TIME_A};
    pub const M_SP_TA_2: u8 = 1;
    pub const M_IT_TA_2: u8 = 2;
    pub const M_IT_TB_2: u8 = 3;
    pub const M_IT_TC_2: u8 = 4;
    pub const M_IT_TD_2: u8 = 5;
    pub const M_IT_TE_2: u8 = 6;
    pub const M_IT_TF_2: u8 = 7;
    pub const M_IT_TG_2: u8 = 8;
    pub const M_IT_TH_2: u8 = 9;
    pub const M_IT_TI_2: u8 = 10;
    pub const M_IT_TK_2: u8 = 11;
    pub const M_IT_TL_2: u8 = 12;
    pub const M_IT_TM_2: u8 = 13;
    pub const M_EI_NA_2: u8 = 70;
    pub const P_MP_NA_2: u8 = 71;
    pub const M_TI_TA_2: u8 = 72;
    pub const C_RD_NA_2: u8 = 100;
    pub const C_SP_NA_2: u8 = 101;
    pub const C_SP_NB_2: u8 = 102;
    pub const C_TI_NA_2: u8 = 103;
    pub const C_CI_NA_2: u8 = 104;
    pub const C_CI_NB_2: u8 = 105;
    pub const C_CI_NC_2: u8 = 106;
    pub const C_CI_ND_2: u8 = 107;
    pub const C_CI_NE_2: u8 = 108;
    pub const C_CI_NF_2: u8 = 109;
    pub const C_CI_NG_2: u8 = 110;
    pub const C_CI_NH_2: u8 = 111;
    pub const C_CI_NI_2: u8 = 112;
    pub const C_CI_NK_2: u8 = 113;
    pub const C_CI_NL_2: u8 = 114;
    pub const C_CI_NM_2: u8 = 115;
    pub const C_CI_NN_2: u8 = 116;
    pub const C_CI_NO_2: u8 = 117;
    pub const C_CI_NP_2: u8 = 118;
    pub const C_CI_NQ_2: u8 = 119;
    pub const C_CI_NR_2: u8 = 120;
    pub const C_CI_NS_2: u8 = 121;
    pub const C_CI_NT_2: u8 = 122;
    pub const C_CI_NU_2: u8 = 123;

    /// 累计量类型 M_IT_TA_2..M_IT_TM_2 → 计数值字节宽度(4/3/2)。
    pub fn integrated_total_width(t: u8) -> Option<usize> {
        if (M_IT_TA_2..=M_IT_TM_2).contains(&t) {
            Some(4 - ((t - M_IT_TA_2) % 3) as usize)
        } else {
            None
        }
    }

    /// 读命令类型 → 对象区长度(字节);None = 不是读命令。
    /// 依据参考实现 `readLen()`(Beckhoff §4.22.6~4.22.29)。
    pub fn read_body_len(t: u8) -> Option<usize> {
        match t {
            C_RD_NA_2 | C_SP_NA_2 | C_TI_NA_2 => Some(0),
            C_SP_NB_2 => Some(2 * SIZE_TIME_A),
            C_CI_NA_2 | C_CI_NE_2 | C_CI_NI_2 | C_CI_NN_2 => Some(0),            // 最老周期
            C_CI_NB_2 | C_CI_NF_2 | C_CI_NK_2 | C_CI_NO_2 => Some(2),            // 地址范围
            C_CI_NC_2 | C_CI_NG_2 | C_CI_NL_2 | C_CI_NP_2 => Some(SIZE_TIME_A),  // 指定周期
            C_CI_ND_2 | C_CI_NH_2 | C_CI_NM_2 | C_CI_NQ_2 => Some(2 + SIZE_TIME_A), // 周期+范围
            C_CI_NR_2 | C_CI_NS_2 | C_CI_NT_2 | C_CI_NU_2 => Some(2 + 2 * SIZE_TIME_A), // 时间范围
            _ => None,
        }
    }

    pub fn name(t: u8) -> &'static str {
        match t {
            M_SP_TA_2 => "M_SP_TA_2",
            2 => "M_IT_TA_2", 3 => "M_IT_TB_2", 4 => "M_IT_TC_2",
            5 => "M_IT_TD_2", 6 => "M_IT_TE_2", 7 => "M_IT_TF_2",
            8 => "M_IT_TG_2", 9 => "M_IT_TH_2", 10 => "M_IT_TI_2",
            11 => "M_IT_TK_2", 12 => "M_IT_TL_2", 13 => "M_IT_TM_2",
            M_EI_NA_2 => "M_EI_NA_2",
            P_MP_NA_2 => "P_MP_NA_2",
            M_TI_TA_2 => "M_TI_TA_2",
            C_RD_NA_2 => "C_RD_NA_2",
            C_SP_NA_2 => "C_SP_NA_2",
            C_SP_NB_2 => "C_SP_NB_2",
            C_TI_NA_2 => "C_TI_NA_2",
            104 => "C_CI_NA_2", 105 => "C_CI_NB_2", 106 => "C_CI_NC_2", 107 => "C_CI_ND_2",
            108 => "C_CI_NE_2", 109 => "C_CI_NF_2", 110 => "C_CI_NG_2", 111 => "C_CI_NH_2",
            112 => "C_CI_NI_2", 113 => "C_CI_NK_2", 114 => "C_CI_NL_2", 115 => "C_CI_NM_2",
            116 => "C_CI_NN_2", 117 => "C_CI_NO_2", 118 => "C_CI_NP_2", 119 => "C_CI_NQ_2",
            120 => "C_CI_NR_2", 121 => "C_CI_NS_2", 122 => "C_CI_NT_2", 123 => "C_CI_NU_2",
            _ => "未知类型",
        }
    }
}

// ---------------------------------------------------------------------------
// 时标
// ---------------------------------------------------------------------------

/// `time a` = CP40Time2a(5 字节):分/时/日+周/月/年 + 费率标志。
///
/// ```text
/// b0: minute(0-5) | TIS(0x40) | IV(0x80)
/// b1: hour(0-4)   | Res1(5-6) | SU(0x80)
/// b2: day(0-4)    | weekday(5-7, 1=周一..7=周日)
/// b3: month(0-3)  | ETI(4-5)  | PTI(6-7)
/// b4: year(0-6, 00..99) | Res2(0x80)
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TimeA {
    pub minute: u8,
    pub hour: u8,
    pub day: u8,
    /// 1=周一 .. 7=周日,0 未用。
    pub weekday: u8,
    pub month: u8,
    /// 世纪内年份 0..99(读作 2000+year)。
    pub year: u8,
    /// IV:时标无效。
    pub invalid: bool,
    /// TIS:费率信息开关(分字节 bit6)。
    pub tis: bool,
    /// SU:夏令时(时字节 bit7)。
    pub summer_time: bool,
    /// 电价费率 0..3(月字节 bits4-5)。
    pub eti: u8,
    /// 功率费率 0..3(月字节 bits6-7)。
    pub pti: u8,
}

impl TimeA {
    pub fn encode(&self) -> [u8; SIZE_TIME_A] {
        let mut b0 = self.minute & 0x3F;
        if self.tis { b0 |= 0x40; }
        if self.invalid { b0 |= 0x80; }
        let mut b1 = self.hour & 0x1F;
        if self.summer_time { b1 |= 0x80; }
        let b2 = (self.day & 0x1F) | ((self.weekday & 0x07) << 5);
        let b3 = (self.month & 0x0F) | ((self.eti & 0x03) << 4) | ((self.pti & 0x03) << 6);
        let b4 = self.year & 0x7F;
        [b0, b1, b2, b3, b4]
    }

    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() < SIZE_TIME_A {
            return None;
        }
        Some(Self {
            minute: b[0] & 0x3F,
            tis: b[0] & 0x40 != 0,
            invalid: b[0] & 0x80 != 0,
            hour: b[1] & 0x1F,
            summer_time: b[1] & 0x80 != 0,
            day: b[2] & 0x1F,
            weekday: (b[2] >> 5) & 0x07,
            month: b[3] & 0x0F,
            eti: (b[3] >> 4) & 0x03,
            pti: (b[3] >> 6) & 0x03,
            year: b[4] & 0x7F,
        })
    }

    /// 由 UTC 时刻构造(按 UTC 墙钟取字段;SU 按 UTC 无夏令时恒 false)。
    pub fn from_utc(t: chrono::DateTime<chrono::Utc>) -> Self {
        use chrono::{Datelike, Timelike};
        let y = t.year();
        let wd = {
            let w = t.weekday().number_from_monday() as u8; // 1..=7
            w
        };
        Self {
            minute: t.minute() as u8,
            hour: t.hour() as u8,
            day: t.day() as u8,
            weekday: wd,
            month: t.month() as u8,
            year: (y - 2000).div_euclid(1).rem_euclid(100) as u8,
            invalid: !(2000..=2099).contains(&y),
            tis: false,
            summer_time: false,
            eti: 0,
            pti: 0,
        }
    }

    /// 转 UTC;字段不构成合法日期时返回 None。
    pub fn to_utc(&self) -> Option<chrono::DateTime<chrono::Utc>> {
        use chrono::{NaiveDate, TimeZone, Utc};
        if self.month == 0 || self.day == 0 || self.hour > 23 || self.minute > 59 || self.year > 99 {
            return None;
        }
        let d = NaiveDate::from_ymd_opt(2000 + self.year as i32, self.month as u32, self.day as u32)?;
        let ndt = d.and_hms_opt(self.hour as u32, self.minute as u32, 0)?;
        Some(Utc.from_utc_datetime(&ndt))
    }
}

/// `time b` = CP56Time2b(7 字节):毫秒(10 位)+ 秒(6 位)组成的字 + 5 字节 `time a`。
///
/// 注意:与 IEC 60870-5-4 的 CP56Time2a **不同**——不是 `秒*1000+毫秒`,而是
/// bits0-9 = 毫秒(0..999)、bits10-15 = 秒(0..59)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TimeB {
    pub millisecond: u16,
    pub second: u8,
    pub time_a: TimeA,
}

impl TimeB {
    pub fn encode(&self) -> [u8; SIZE_TIME_B] {
        let w = (self.millisecond & 0x3FF) | ((self.second as u16 & 0x3F) << 10);
        let a = self.time_a.encode();
        [w as u8, (w >> 8) as u8, a[0], a[1], a[2], a[3], a[4]]
    }

    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() < SIZE_TIME_B {
            return None;
        }
        let w = u16::from_le_bytes([b[0], b[1]]);
        Some(Self {
            millisecond: w & 0x3FF,
            second: ((w >> 10) & 0x3F) as u8,
            time_a: TimeA::decode(&b[2..7])?,
        })
    }

    pub fn from_utc(t: chrono::DateTime<chrono::Utc>) -> Self {
        use chrono::Timelike;
        Self {
            millisecond: (t.nanosecond() / 1_000_000) as u16,
            second: t.second() as u8,
            time_a: TimeA::from_utc(t),
        }
    }

    pub fn to_utc(&self) -> Option<chrono::DateTime<chrono::Utc>> {
        use chrono::{NaiveDate, TimeZone, Utc};
        let a = self.time_a;
        if a.month == 0 || a.day == 0 || a.hour > 23 || a.minute > 59 || self.second > 59 || a.year > 99 {
            return None;
        }
        let d = NaiveDate::from_ymd_opt(2000 + a.year as i32, a.month as u32, a.day as u32)?;
        let ndt = d.and_hms_milli_opt(a.hour as u32, a.minute as u32, self.second as u32, self.millisecond as u32)?;
        Some(Utc.from_utc_datetime(&ndt))
    }
}

// ---------------------------------------------------------------------------
// 对象
// ---------------------------------------------------------------------------

/// 质量描述符(累计量后的 1 字节):IV 0x80 | CA 0x40 | CY 0x20 | 序号 bits0-4。
pub mod quality {
    pub const INVALID: u8 = 0x80;
    pub const ADJUSTED: u8 = 0x40;
    pub const CARRY: u8 = 0x20;
    pub fn seq(q: u8) -> u8 { q & 0x1F }
    pub fn invalid(q: u8) -> bool { q & INVALID != 0 }
    pub fn adjusted(q: u8) -> bool { q & ADJUSTED != 0 }
    pub fn carry(q: u8) -> bool { q & CARRY != 0 }
}

/// 一个累计量信息对象(M_IT_TA_2..M_IT_TM_2)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntegratedTotal {
    /// 信息对象地址(1 字节)。
    pub addr: u8,
    pub value: u32,
    /// 质量描述符(见 [`quality`])。
    pub quality: u8,
    /// 可选签名(仅 signed 报文里有效)。
    pub signature: u8,
}

/// 一个单点信息对象(M_SP_TA_2)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SinglePoint {
    pub addr: u8,
    pub on: bool,
    /// SPQ:0 未指定,1..127 厂商自定义。
    pub qualifier: u8,
    pub time: TimeB,
}

/// 读命令(100..123)。哪些字段有效取决于类型,见 [`type_id::read_body_len`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReadRequest {
    pub type_id: u8,
    pub first: u8,
    pub last: u8,
    pub from: TimeA,
    pub to: TimeA,
}

/// ASDU 信息体。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    /// M_IT_TA_2..M_IT_TM_2:累计量 + 公共 `time a`。
    IntegratedTotals {
        totals: Vec<IntegratedTotal>,
        signed: bool,
        time: TimeA,
    },
    /// M_SP_TA_2:单点带 `time b`。
    SinglePoints(Vec<SinglePoint>),
    /// P_MP_NA_2 (71): 积分计量装置的制造厂/产品规格(6 字节:
    /// 标准版本 1 字节 + 厂商代码 1 字节 + 产品代码 4 字节小端)。
    /// 布局来源: 参考实现 gisce/iec870ree(置信度低, 手册未定义)。
    ProductSpec(ProductSpec),
    /// M_TI_TA_2 (72): 积分计量装置当前系统时间(1 × `time b`)。
    SystemTime(TimeB),
    /// 读命令 100..123。
    Read(ReadRequest),
    /// 其他类型/无法解释:原字节保留。
    Raw(Vec<u8>),
}

/// P_MP_NA_2 的产品规格体(6 字节)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProductSpec {
    /// 标准版本(部分实现按 month(低4位)+year(高4位)解释, 见参考实现注释)。
    pub standard: u8,
    /// 厂商代码。
    pub manufacturer: u8,
    /// 产品代码(4 字节小端)。
    pub product: u32,
}

/// 一条 102 ASDU。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asdu {
    pub type_id: u8,
    pub vsq_sq: bool,
    /// 传送原因(1 字节,含 P/N bit6、T bit7)。
    pub cause: u8,
    pub common_address: u16,
    /// 记录地址。
    pub record: u8,
    pub body: Body,
}

/// 编解码系统参数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Params {
    /// 公共地址长度:1 或 2 字节(Beckhoff/REE/实测报文均为 2)。
    pub common_addr_size: u8,
}

impl Default for Params {
    fn default() -> Self {
        Self { common_addr_size: 2 }
    }
}

impl Params {
    pub fn header_size(&self) -> usize {
        4 + self.common_addr_size as usize
    }
    fn ca(&self) -> usize {
        if self.common_addr_size == 2 { 2 } else { 1 }
    }
}

/// ASDU 头长度(含记录地址)。
pub fn header_size(p: Params) -> usize {
    p.header_size()
}

/// 请求应答是否"镜像"该请求(同类型 + 同公共地址 + 同记录地址)。
/// 参考实现 `ASDU.Mirrors`:102 无事务号,只靠这三个字段认领应答。
pub fn mirrors(answer: &Asdu, request: &Asdu) -> bool {
    answer.type_id == request.type_id
        && answer.common_address == request.common_address
        && answer.record == request.record
}

/// 编码一条 ASDU。
pub fn encode(a: &Asdu, p: Params) -> Result<Vec<u8>, String> {
    if p.common_addr_size != 1 && p.common_addr_size != 2 {
        return Err(format!("公共地址长度非法: {}", p.common_addr_size));
    }
    if p.common_addr_size == 1 && a.common_address > 0xFF {
        return Err(format!("公共地址 {} 放不进 1 字节", a.common_address));
    }
    let mut out = Vec::with_capacity(32);
    let (vsq, body_bytes) = match &a.body {
        Body::IntegratedTotals { totals, signed, time } => {
            let width = type_id::integrated_total_width(a.type_id)
                .ok_or_else(|| format!("类型 {} 不是累计量", a.type_id))?;
            let mut v = Vec::with_capacity(totals.len() * (width + 2) + SIZE_TIME_A);
            for t in totals {
                if width < 4 && t.value >= (1u32 << (8 * width)) {
                    return Err(format!("累计值 {} 放不进 {width} 字节(对象 {})", t.value, t.addr));
                }
                v.push(t.addr);
                v.extend_from_slice(&t.value.to_le_bytes()[..width]);
                v.push(t.quality);
                if *signed {
                    v.push(t.signature);
                }
            }
            v.extend_from_slice(&time.encode());
            ((totals.len() as u8) & 0x7F, v)
        }
        Body::SinglePoints(pts) => {
            if a.type_id != type_id::M_SP_TA_2 {
                return Err(format!("单点信息必须是类型 1, 实际 {}", a.type_id));
            }
            let mut v = Vec::with_capacity(pts.len() * 9);
            for pt in pts {
                if pt.qualifier > 127 {
                    return Err(format!("单点限定词 {} 超过 7 位", pt.qualifier));
                }
                v.push(pt.addr);
                v.push((pt.qualifier << 1) | if pt.on { 1 } else { 0 });
                v.extend_from_slice(&pt.time.encode());
            }
            ((pts.len() as u8) & 0x7F, v)
        }
        Body::Read(r) => {
            let n = type_id::read_body_len(r.type_id)
                .ok_or_else(|| format!("类型 {} 不是读命令", r.type_id))?;
            let sel = read_selection(r.type_id);
            let mut v = Vec::with_capacity(n);
            if r.type_id == type_id::C_SP_NB_2 {
                v.extend_from_slice(&r.from.encode());
                v.extend_from_slice(&r.to.encode());
            } else {
                if matches!(sel, Some(Selection::OldestRange) | Some(Selection::PeriodRange) | Some(Selection::TimeRange)) {
                    v.push(r.first);
                    v.push(r.last);
                }
                if matches!(sel, Some(Selection::Period) | Some(Selection::PeriodRange) | Some(Selection::TimeRange)) {
                    v.extend_from_slice(&r.from.encode());
                }
                if matches!(sel, Some(Selection::TimeRange)) {
                    v.extend_from_slice(&r.to.encode());
                }
            }
            if v.len() != n {
                return Err(format!("读命令 {} 对象区长度 {}, 期望 {n}", r.type_id, v.len()));
            }
            (if n == 0 { 0u8 } else { 1u8 }, v)
        }
        Body::ProductSpec(p) => {
            if a.type_id != type_id::P_MP_NA_2 {
                return Err(format!("产品规格必须是类型 71, 实际 {}", a.type_id));
            }
            let mut v = Vec::with_capacity(6);
            v.push(p.standard);
            v.push(p.manufacturer);
            v.extend_from_slice(&p.product.to_le_bytes());
            (1u8, v)
        }
        Body::SystemTime(t) => {
            if a.type_id != type_id::M_TI_TA_2 {
                return Err(format!("系统时间必须是类型 72, 实际 {}", a.type_id));
            }
            (1u8, t.encode().to_vec())
        }
        Body::Raw(data) => (if a.vsq_sq { 0x80 } else { 0 } | (raw_vsq_objects(a) & 0x7F), data.clone()),
    };
    let vsq_full = if a.vsq_sq { vsq | 0x80 } else { vsq };
    out.push(a.type_id);
    out.push(vsq_full);
    out.push(a.cause);
    out.extend_from_slice(&a.common_address.to_le_bytes()[..p.ca()]);
    out.push(a.record);
    out.extend_from_slice(&body_bytes);
    if out.len() > MAX_ASDU {
        return Err(format!("ASDU {} 字节超过上限 {MAX_ASDU}", out.len()));
    }
    Ok(out)
}

/// Raw 体没有对象计数信息:VSQ 由调用方给(`vsq_sq`)占位,这里按 0 处理。
fn raw_vsq_objects(_a: &Asdu) -> u8 {
    0
}

/// 读命令的选择方式(决定对象区携带哪些字段)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Selection {
    Oldest,
    OldestRange,
    Period,
    PeriodRange,
    TimeRange,
}

fn read_selection(t: u8) -> Option<Selection> {
    match t {
        type_id::C_CI_NA_2 | type_id::C_CI_NE_2 | type_id::C_CI_NI_2 | type_id::C_CI_NN_2 => {
            Some(Selection::Oldest)
        }
        type_id::C_CI_NB_2 | type_id::C_CI_NF_2 | type_id::C_CI_NK_2 | type_id::C_CI_NO_2 => {
            Some(Selection::OldestRange)
        }
        type_id::C_CI_NC_2 | type_id::C_CI_NG_2 | type_id::C_CI_NL_2 | type_id::C_CI_NP_2 => {
            Some(Selection::Period)
        }
        type_id::C_CI_ND_2 | type_id::C_CI_NH_2 | type_id::C_CI_NM_2 | type_id::C_CI_NQ_2 => {
            Some(Selection::PeriodRange)
        }
        type_id::C_CI_NR_2 | type_id::C_CI_NS_2 | type_id::C_CI_NT_2 | type_id::C_CI_NU_2 => {
            Some(Selection::TimeRange)
        }
        _ => None,
    }
}

/// 解码一条 ASDU。
pub fn decode(bytes: &[u8], p: Params) -> Result<Asdu, String> {
    if p.common_addr_size != 1 && p.common_addr_size != 2 {
        return Err(format!("公共地址长度非法: {}", p.common_addr_size));
    }
    let hs = p.header_size();
    if bytes.len() < hs {
        return Err(format!("ASDU 过短: {} 字节, 头需要 {hs}", bytes.len()));
    }
    if bytes.len() > MAX_ASDU {
        return Err(format!("ASDU {} 字节超过上限 {MAX_ASDU}", bytes.len()));
    }
    let type_id = bytes[0];
    let vsq = bytes[1];
    let vsq_sq = vsq & 0x80 != 0;
    let n = (vsq & 0x7F) as usize;
    let cause = bytes[2];
    let common_address = if p.ca() == 2 {
        u16::from_le_bytes([bytes[3], bytes[4]])
    } else {
        bytes[3] as u16
    };
    let record = bytes[hs - 1];
    let data = &bytes[hs..];

    let body = if let Some(width) = type_id::integrated_total_width(type_id) {
        if vsq_sq {
            Body::Raw(data.to_vec())
        } else {
            let plain = n * (width + 2) + SIZE_TIME_A;
            let signed_len = n * (width + 3) + SIZE_TIME_A;
            let (signed, expect) = if data.len() == plain {
                (false, plain)
            } else if data.len() == signed_len {
                (true, signed_len)
            } else {
                return Err(format!(
                    "累计量对象区长度 {} 与对象数 {n} 不匹配(需 {plain} 或带签名的 {signed_len})",
                    data.len()
                ));
            };
            let _ = expect;
            let mut totals = Vec::with_capacity(n);
            let mut off = 0usize;
            for _ in 0..n {
                let addr = data[off];
                off += 1;
                let mut v = [0u8; 4];
                v[..width].copy_from_slice(&data[off..off + width]);
                off += width;
                let value = u32::from_le_bytes(v);
                let q = data[off];
                off += 1;
                let signature = if signed {
                    let s = data[off];
                    off += 1;
                    s
                } else {
                    0
                };
                totals.push(IntegratedTotal { addr, value, quality: q, signature });
            }
            let time = TimeA::decode(&data[off..off + SIZE_TIME_A]).unwrap_or_default();
            Body::IntegratedTotals { totals, signed, time }
        }
    } else if type_id == type_id::M_SP_TA_2 && !vsq_sq {
        let mut pts = Vec::with_capacity(n);
        let mut off = 0usize;
        for _ in 0..n {
            if off + 2 + SIZE_TIME_B > data.len() {
                return Err(format!("单点对象区截断(对象 {} / {n})", pts.len()));
            }
            let addr = data[off];
            let v = data[off + 1];
            let time = TimeB::decode(&data[off + 2..off + 2 + SIZE_TIME_B]).unwrap_or_default();
            pts.push(SinglePoint { addr, on: v & 1 != 0, qualifier: v >> 1, time });
            off += 2 + SIZE_TIME_B;
        }
        Body::SinglePoints(pts)
    } else if type_id == type_id::P_MP_NA_2 && !vsq_sq && data.len() >= 6 {
        let product = u32::from_le_bytes([data[2], data[3], data[4], data[5]]);
        Body::ProductSpec(ProductSpec { standard: data[0], manufacturer: data[1], product })
    } else if type_id == type_id::M_TI_TA_2 && !vsq_sq && data.len() >= SIZE_TIME_B {
        match TimeB::decode(&data[..SIZE_TIME_B]) {
            Some(t) => Body::SystemTime(t),
            None => Body::Raw(data.to_vec()),
        }
    } else if let Some(expect) = type_id::read_body_len(type_id) {
        if data.len() < expect {
            return Err(format!(
                "读命令 {} 对象区 {} 字节, 期望 {expect}",
                type_id::name(type_id),
                data.len()
            ));
        }
        let mut r = ReadRequest { type_id, ..Default::default() };
        if type_id == type_id::C_SP_NB_2 {
            r.from = TimeA::decode(&data[0..SIZE_TIME_A]).unwrap_or_default();
            r.to = TimeA::decode(&data[SIZE_TIME_A..2 * SIZE_TIME_A]).unwrap_or_default();
        } else {
            let sel = read_selection(type_id);
            let mut off = 0usize;
            if matches!(sel, Some(Selection::OldestRange) | Some(Selection::PeriodRange) | Some(Selection::TimeRange)) {
                r.first = data[off];
                r.last = data[off + 1];
                off += 2;
            }
            if matches!(sel, Some(Selection::Period) | Some(Selection::PeriodRange) | Some(Selection::TimeRange)) {
                r.from = TimeA::decode(&data[off..off + SIZE_TIME_A]).unwrap_or_default();
                off += SIZE_TIME_A;
            }
            if matches!(sel, Some(Selection::TimeRange)) {
                r.to = TimeA::decode(&data[off..off + SIZE_TIME_A]).unwrap_or_default();
            }
        }
        Body::Read(r)
    } else {
        Body::Raw(data.to_vec())
    };

    Ok(Asdu { type_id, vsq_sq, cause, common_address, record, body })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p() -> Params {
        Params::default()
    }

    #[test]
    fn read_oldest_accounting_totals_has_no_objects() {
        // C_CI_NA_2(104) 读最老积分周期计费累计量:头 7 字节,对象区为空。
        let a = Asdu {
            type_id: type_id::C_CI_NA_2,
            vsq_sq: false,
            cause: cause::ACTIVATION,
            common_address: 1,
            record: record::ACCOUNTING_PERIOD,
            body: Body::Read(ReadRequest { type_id: type_id::C_CI_NA_2, ..Default::default() }),
        };
        let b = encode(&a, p()).unwrap();
        assert_eq!(b, vec![104, 0, 6, 0x01, 0x00, 1]);
        let back = decode(&b, p()).unwrap();
        assert_eq!(back, a);
    }

    #[test]
    fn read_time_range_carries_first_last_from_to() {
        let from = TimeA { minute: 0, hour: 0, day: 1, weekday: 1, month: 5, year: 24, ..Default::default() };
        let to = TimeA { minute: 30, hour: 23, day: 31, weekday: 5, month: 5, year: 24, ..Default::default() };
        let r = ReadRequest { type_id: type_id::C_CI_NU_2, first: 1, last: 6, from, to };
        let a = Asdu {
            type_id: type_id::C_CI_NU_2,
            vsq_sq: false,
            cause: cause::ACTIVATION,
            common_address: 2,
            record: record::PERIOD1,
            body: Body::Read(r),
        };
        let b = encode(&a, p()).unwrap();
        // 头 6(type+vsq+cause+CA2+record) + 对象区 (first,last) + from(5) + to(5) = 18
        assert_eq!(b.len(), 18);
        let back = decode(&b, p()).unwrap();
        assert_eq!(back, a);
    }

    #[test]
    fn integrated_totals_layout_matches_reference() {
        // M_IT_TA_2(2):对象 = addr(1) + 4B 值 + 质量(1),末尾公共 time a(5)。
        let time = TimeA { minute: 15, hour: 12, day: 5, weekday: 3, month: 6, year: 26, ..Default::default() };
        let a = Asdu {
            type_id: type_id::M_IT_TA_2,
            vsq_sq: false,
            cause: cause::REQUEST,
            common_address: 1,
            record: record::ACCOUNTING_PERIOD,
            body: Body::IntegratedTotals {
                totals: vec![
                    IntegratedTotal { addr: 1, value: 12345, quality: 0x00, signature: 0 },
                    IntegratedTotal { addr: 2, value: 0x0010_0000, quality: quality::CARRY | 3, signature: 0 },
                ],
                signed: false,
                time,
            },
        };
        let b = encode(&a, p()).unwrap();
        // 头: type vsq cause ca(2) record = 6 字节;两个对象各 6 字节;time a 5 字节
        assert_eq!(b.len(), 6 + 12 + 5);
        assert_eq!(&b[..6], &[2, 2, 5, 0x01, 0x00, 1]);
        assert_eq!(b[6], 1);
        assert_eq!(&b[7..11], &12345u32.to_le_bytes());
        assert_eq!(b[11], 0);
        assert_eq!(b[12], 2);
        assert_eq!(b[17], quality::CARRY | 3);
        let back = decode(&b, p()).unwrap();
        assert_eq!(back, a);
    }

    #[test]
    fn integrated_totals_with_signature_is_detected_by_length() {
        let time = TimeA { minute: 0, hour: 0, day: 1, weekday: 1, month: 1, year: 26, ..Default::default() };
        let a = Asdu {
            type_id: type_id::M_IT_TA_2,
            vsq_sq: false,
            cause: cause::REQUEST,
            common_address: 1,
            record: 1,
            body: Body::IntegratedTotals {
                totals: vec![IntegratedTotal { addr: 7, value: 5, quality: 0, signature: 0xAB }],
                signed: true,
                time,
            },
        };
        let b = encode(&a, p()).unwrap();
        let back = decode(&b, p()).unwrap();
        match back.body {
            Body::IntegratedTotals { totals, signed, .. } => {
                assert!(signed);
                assert_eq!(totals[0].signature, 0xAB);
            }
            other => panic!("应为累计量, 实际 {other:?}"),
        }
    }

    #[test]
    fn two_byte_and_three_byte_counter_widths() {
        let time = TimeA::default();
        for (ty, width) in [(type_id::M_IT_TB_2, 3usize), (type_id::M_IT_TC_2, 2)] {
            let val = if width == 2 { 0xBEEF } else { 0xABCDEF };
            let a = Asdu {
                type_id: ty,
                vsq_sq: false,
                cause: cause::REQUEST,
                common_address: 1,
                record: 1,
                body: Body::IntegratedTotals {
                    totals: vec![IntegratedTotal { addr: 1, value: val, quality: 0, signature: 0 }],
                    signed: false,
                    time,
                },
            };
            let b = encode(&a, p()).unwrap();
            assert_eq!(b.len(), 6 + (1 + width + 1) + 5);
            let back = decode(&b, p()).unwrap();
            match back.body {
                Body::IntegratedTotals { totals, .. } => assert_eq!(totals[0].value, val),
                _ => panic!(),
            }
        }
    }

    #[test]
    fn value_too_wide_for_counter_is_rejected() {
        let a = Asdu {
            type_id: type_id::M_IT_TC_2, // 2 字节
            vsq_sq: false,
            cause: cause::REQUEST,
            common_address: 1,
            record: 1,
            body: Body::IntegratedTotals {
                totals: vec![IntegratedTotal { addr: 1, value: 0x1_0000, quality: 0, signature: 0 }],
                signed: false,
                time: TimeA::default(),
            },
        };
        assert!(encode(&a, p()).is_err());
    }

    #[test]
    fn single_point_with_time_b_roundtrip() {
        let tb = TimeB {
            millisecond: 123,
            second: 45,
            time_a: TimeA { minute: 6, hour: 7, day: 8, weekday: 2, month: 9, year: 26, ..Default::default() },
        };
        let a = Asdu {
            type_id: type_id::M_SP_TA_2,
            vsq_sq: false,
            cause: cause::SPONTANEOUS,
            common_address: 3,
            record: record::OLDEST_SINGLE,
            body: Body::SinglePoints(vec![SinglePoint { addr: 5, on: true, qualifier: 2, time: tb }]),
        };
        let b = encode(&a, p()).unwrap();
        assert_eq!(b.len(), 6 + 2 + SIZE_TIME_B);
        // 时间字: 秒在 bits10-15,毫秒 bits0-9(对象区从 b[6] 起)
        let w = u16::from_le_bytes([b[8], b[9]]);
        assert_eq!(w & 0x3FF, 123);
        assert_eq!(w >> 10, 45);
        let back = decode(&b, p()).unwrap();
        assert_eq!(back, a);
    }

    #[test]
    fn time_a_bit_layout() {
        let t = TimeA {
            minute: 59, hour: 23, day: 31, weekday: 7, month: 12, year: 99,
            invalid: true, tis: true, summer_time: true, eti: 2, pti: 3,
        };
        let b = t.encode();
        assert_eq!(b[0], 0x80 | 0x40 | 59);
        assert_eq!(b[1], 0x80 | 23);
        assert_eq!(b[2], (7 << 5) | 31);
        assert_eq!(b[3], (3 << 6) | (2 << 4) | 12);
        assert_eq!(b[4], 99);
        assert_eq!(TimeA::decode(&b).unwrap(), t);
    }

    #[test]
    fn time_a_utc_roundtrip() {
        use chrono::TimeZone;
        let utc = chrono::Utc.with_ymd_and_hms(2026, 6, 15, 14, 30, 0).unwrap();
        let ta = TimeA::from_utc(utc);
        assert_eq!((ta.year, ta.month, ta.day, ta.hour, ta.minute), (26, 6, 15, 14, 30));
        let back = ta.to_utc().unwrap();
        assert_eq!(back, utc);
    }

    #[test]
    fn product_spec_type71_roundtrip() {
        let a = Asdu {
            type_id: type_id::P_MP_NA_2,
            vsq_sq: false,
            cause: cause::REQUEST,
            common_address: 7,
            record: 0,
            body: Body::ProductSpec(ProductSpec { standard: 0x12, manufacturer: 0x34, product: 0xDEAD_BEEF }),
        };
        let b = encode(&a, p()).unwrap();
        // 头 6 字节 + 体 6 字节
        assert_eq!(b.len(), header_size(p()) + 6);
        let back = decode(&b, p()).unwrap();
        assert_eq!(back, a);
    }

    #[test]
    fn system_time_type72_roundtrip() {
        let t = TimeB {
            millisecond: 321,
            second: 45,
            time_a: TimeA { minute: 30, hour: 12, day: 15, weekday: 2, month: 12, year: 26, ..Default::default() },
        };
        let a = Asdu {
            type_id: type_id::M_TI_TA_2,
            vsq_sq: false,
            cause: cause::REQUEST,
            common_address: 7,
            record: 0,
            body: Body::SystemTime(t),
        };
        let b = encode(&a, p()).unwrap();
        assert_eq!(b.len(), header_size(p()) + SIZE_TIME_B);
        let back = decode(&b, p()).unwrap();
        assert_eq!(back, a);
        match back.body {
            Body::SystemTime(tb) => {
                assert_eq!(tb.millisecond, 321);
                assert_eq!(tb.second, 45);
                assert_eq!(tb.time_a.hour, 12);
            }
            other => panic!("应为 SystemTime, 实际 {other:?}"),
        }
    }

    #[test]
    fn read_command_with_range_carries_first_last() {
        // 地址范围读(105 C_CI_NB_2): 对象区 First, Last(2 字节)
        let a = Asdu {
            type_id: type_id::C_CI_NB_2,
            vsq_sq: false,
            cause: cause::ACTIVATION,
            common_address: 1,
            record: 11,
            body: Body::Read(ReadRequest { type_id: type_id::C_CI_NB_2, first: 3, last: 9, ..Default::default() }),
        };
        let b = encode(&a, p()).unwrap();
        assert_eq!(b.len(), header_size(p()) + 2);
        let back = decode(&b, p()).unwrap();
        match back.body {
            Body::Read(r) => {
                assert_eq!((r.first, r.last), (3, 9));
                assert_eq!(back.record, 11);
            }
            other => panic!("应为 Read, 实际 {other:?}"),
        }
    }

    #[test]
    fn unknown_type_keeps_raw_bytes_roundtrip() {
        // M_EI_NA_2(70) 布局无来源 → Raw 原字节保留
        let raw = vec![0xAA, 0xBB, 0xCC];
        let a = Asdu {
            type_id: 70,
            vsq_sq: false,
            cause: cause::INITIALIZED,
            common_address: 1,
            record: 0,
            body: Body::Raw(raw.clone()),
        };
        let b = encode(&a, p()).unwrap();
        assert_eq!(&b[6..], &raw[..]);
        let back = decode(&b, p()).unwrap();
        assert_eq!(back.body, Body::Raw(raw));
    }

    #[test]
    fn mirrors_matches_type_ca_record() {
        let mk = |ty, ca, rec| Asdu {
            type_id: ty,
            vsq_sq: false,
            cause: cause::ACTIVATION_CON,
            common_address: ca,
            record: rec,
            body: Body::Raw(vec![]),
        };
        let req = mk(104, 1, 1);
        assert!(mirrors(&mk(104, 1, 1), &req));
        assert!(!mirrors(&mk(104, 2, 1), &req), "公共地址不同不算镜像");
        assert!(!mirrors(&mk(104, 1, 11), &req), "记录地址不同不算镜像");
        assert!(!mirrors(&mk(108, 1, 1), &req), "类型不同不算镜像");
    }

    #[test]
    fn one_byte_common_address_variant() {
        let p1 = Params { common_addr_size: 1 };
        let a = Asdu {
            type_id: type_id::C_CI_NA_2,
            vsq_sq: false,
            cause: cause::ACTIVATION,
            common_address: 7,
            record: record::ACCOUNTING_PERIOD,
            body: Body::Read(ReadRequest { type_id: type_id::C_CI_NA_2, ..Default::default() }),
        };
        let b = encode(&a, p1).unwrap();
        assert_eq!(b, vec![104, 0, 6, 7, 1]);
        assert_eq!(decode(&b, p1).unwrap(), a);
        // 1 字节公共地址放不下 300
        let big = Asdu { common_address: 300, ..a.clone() };
        assert!(encode(&big, p1).is_err());
    }
}

//! IEC 60870-5-2 **FT1.2** 链路层编解码(IEC 60870-5-101/102/103 的链路层)。
//!
//! 与 IEC 60870-5-104 的 APCI(0x68 + 单字节长度 + 4 字节控制域 + 15 位序号滑窗)
//! 完全是两套东西。FT1.2 定义三种帧(IEC 60870-5-1 §6.2.4.2):
//!
//! ```text
//! 单字符帧      : E5                                     (无用户数据的肯定确认)
//! 固定帧长 (5B) : 10 | C | A | CS | 16                    (复位链路/请求链路状态/请求1·2级数据)
//! 可变帧长      : 68 | L | L | 68 | C | A | [用户数据] | CS | 16
//! ```
//!
//! - `A`: 链路地址,长度是**系统参数**:0 / 1 / 2 字节(2 字节小端)。见 [`Ft12Params`]。
//! - `L`(写两遍): 控制域(1) + 链路地址(addr_size) + 用户数据长度 ⇒ 整帧长 = L + 6。
//! - `CS`: 控制域、链路地址、用户数据逐字节 8 位算术和(取低 8 位)。
//! - `C`(控制域): bit7=DIR(平衡式方向)/RES(非平衡式应为 0), bit6=PRM(1=启动站), 其余随 PRM:
//!   - PRM=1: bit5=FCB(帧计数位, 交替), bit4=FCV(帧计数有效), bits0-3=功能码
//!   - PRM=0: bit5=ACD(请求访问: 有 1 级数据待取), bit4=DFC(数据流控), bits0-3=功能码
//!
//! 对照参考实现 `github.com/otfabric/go-iec60870-5/{ft12,link}`(MIT)与 Beckhoff TS650x 手册。
//! 解码重同步纪律(同参考实现 ft12.Decoder):校验错/结构错的可变帧**整帧丢弃**,
//! 且出错后不得把一段用户数据里的 `E5` 当单字符确认接受(见 [`Ft12Stream`])。

/// 固定帧长起始符。
pub const FT12_START_FIXED: u8 = 0x10;
/// 可变帧长起始符(也是 102 类型 104 = C_CI_NA_2 的首字节,拆包必须按结构判断)。
pub const FT12_START_VARIABLE: u8 = 0x68;
/// 结束符。
pub const FT12_END: u8 = 0x16;
/// 单字符帧(肯定确认)。
pub const FT12_SINGLE_ACK: u8 = 0xE5;

// ---- 控制域位 ----
/// 方向位:平衡式为方向;非平衡式(101/102/103)是保留位,应置 0。
pub const CTRL_DIR: u8 = 0x80;
/// 启动站位: 1 = 启动站(主站), 0 = 从动站(二级站/表计)。
pub const CTRL_PRM: u8 = 0x40;
/// PRM=1 时的帧计数位(交替位, 用于重复帧保护)。
pub const CTRL_FCB: u8 = 0x20;
/// PRM=1 时的帧计数有效位(1 表示 FCB 有效)。
pub const CTRL_FCV: u8 = 0x10;
/// PRM=0 时的请求访问位(表计还有 1 级数据待取)。
pub const CTRL_ACD: u8 = 0x20;
/// PRM=0 时的数据流控位(表计忙, 暂不能收)。
pub const CTRL_DFC: u8 = 0x10;
/// 功能码掩码(低 4 位)。
pub const CTRL_FC_MASK: u8 = 0x0F;

/// 功能码(控制域低 4 位)。PRM 不同, 同一数值的含义不同。
pub mod fc {
    // ---- 启动站(PRM=1) ----
    /// 复位远方链路。
    pub const RESET_REMOTE_LINK: u8 = 0;
    /// 复位用户进程。
    pub const RESET_USER_PROCESS: u8 = 1;
    /// 测试链路(平衡式)。
    pub const TEST_LINK: u8 = 2;
    /// 发送/确认 用户数据(可变帧, 从动站回 E5 或否定确认)。
    pub const SEND_CONFIRM: u8 = 3;
    /// 发送/无回答 用户数据(可变帧, 从动站不回确认)。
    pub const SEND_NO_REPLY: u8 = 4;
    /// 复位帧计数位(103 用)。
    pub const RESET_FCB: u8 = 7;
    /// 请求访问位(请求 1 级用户数据)。
    pub const REQUEST_ACCESS: u8 = 8;
    /// 请求链路状态。
    pub const REQUEST_LINK_STATUS: u8 = 9;
    /// 请求 1 级用户数据。
    pub const REQUEST_CLASS1: u8 = 10;
    /// 请求 2 级用户数据。
    pub const REQUEST_CLASS2: u8 = 11;

    // ---- 从动站(PRM=0) ----
    /// 肯定确认。
    pub const ACK: u8 = 0;
    /// 否定确认(报文未被接受/链路忙)。
    pub const NACK: u8 = 1;
    /// 响应用户数据(可变帧)。
    pub const USER_DATA: u8 = 8;
    /// 无所请求的用户数据(固定帧)。
    pub const NO_USER_DATA: u8 = 9;
    /// 链路状态 / 请求访问位(固定帧, 回应「请求链路状态」)。
    pub const LINK_STATUS: u8 = 11;
    /// 链路服务未运行。
    pub const NOT_FUNCTIONING: u8 = 14;
    /// 链路服务未实现。
    pub const NOT_IMPLEMENTED: u8 = 15;
}

/// 一个功能码是否要求 FCV 置位(IEC 60870-5-2 表 1/3;同参考实现 fcvRequired)。
pub fn fcv_required(fc_code: u8) -> bool {
    matches!(
        fc_code,
        fc::TEST_LINK | fc::SEND_CONFIRM | fc::REQUEST_CLASS1 | fc::REQUEST_CLASS2
    )
}

/// FT1.2 系统参数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ft12Params {
    /// 链路地址长度: 0 / 1 / 2 字节。
    pub addr_size: u8,
}

impl Default for Ft12Params {
    fn default() -> Self {
        // 兼容既有调用与自家模拟器:1 字节链路地址(0..=254)。
        Self { addr_size: 1 }
    }
}

impl Ft12Params {
    pub fn new(addr_size: u8) -> Result<Self, Ft12Error> {
        if addr_size > 2 {
            return Err(Ft12Error::BadParams(addr_size));
        }
        Ok(Self { addr_size })
    }
    /// 该地址宽度能表示的最大链路地址。
    pub fn max_addr(&self) -> u16 {
        match self.addr_size {
            0 => 0,
            1 => 0xFF,
            _ => 0xFFFF,
        }
    }
    /// 单帧可变帧能承载的最大用户数据(ASDU)字节数。
    pub fn max_data(&self) -> usize {
        255 - 1 - self.addr_size as usize
    }
}

/// 一帧 FT1.2。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ft12Frame {
    /// 单字符肯定确认 `E5`。
    SingleAck,
    /// 固定帧长:`10 C A CS 16`。
    Fixed { ctrl: u8, addr: u16 },
    /// 可变帧长:`68 L L 68 C A [user] CS 16`。
    Variable { ctrl: u8, addr: u16, user: Vec<u8> },
}

impl Ft12Frame {
    pub fn ctrl(&self) -> Option<u8> {
        match self {
            Ft12Frame::SingleAck => None,
            Ft12Frame::Fixed { ctrl, .. } | Ft12Frame::Variable { ctrl, .. } => Some(*ctrl),
        }
    }
    pub fn addr(&self) -> Option<u16> {
        match self {
            Ft12Frame::SingleAck => None,
            Ft12Frame::Fixed { addr, .. } | Ft12Frame::Variable { addr, .. } => Some(*addr),
        }
    }
    pub fn user(&self) -> &[u8] {
        match self {
            Ft12Frame::Variable { user, .. } => user,
            _ => &[],
        }
    }
    pub fn fc(&self) -> Option<u8> {
        self.ctrl().map(|c| c & CTRL_FC_MASK)
    }
    /// 是否来自启动站(PRM=1)。
    pub fn is_primary(&self) -> bool {
        self.ctrl().map(|c| c & CTRL_PRM != 0).unwrap_or(false)
    }
    /// 从动站帧的 ACD(还有 1 级数据待取)。
    pub fn has_acd(&self) -> bool {
        self.ctrl()
            .map(|c| c & CTRL_PRM == 0 && c & CTRL_ACD != 0)
            .unwrap_or(false)
    }
    /// 从动站帧的 DFC(表计忙)。
    pub fn has_dfc(&self) -> bool {
        self.ctrl()
            .map(|c| c & CTRL_PRM == 0 && c & CTRL_DFC != 0)
            .unwrap_or(false)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Ft12Error {
    #[error("不认识的起始字节 0x{0:02X}")]
    BadStart(u8),
    #[error("可变帧长度字段两次不一致: {0} vs {1}")]
    LengthMismatch(u8, u8),
    #[error("可变帧缺少第二个 0x68 起始符(实际 0x{0:02X})")]
    BadSecondStart(u8),
    #[error("链路地址长度非法: {0}(只允许 0/1/2)")]
    BadParams(u8),
    #[error("链路地址 {addr} 超出 {size} 字节地址域")]
    AddrTooWide { addr: u16, size: u8 },
    #[error("校验和错误: 计算 {calc:#04X}, 帧内 {got:#04X}")]
    BadChecksum { calc: u8, got: u8 },
    #[error("结束符不是 0x16(实际 0x{0:02X})")]
    BadEnd(u8),
    #[error("用户数据过长: {0} 字节")]
    UserTooLong(usize),
}

/// 8 位算术校验和(控制域 + 链路地址 + 用户数据逐字节累加)。
pub fn checksum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |acc, b| acc.wrapping_add(*b))
}

/// 链路地址按地址宽度写入字节流。
fn push_addr(out: &mut Vec<u8>, addr: u16, p: Ft12Params) -> Result<(), Ft12Error> {
    match p.addr_size {
        0 => {
            if addr != 0 {
                return Err(Ft12Error::AddrTooWide { addr, size: 0 });
            }
        }
        1 => {
            if addr > 0xFF {
                return Err(Ft12Error::AddrTooWide { addr, size: 1 });
            }
            out.push(addr as u8);
        }
        2 => out.extend_from_slice(&addr.to_le_bytes()),
        other => return Err(Ft12Error::BadParams(other)),
    }
    Ok(())
}

fn read_addr(body: &[u8], p: Ft12Params) -> u16 {
    match p.addr_size {
        0 => 0,
        1 => body[0] as u16,
        _ => u16::from_le_bytes([body[0], body[1]]),
    }
}

/// 编码固定帧长。
pub fn encode_fixed_p(ctrl: u8, addr: u16, p: Ft12Params) -> Result<Vec<u8>, Ft12Error> {
    let mut out = Vec::with_capacity(5 + p.addr_size as usize);
    out.push(FT12_START_FIXED);
    out.push(ctrl);
    push_addr(&mut out, addr, p)?;
    let cs = checksum(&out[1..]);
    out.push(cs);
    out.push(FT12_END);
    Ok(out)
}

/// 编码可变帧长。
pub fn encode_variable_p(
    ctrl: u8,
    addr: u16,
    user: &[u8],
    p: Ft12Params,
) -> Result<Vec<u8>, Ft12Error> {
    let l = 1 + p.addr_size as usize + user.len();
    if l > 255 {
        return Err(Ft12Error::UserTooLong(user.len()));
    }
    let mut out = Vec::with_capacity(l + 6);
    out.push(FT12_START_VARIABLE);
    out.push(l as u8);
    out.push(l as u8);
    out.push(FT12_START_VARIABLE);
    out.push(ctrl);
    push_addr(&mut out, addr, p)?;
    out.extend_from_slice(user);
    let cs = checksum(&out[4..]);
    out.push(cs);
    out.push(FT12_END);
    Ok(out)
}

/// 编码单字符确认。
pub fn encode_single_ack() -> [u8; 1] {
    [FT12_SINGLE_ACK]
}

/// 编码一帧(按给定参数)。
pub fn encode_frame(frame: &Ft12Frame, p: Ft12Params) -> Result<Vec<u8>, Ft12Error> {
    match frame {
        Ft12Frame::SingleAck => Ok(encode_single_ack().to_vec()),
        Ft12Frame::Fixed { ctrl, addr } => encode_fixed_p(*ctrl, *addr, p),
        Ft12Frame::Variable { ctrl, addr, user } => encode_variable_p(*ctrl, *addr, user, p),
    }
}

/// 兼容旧签名的固定帧编码(1 字节链路地址)。
pub fn encode_fixed(ctrl: u8, addr: u8) -> [u8; 5] {
    let v = encode_fixed_p(ctrl, addr as u16, Ft12Params::default()).unwrap();
    [v[0], v[1], v[2], v[3], v[4]]
}

/// 兼容旧签名的可变帧编码(1 字节链路地址)。
pub fn encode_variable(ctrl: u8, addr: u8, user: &[u8]) -> Result<Vec<u8>, Ft12Error> {
    encode_variable_p(ctrl, addr as u16, user, Ft12Params::default())
}

/// 解析结果说明:
/// - `Ok(Some((帧, 消耗字节数)))` = 拿到一帧;
/// - `Ok(None)` = 数据还不够一帧;
/// - `Err(_)` = 当前位置不是合法帧,调用方应重同步。
pub fn parse_frame_p(buf: &[u8], p: Ft12Params) -> Result<Option<(Ft12Frame, usize)>, Ft12Error> {
    if p.addr_size > 2 {
        return Err(Ft12Error::BadParams(p.addr_size));
    }
    if buf.is_empty() {
        return Ok(None);
    }
    match buf[0] {
        FT12_SINGLE_ACK => Ok(Some((Ft12Frame::SingleAck, 1))),
        FT12_START_FIXED => {
            let total = 4 + p.addr_size as usize; // 10 C A... CS 16
            if buf.len() < total {
                return Ok(None);
            }
            if buf[total - 1] != FT12_END {
                return Err(Ft12Error::BadEnd(buf[total - 1]));
            }
            let calc = checksum(&buf[1..total - 2]);
            let got = buf[total - 2];
            if calc != got {
                return Err(Ft12Error::BadChecksum { calc, got });
            }
            let addr = read_addr(&buf[2..], p);
            Ok(Some((Ft12Frame::Fixed { ctrl: buf[1], addr }, total)))
        }
        FT12_START_VARIABLE => {
            if buf.len() < 4 {
                return Ok(None);
            }
            if buf[1] != buf[2] {
                return Err(Ft12Error::LengthMismatch(buf[1], buf[2]));
            }
            if buf[3] != FT12_START_VARIABLE {
                return Err(Ft12Error::BadSecondStart(buf[3]));
            }
            let l = buf[1] as usize;
            if l < 1 + p.addr_size as usize {
                return Err(Ft12Error::LengthMismatch(buf[1], buf[2]));
            }
            let total = l + 6;
            if buf.len() < total {
                return Ok(None);
            }
            let body_end = 4 + l;
            let calc = checksum(&buf[4..body_end]);
            let got = buf[body_end];
            if calc != got {
                return Err(Ft12Error::BadChecksum { calc, got });
            }
            if buf[body_end + 1] != FT12_END {
                return Err(Ft12Error::BadEnd(buf[body_end + 1]));
            }
            let ctrl = buf[4];
            let addr = read_addr(&buf[5..], p);
            let user_start = 5 + p.addr_size as usize;
            let user = buf[user_start..body_end].to_vec();
            Ok(Some((Ft12Frame::Variable { ctrl, addr, user }, total)))
        }
        other => Err(Ft12Error::BadStart(other)),
    }
}

/// 兼容旧签名的解析(1 字节链路地址)。
pub fn parse_frame(buf: &[u8]) -> Result<Option<(Ft12Frame, usize)>, Ft12Error> {
    parse_frame_p(buf, Ft12Params::default())
}

/// 流式 FT1.2 解码器:带重同步纪律。
///
/// 与逐字节找 `0x68` 的朴素做法相比,这里做了两件参考实现 ft12.Decoder 强调的事:
/// 1. 可变帧的 `L L` 一致时,**整帧**丢弃(不是逐字节滑动),避免在用户数据里
///    扫到 `0x68`/`0xE5` 而误判成新帧(102 的类型 104 首字节恰好就是 `0x68`)。
/// 2. 出过一次错之后,单字符 `E5` 要等"空闲"(调用方 [`Ft12Stream::mark_idle`] 或
///    收到一帧合法非单字符帧)才重新被接受 —— 否则一段被打断的用户数据里的 `E5`
///    会被当成肯定确认,让调用方以为请求已被接受。
pub struct Ft12Stream {
    params: Ft12Params,
    buf: Vec<u8>,
    /// 刚发生过解码错误:此时段内不接受单字符 E5。
    resync: bool,
}

impl Ft12Stream {
    pub fn new(params: Ft12Params) -> Self {
        Self { params, buf: Vec::with_capacity(512), resync: false }
    }

    pub fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// 线路空闲(超时 / 一问一答之间):允许重新接受单字符 E5。
    pub fn mark_idle(&mut self) {
        self.resync = false;
    }

    /// 丢弃缓冲(例如链路超时后,残缺帧不能再被后续字节补全)。
    pub fn reset(&mut self) {
        self.buf.clear();
        self.resync = false;
    }

    pub fn buffered(&self) -> usize {
        self.buf.len()
    }

    /// 取下一帧。`Ok(None)` = 数据不足;`Err` = 跳过了一段垃圾(已自行重同步)。
    pub fn next_frame(&mut self) -> Result<Option<Ft12Frame>, Ft12Error> {
        loop {
            if self.buf.is_empty() {
                return Ok(None);
            }
            // 出错后的 E5 不可信:丢弃等下一个真帧头。
            if self.resync && self.buf[0] == FT12_SINGLE_ACK {
                self.buf.drain(..1);
                continue;
            }
            match parse_frame_p(&self.buf, self.params) {
                Ok(Some((frame, used))) => {
                    self.buf.drain(..used);
                    if !matches!(frame, Ft12Frame::SingleAck) {
                        self.resync = false;
                    }
                    return Ok(Some(frame));
                }
                Ok(None) => return Ok(None),
                Err(e) => {
                    self.resync = true;
                    // 可变帧的 L L 一致 → 整帧丢弃(4 + L + 2);否则只丢 1 字节。
                    let skip = if self.buf[0] == FT12_START_VARIABLE
                        && self.buf.len() >= 4
                        && self.buf[1] == self.buf[2]
                        && self.buf[1] as usize > self.params.addr_size as usize
                    {
                        self.buf[1] as usize + 6
                    } else {
                        // 固定帧只有 4~6 字节, 逐字节重同步比整帧丢弃更不容易吃掉紧随的好帧。
                        1
                    };
                    let skip = skip.min(self.buf.len());
                    self.buf.drain(..skip);
                    return Err(e);
                }
            }
        }
    }
}

/// 从字节流里连续提取完整帧(带重同步)。返回 (提取出的帧, 未消费的剩余字节由 buf 保留)。
pub fn extract_frames(buf: &mut Vec<u8>) -> Vec<Ft12Frame> {
    extract_frames_p(buf, Ft12Params::default())
}

pub fn extract_frames_p(buf: &mut Vec<u8>, p: Ft12Params) -> Vec<Ft12Frame> {
    let mut out = Vec::new();
    let mut off = 0usize;
    while off < buf.len() {
        match parse_frame_p(&buf[off..], p) {
            Ok(Some((frame, used))) => {
                out.push(frame);
                off += used;
            }
            Ok(None) => break,
            Err(_) => {
                // 可变帧 L L 一致 → 整帧跳过;否则逐字节重同步。
                let rest = &buf[off..];
                let skip = if rest[0] == FT12_START_VARIABLE
                    && rest.len() >= 4
                    && rest[1] == rest[2]
                    && rest[1] as usize > p.addr_size as usize
                {
                    rest[1] as usize + 6
                } else {
                    1
                };
                off += skip.min(rest.len());
            }
        }
    }
    if off > 0 {
        buf.drain(..off);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const P1: Ft12Params = Ft12Params { addr_size: 1 };

    #[test]
    fn fixed_frame_roundtrip() {
        let ctrl = CTRL_PRM | CTRL_FCV | fc::RESET_REMOTE_LINK;
        let bytes = encode_fixed(ctrl, 0x05);
        assert_eq!(bytes[0], 0x10);
        assert_eq!(bytes[4], 0x16);
        assert_eq!(bytes[3], ctrl.wrapping_add(0x05));
        let (frame, used) = parse_frame(&bytes).unwrap().unwrap();
        assert_eq!(used, 5);
        assert_eq!(frame, Ft12Frame::Fixed { ctrl, addr: 0x05 });
        assert!(frame.is_primary());
        assert_eq!(frame.fc(), Some(fc::RESET_REMOTE_LINK));
    }

    #[test]
    fn variable_frame_roundtrip_102_asdu() {
        let user = vec![0x68u8, 0x01, 0x06, 0x00, 0x01, 0x00, 0x00, 0x00];
        let ctrl = CTRL_PRM | CTRL_FCB | CTRL_FCV | fc::SEND_CONFIRM;
        let bytes = encode_variable(ctrl, 0x0A, &user).unwrap();
        assert_eq!(bytes[0], 0x68);
        assert_eq!(bytes[1], bytes[2]);
        assert_eq!(bytes[1] as usize, 1 + 1 + user.len());
        assert_eq!(bytes[3], 0x68);
        assert_eq!(*bytes.last().unwrap(), 0x16);
        let (frame, used) = parse_frame(&bytes).unwrap().unwrap();
        assert_eq!(used, bytes.len());
        assert_eq!(frame.addr(), Some(0x0A));
        assert_eq!(frame.user(), &user[..]);
        assert_eq!(frame.fc(), Some(fc::SEND_CONFIRM));
    }

    #[test]
    fn single_char_ack() {
        let (frame, used) = parse_frame(&[0xE5]).unwrap().unwrap();
        assert_eq!(frame, Ft12Frame::SingleAck);
        assert_eq!(used, 1);
        assert!(frame.ctrl().is_none());
    }

    #[test]
    fn bad_checksum_is_rejected() {
        let mut bytes = encode_variable(0x43, 1, &[1, 2, 3]).unwrap();
        let n = bytes.len();
        bytes[n - 2] ^= 0xFF;
        assert!(matches!(parse_frame(&bytes), Err(Ft12Error::BadChecksum { .. })));
    }

    #[test]
    fn truncated_frame_needs_more_data() {
        let bytes = encode_variable(0x43, 1, &[1, 2, 3, 4, 5]).unwrap();
        assert!(parse_frame(&bytes[..bytes.len() - 1]).unwrap().is_none());
        assert!(parse_frame(&bytes[..3]).unwrap().is_none());
        assert!(parse_frame(&[]).unwrap().is_none());
    }

    #[test]
    fn extract_resyncs_after_garbage() {
        let mut buf = vec![0x00, 0xFF, 0x10, 0x00];
        let good = encode_fixed(0x40, 0x02);
        buf.extend_from_slice(&good);
        let frames = extract_frames(&mut buf);
        assert_eq!(frames.len(), 1, "应跳过垃圾拿到 1 帧, 实际 {frames:?}");
        assert_eq!(frames[0], Ft12Frame::Fixed { ctrl: 0x40, addr: 0x02 });
        assert!(buf.is_empty(), "完整帧应被消费");
    }

    #[test]
    fn fc_decoding_secondary() {
        let ctrl = CTRL_ACD | fc::USER_DATA;
        let frame = Ft12Frame::Variable { ctrl, addr: 1, user: vec![] };
        assert!(!frame.is_primary());
        assert!(frame.has_acd());
        assert!(!frame.has_dfc());
        assert_eq!(frame.fc(), Some(fc::USER_DATA));
    }

    #[test]
    fn user_too_long_rejected() {
        assert!(encode_variable(0, 1, &vec![0u8; 254]).is_err());
    }

    // ---- 链路地址宽度 0/1/2 ----

    #[test]
    fn two_byte_link_address_roundtrip() {
        let p = Ft12Params::new(2).unwrap();
        let bytes = encode_fixed_p(0x40, 0x1234, p).unwrap();
        // 10 C A_lo A_hi CS 16
        assert_eq!(bytes.len(), 6);
        assert_eq!(&bytes[2..4], &[0x34, 0x12]);
        let (frame, used) = parse_frame_p(&bytes, p).unwrap().unwrap();
        assert_eq!(used, 6);
        assert_eq!(frame, Ft12Frame::Fixed { ctrl: 0x40, addr: 0x1234 });

        let v = encode_variable_p(0x43, 0x1234, &[9, 9], p).unwrap();
        // L = 1(ctrl) + 2(addr) + 2(user) = 5
        assert_eq!(v[1], 5);
        assert_eq!(v.len(), 5 + 6);
        let (frame, _) = parse_frame_p(&v, p).unwrap().unwrap();
        assert_eq!(frame.addr(), Some(0x1234));
        assert_eq!(frame.user(), &[9, 9]);
    }

    #[test]
    fn zero_byte_link_address_variant() {
        let p = Ft12Params::new(0).unwrap();
        let bytes = encode_fixed_p(0x40, 0, p).unwrap();
        assert_eq!(bytes.len(), 4, "无地址域时固定帧只有 4 字节");
        let (frame, _) = parse_frame_p(&bytes, p).unwrap().unwrap();
        assert_eq!(frame.addr(), Some(0));
        // 地址放不进 0 字节地址域
        assert!(matches!(
            encode_fixed_p(0x40, 5, p),
            Err(Ft12Error::AddrTooWide { .. })
        ));
    }

    #[test]
    fn addr_too_wide_for_one_byte() {
        assert!(matches!(
            encode_fixed_p(0x40, 0x1234, P1),
            Err(Ft12Error::AddrTooWide { .. })
        ));
    }

    #[test]
    fn max_data_depends_on_addr_size() {
        assert_eq!(P1.max_data(), 253);
        assert_eq!(Ft12Params::new(2).unwrap().max_data(), 252);
        assert_eq!(Ft12Params::new(0).unwrap().max_data(), 254);
    }

    // ---- 流式解码器的重同步纪律 ----

    #[test]
    fn stream_drops_whole_bad_variable_frame_and_recovers() {
        // 一帧校验和错误的可变帧(整帧应被丢弃, 而不是逐字节滑动), 后跟一帧好的固定帧。
        let mut bad = encode_variable_p(0x43, 1, &[0x68, 0x68, 0xE5, 0x68, 0x01], P1).unwrap();
        let n = bad.len();
        bad[n - 2] ^= 0xFF; // 破坏校验和
        let good = encode_fixed_p(0x40, 1, P1).unwrap();

        let mut st = Ft12Stream::new(P1);
        st.push(&bad);
        let e = st.next_frame().unwrap_err();
        assert!(matches!(e, Ft12Error::BadChecksum { .. }));
        assert_eq!(st.buffered(), 0, "坏帧应整帧丢弃(不能留下 0x68/0xE5 被误判成新帧)");

        st.push(&good);
        let f = st.next_frame().unwrap().unwrap();
        assert_eq!(f, Ft12Frame::Fixed { ctrl: 0x40, addr: 1 });
    }

    #[test]
    fn stream_suppresses_single_ack_right_after_an_error() {
        let mut st = Ft12Stream::new(P1);
        // 先制造一次错误(非法起始字节), 随后紧跟一个 E5。
        st.push(&[0x00, 0xE5]);
        assert!(st.next_frame().is_err()); // 跳过 0x00, 进入 resync
        // resync 期间 E5 不被接受(被丢弃)
        assert!(st.next_frame().unwrap().is_none());
        assert_eq!(st.buffered(), 0, "出错的 E5 应被丢弃而不是当成确认");
        // 线路空闲后重新接受 E5
        st.mark_idle();
        st.push(&[0xE5]);
        assert_eq!(st.next_frame().unwrap(), Some(Ft12Frame::SingleAck));
    }

    #[test]
    fn stream_frames_can_come_in_fragments() {
        let bytes = encode_variable_p(0x43, 1, &[1, 2, 3], P1).unwrap();
        let mut st = Ft12Stream::new(P1);
        for chunk in bytes.chunks(3) {
            st.push(chunk);
            if let Some(f) = st.next_frame().unwrap() {
                assert_eq!(f.addr(), Some(1));
                assert_eq!(f.user(), &[1, 2, 3]);
                return;
            }
        }
        panic!("分片喂入应能拼出整帧");
    }
}

//! IEC 60870-5-2 **FT1.2** 链路层编解码(IEC 60870-5-101/102 的链路层)。
//!
//! 与 IEC 60870-5-104 的 APCI(0x68 + 单字节长度 + 4 字节控制域 + 15 位序号滑窗)
//! 完全是两套东西。FT1.2 定义三种帧:
//!
//! ```text
//! 单字符帧      : E5                                     (无用户数据的肯定确认)
//! 固定帧长 (5B) : 10 | C | A | CS | 16                    (复位链路/请求链路状态/请求1·2级数据)
//! 可变帧长      : 68 | L | L | 68 | C | A | [用户数据] | CS | 16
//! ```
//!
//! - `L`(写两遍): 控制域(1) + 链路地址(1) + 用户数据长度 ⇒ 整帧长 = L + 6。
//! - `CS`: 控制域、链路地址、用户数据逐字节 8 位算术和(取低 8 位)。
//! - `C`(控制域): bit7=DIR(方向), bit6=PRM(1=启动站/主站, 0=从动站), 其余位含义随 PRM 变:
//!   - PRM=1: bit5=FCB(帧计数位, 交替), bit4=FCV(帧计数有效), bits0-3=功能码
//!   - PRM=0: bit5=ACD(请求访问: 有 1 级数据待取), bit4=DFC(数据流控), bits0-3=功能码
//! - `A`(链路地址): 1 字节二级站地址, 0..=254, 255=广播。
//!
//! 本模块只做纯编解码(不碰 IO/状态),链路状态机见 102 主站/从站驱动。

/// 固定帧长起始符。
pub const FT12_START_FIXED: u8 = 0x10;
/// 可变帧长起始符(也是类型 104 = C_CI_NA_2 的首字节,拆包必须按结构判断)。
pub const FT12_START_VARIABLE: u8 = 0x68;
/// 结束符。
pub const FT12_END: u8 = 0x16;
/// 单字符帧(肯定确认)。
pub const FT12_SINGLE_ACK: u8 = 0xE5;

// ---- 控制域位 ----
/// 方向位: 1 = 启动站→从动站。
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
    /// 测试链路。
    pub const TEST_LINK: u8 = 2;
    /// 发送/确认 用户数据(可变帧, 从动站回 E5 或否定确认)。
    pub const SEND_CONFIRM: u8 = 3;
    /// 发送/无回答 用户数据(可变帧, 从动站不回确认)。
    pub const SEND_NO_REPLY: u8 = 4;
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
    /// 否定确认。
    pub const NACK: u8 = 1;
    /// 响应用户数据(可变帧)。
    pub const USER_DATA: u8 = 8;
    /// 无所请求的用户数据(固定帧)。
    pub const NO_USER_DATA: u8 = 9;
    /// 链路状态(固定帧, 回应「请求链路状态」)。
    pub const LINK_STATUS: u8 = 11;
}

/// 一帧 FT1.2。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ft12Frame {
    /// 单字符肯定确认 `E5`。
    SingleAck,
    /// 固定帧长:`10 C A CS 16`。
    Fixed { ctrl: u8, addr: u8 },
    /// 可变帧长:`68 L L 68 C A [user] CS 16`。
    Variable { ctrl: u8, addr: u8, user: Vec<u8> },
}

impl Ft12Frame {
    /// 控制域(单字符帧没有)。
    pub fn ctrl(&self) -> Option<u8> {
        match self {
            Ft12Frame::SingleAck => None,
            Ft12Frame::Fixed { ctrl, .. } | Ft12Frame::Variable { ctrl, .. } => Some(*ctrl),
        }
    }

    /// 链路地址(单字符帧没有)。
    pub fn addr(&self) -> Option<u8> {
        match self {
            Ft12Frame::SingleAck => None,
            Ft12Frame::Fixed { addr, .. } | Ft12Frame::Variable { addr, .. } => Some(*addr),
        }
    }

    /// 用户数据(仅可变帧有)。
    pub fn user(&self) -> &[u8] {
        match self {
            Ft12Frame::Variable { user, .. } => user,
            _ => &[],
        }
    }

    /// 功能码(控制域低 4 位)。
    pub fn fc(&self) -> Option<u8> {
        self.ctrl().map(|c| c & CTRL_FC_MASK)
    }

    /// 是否来自启动站(PRM=1)。
    pub fn is_primary(&self) -> bool {
        self.ctrl().map(|c| c & CTRL_PRM != 0).unwrap_or(false)
    }

    /// 从动站帧是否置了 ACD(还有 1 级数据待取)。
    pub fn has_acd(&self) -> bool {
        self.ctrl().map(|c| c & CTRL_PRM == 0 && c & CTRL_ACD != 0).unwrap_or(false)
    }

    /// 从动站帧是否置了 DFC(表计忙)。
    pub fn has_dfc(&self) -> bool {
        self.ctrl().map(|c| c & CTRL_PRM == 0 && c & CTRL_DFC != 0).unwrap_or(false)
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
    #[error("校验和错误: 计算 {calc:#04X}, 帧内 {got:#04X}")]
    BadChecksum { calc: u8, got: u8 },
    #[error("结束符不是 0x16(实际 0x{0:02X})")]
    BadEnd(u8),
    #[error("用户数据过长: {0} 字节(上限 253)")]
    UserTooLong(usize),
}

/// 8 位算术校验和(控制域 + 链路地址 + 用户数据逐字节累加)。
pub fn checksum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |acc, b| acc.wrapping_add(*b))
}

/// 编码固定帧长(5 字节)。
pub fn encode_fixed(ctrl: u8, addr: u8) -> [u8; 5] {
    [
        FT12_START_FIXED,
        ctrl,
        addr,
        checksum(&[ctrl, addr]),
        FT12_END,
    ]
}

/// 编码可变帧长。
///
/// 用户数据上限 253 字节(`L` 单字节只能表示 255, 其中 2 字节是控制域+链路地址)。
pub fn encode_variable(ctrl: u8, addr: u8, user: &[u8]) -> Result<Vec<u8>, Ft12Error> {
    if user.len() > 253 {
        return Err(Ft12Error::UserTooLong(user.len()));
    }
    let l = (2 + user.len()) as u8;
    let mut out = Vec::with_capacity(user.len() + 8);
    out.push(FT12_START_VARIABLE);
    out.push(l);
    out.push(l);
    out.push(FT12_START_VARIABLE);
    out.push(ctrl);
    out.push(addr);
    out.extend_from_slice(user);
    let mut sum = checksum(&[ctrl, addr]);
    sum = sum.wrapping_add(checksum(user));
    out.push(sum);
    out.push(FT12_END);
    Ok(out)
}

/// 编码单字符确认。
pub fn encode_single_ack() -> [u8; 1] {
    [FT12_SINGLE_ACK]
}

impl Ft12Frame {
    /// 编码成字节流。
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Ft12Frame::SingleAck => encode_single_ack().to_vec(),
            Ft12Frame::Fixed { ctrl, addr } => encode_fixed(*ctrl, *addr).to_vec(),
            Ft12Frame::Variable { ctrl, addr, user } => {
                encode_variable(*ctrl, *addr, user).unwrap_or_default()
            }
        }
    }
}

/// 解析结果: `Ok(Some((帧, 消耗字节数)))` = 拿到一帧;
/// `Ok(None)` = 数据还不够一帧(继续读);
/// `Err(_)` = 当前位置不是合法帧(调用方应**丢弃 1 个字节**再重试, 以重同步)。
pub fn parse_frame(buf: &[u8]) -> Result<Option<(Ft12Frame, usize)>, Ft12Error> {
    if buf.is_empty() {
        return Ok(None);
    }
    match buf[0] {
        FT12_SINGLE_ACK => {
            // E5 单字符帧。注意: 可变帧的用户数据里也可能出现 0xE5, 但那种情况
            // 只会在按长度消费掉整帧之后才被走到, 这里只处理"帧首"。
            Ok(Some((Ft12Frame::SingleAck, 1)))
        }
        FT12_START_FIXED => {
            if buf.len() < 5 {
                return Ok(None);
            }
            if buf[4] != FT12_END {
                return Err(Ft12Error::BadEnd(buf[4]));
            }
            let calc = checksum(&buf[1..3]);
            if calc != buf[3] {
                return Err(Ft12Error::BadChecksum { calc, got: buf[3] });
            }
            Ok(Some((
                Ft12Frame::Fixed { ctrl: buf[1], addr: buf[2] },
                5,
            )))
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
            // L 至少含控制域+链路地址 = 2。
            if l < 2 {
                return Err(Ft12Error::LengthMismatch(buf[1], buf[2]));
            }
            let total = l + 6; // 68 L L 68 + (C A user) + CS + 16
            if buf.len() < total {
                return Ok(None);
            }
            let body_end = 4 + l; // 控制域起始 4, 长度 l
            let calc = checksum(&buf[4..body_end]);
            let got = buf[body_end];
            if calc != got {
                return Err(Ft12Error::BadChecksum { calc, got });
            }
            if buf[body_end + 1] != FT12_END {
                return Err(Ft12Error::BadEnd(buf[body_end + 1]));
            }
            let ctrl = buf[4];
            let addr = buf[5];
            let user = buf[6..body_end].to_vec();
            Ok(Some((Ft12Frame::Variable { ctrl, addr, user }, total)))
        }
        other => Err(Ft12Error::BadStart(other)),
    }
}

/// 从字节流里连续提取完整帧(带重同步):非法字节丢弃 1 个后重试。
/// 返回 (提取出的帧, 未消费的剩余字节)。
pub fn extract_frames(buf: &mut Vec<u8>) -> Vec<Ft12Frame> {
    let mut out = Vec::new();
    let mut off = 0usize;
    while off < buf.len() {
        match parse_frame(&buf[off..]) {
            Ok(Some((frame, used))) => {
                out.push(frame);
                off += used;
            }
            Ok(None) => break,
            Err(_) => {
                off += 1; // 重同步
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

    #[test]
    fn fixed_frame_roundtrip() {
        let ctrl = CTRL_DIR | CTRL_PRM | CTRL_FCV | fc::RESET_REMOTE_LINK;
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
        // 一条 102 召唤命令作为用户数据。
        let user = vec![0x68u8, 0x01, 0x06, 0x00, 0x01, 0x00, 0x00, 0x00];
        let ctrl = CTRL_DIR | CTRL_PRM | CTRL_FCB | CTRL_FCV | fc::SEND_CONFIRM;
        let bytes = encode_variable(ctrl, 0x0A, &user).unwrap();
        // 68 L L 68 C A user CS 16
        assert_eq!(bytes[0], 0x68);
        assert_eq!(bytes[1], bytes[2]);
        assert_eq!(bytes[1] as usize, 2 + user.len());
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
        let mut buf = vec![0x00, 0xFF, 0x10, 0x00]; // 垃圾
        let good = encode_fixed(0x40, 0x02);
        buf.extend_from_slice(&good);
        let frames = extract_frames(&mut buf);
        assert_eq!(frames.len(), 1, "应跳过垃圾拿到 1 帧, 实际 {frames:?}");
        assert_eq!(frames[0], Ft12Frame::Fixed { ctrl: 0x40, addr: 0x02 });
        assert!(buf.is_empty(), "完整帧应被消费");
    }

    #[test]
    fn fc_decoding_secondary() {
        // 从动站: PRM=0, ACD=1, FC=8(响应用户数据)
        let ctrl = CTRL_DIR | CTRL_ACD | fc::USER_DATA;
        let frame = Ft12Frame::Variable { ctrl, addr: 1, user: vec![] };
        assert!(!frame.is_primary());
        assert!(frame.has_acd());
        assert!(!frame.has_dfc());
        assert_eq!(frame.fc(), Some(8));
    }

    #[test]
    fn user_too_long_rejected() {
        assert!(encode_variable(0, 1, &vec![0u8; 254]).is_err());
    }
}

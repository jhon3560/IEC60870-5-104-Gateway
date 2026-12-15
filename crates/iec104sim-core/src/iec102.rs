//! IEC 60870-5-102 (电能累计量传输) ASDU 层编解码。
//!
//! 链路层 APCI 与 IEC 60870-5-104 完全一致 —— 起始字节 0x68、长度、4 字节控制域
//! (I/S/U 帧、发送/接收序号、K-W 窗口、T0-T3)。本模块只实现 **ASDU 层**差异:
//! IEC102 用累计量类型 M_IT_*_2(类型 2..=13)、初始化结束 M_EI_NA_2(70)、
//! 召唤命令 C_CI_*_2(类型 104..=115)与 C_RD_NA_2(100)。
//!
//! 本模块为纯函数、不依赖运行时状态,便于做字节序往返单元测试(也复用
//! [`crate::asdu_encode`] 的 CP56Time2a / [`crate::decode`] 的 CP56Time2a 解码)。

use crate::asdu_encode::encode_cp56time2a;
use crate::decode::{decode_cp56time2a, Cp56Time2a};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::fmt;

/// IEC 60870-5-102 ASDU 类型标识(步骤1 所需子集)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Iec102TypeId {
    /// 单点信息带时标(类型 1)。
    MSpTa2 = 1,
    /// 计费累计量 4 字节(类型 2)。
    MItTa2 = 2,
    /// 计费累计量 3 字节(类型 3)。
    MItTb2 = 3,
    /// 计费累计量 2 字节(类型 4)。
    MItTc2 = 4,
    /// 周期复算计费累计量 4/3/2 字节(类型 5/6/7)。
    MItTd2 = 5,
    MItTe2 = 6,
    MItTf2 = 7,
    /// 运行累计量 4/3/2 字节(类型 8/9/10)。
    MItTg2 = 8,
    MItTh2 = 9,
    MItTi2 = 10,
    /// 周期复算运行累计量 4/3/2 字节(类型 11/12/13)。
    MItTk2 = 11,
    MItTl2 = 12,
    MItTm2 = 13,
    /// 初始化结束(类型 70)。
    MEiNa2 = 70,
    /// 读制造商产品规格(类型 100)。
    CRdNa2 = 100,
    /// 读最老积分周期计费累计量(类型 104)。
    CCiNa2 = 104,
    CCiNb2 = 105,
    CCiNc2 = 106,
    CCiNd2 = 107,
    CCiNe2 = 108,
    CCiNf2 = 109,
    CCiNg2 = 110,
    CCiNh2 = 111,
    /// 读最老积分周期运行累计量(类型 112)。
    CCiNi2 = 112,
    CCiNj2 = 113,
    CCiNk2 = 114,
    CCiNl2 = 115,
}

/// 一个累计量信息对象。累计值按 `value_bytes`(4/3/2)实际宽度编码。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccumulatedQuantity {
    /// 记录地址(Record Identification,2 字节)。
    pub rri: u16,
    /// 累计值(小端,非负)。按 `value_bytes` 截断/补齐到 4/3/2 字节。
    pub value: u32,
    /// 字节宽度:4 = 类型2/5/8/11,3 = 类型3/6/9/12,2 = 类型4/7/10/13。
    pub value_bytes: u8,
    /// IV(无效)。
    pub iv: bool,
    /// CY(进位/carry)。
    pub cy: bool,
    /// CA(计数器被人工调整)。
    pub ca_adj: bool,
    /// 序号 0..31。
    pub sequence: u8,
    /// CP56Time2a 时标。
    pub timestamp: Option<DateTime<Utc>>,
}

/// ASDU 内的一个信息对象。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Iec102Object {
    /// 累计量(M_IT_*_2)。
    Accumulated(AccumulatedQuantity),
    /// 召唤命令(C_CI_*_2 / C_RD_NA_2),携带目标记录地址 RRI。
    Command { rri: u16 },
    /// 初始化结束(M_EI_NA_2),无对象体。
    EndOfInit,
}

/// 一条解码后的 IEC102 ASDU。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Iec102Asdu {
    pub type_id: Iec102TypeId,
    /// 传送原因(2 字节,小端)。
    pub cause: u16,
    /// 公共地址(2 字节,小端)。
    pub common_address: u16,
    /// SQ = false(单对象逐个),总召唤/累计量召唤均不打包。
    pub sq: bool,
    pub objects: Vec<Iec102Object>,
}

/// 一条完整 APDU 的解码结果(含对端发送/接收序号)。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Iec102Frame {
    pub peer_send_seq: u16,
    pub peer_recv_seq: u16,
    pub asdu: Iec102Asdu,
}

impl Iec102TypeId {
    /// 短显示名。
    pub fn name(&self) -> &'static str {
        match self {
            Self::MSpTa2 => "M_SP_TA_2",
            Self::MItTa2 => "M_IT_TA_2",
            Self::MItTb2 => "M_IT_TB_2",
            Self::MItTc2 => "M_IT_TC_2",
            Self::MItTd2 => "M_IT_TD_2",
            Self::MItTe2 => "M_IT_TE_2",
            Self::MItTf2 => "M_IT_TF_2",
            Self::MItTg2 => "M_IT_TG_2",
            Self::MItTh2 => "M_IT_TH_2",
            Self::MItTi2 => "M_IT_TI_2",
            Self::MItTk2 => "M_IT_TK_2",
            Self::MItTl2 => "M_IT_TL_2",
            Self::MItTm2 => "M_IT_TM_2",
            Self::MEiNa2 => "M_EI_NA_2",
            Self::CRdNa2 => "C_RD_NA_2",
            Self::CCiNa2 => "C_CI_NA_2",
            Self::CCiNb2 => "C_CI_NB_2",
            Self::CCiNc2 => "C_CI_NC_2",
            Self::CCiNd2 => "C_CI_ND_2",
            Self::CCiNe2 => "C_CI_NE_2",
            Self::CCiNf2 => "C_CI_NF_2",
            Self::CCiNg2 => "C_CI_NG_2",
            Self::CCiNh2 => "C_CI_NH_2",
            Self::CCiNi2 => "C_CI_NI_2",
            Self::CCiNj2 => "C_CI_NJ_2",
            Self::CCiNk2 => "C_CI_NK_2",
            Self::CCiNl2 => "C_CI_NL_2",
        }
    }

    /// 是否为累计量类型(2..=13)。
    pub fn is_accumulated(&self) -> bool {
        matches!(
            self,
            Self::MItTa2
                | Self::MItTb2
                | Self::MItTc2
                | Self::MItTd2
                | Self::MItTe2
                | Self::MItTf2
                | Self::MItTg2
                | Self::MItTh2
                | Self::MItTi2
                | Self::MItTk2
                | Self::MItTl2
                | Self::MItTm2
        )
    }

    /// 累计值字节宽度(4/3/2)。非累计量返回 None。
    pub fn value_bytes(&self) -> Option<u8> {
        match self {
            Self::MItTa2 | Self::MItTd2 | Self::MItTg2 | Self::MItTk2 => Some(4),
            Self::MItTb2 | Self::MItTe2 | Self::MItTh2 | Self::MItTl2 => Some(3),
            Self::MItTc2 | Self::MItTf2 | Self::MItTi2 | Self::MItTm2 => Some(2),
            _ => None,
        }
    }

    /// 从类型编号解析。
    pub fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            1 => Self::MSpTa2,
            2 => Self::MItTa2,
            3 => Self::MItTb2,
            4 => Self::MItTc2,
            5 => Self::MItTd2,
            6 => Self::MItTe2,
            7 => Self::MItTf2,
            8 => Self::MItTg2,
            9 => Self::MItTh2,
            10 => Self::MItTi2,
            11 => Self::MItTk2,
            12 => Self::MItTl2,
            13 => Self::MItTm2,
            70 => Self::MEiNa2,
            100 => Self::CRdNa2,
            104 => Self::CCiNa2,
            105 => Self::CCiNb2,
            106 => Self::CCiNc2,
            107 => Self::CCiNd2,
            108 => Self::CCiNe2,
            109 => Self::CCiNf2,
            110 => Self::CCiNg2,
            111 => Self::CCiNh2,
            112 => Self::CCiNi2,
            113 => Self::CCiNj2,
            114 => Self::CCiNk2,
            115 => Self::CCiNl2,
            _ => return None,
        })
    }

    /// 反向:类型标识 → 数值 TypeID。
    pub fn as_u8(self) -> u8 {
        self as u8
    }
}

/// 只编码 **ASDU 体**(不含任何链路层封装):102 的 ASDU 与链路层无关,
/// 既可以套 104 APCI(`encode_iec102_frame`,历史方言),也可以套 FT1.2 可变帧
/// (`encode_iec102_ft12`,标准 102 链路层)。
pub fn encode_iec102_asdu(asdu: &Iec102Asdu) -> Vec<u8> {
    let mut a = Vec::with_capacity(16);
    a.push(asdu.type_id.as_u8());
    // VSQ: SQ bit(7)=0(单对象逐个),低 7 位 = 对象数。
    a.push(((asdu.sq as u8) << 7) | (asdu.objects.len() as u8 & 0x7F));
    a.extend_from_slice(&asdu.cause.to_le_bytes());
    a.extend_from_slice(&asdu.common_address.to_le_bytes());
    for obj in &asdu.objects {
        match obj {
            Iec102Object::Accumulated(q) => {
                a.extend_from_slice(&q.rri.to_le_bytes());
                a.extend_from_slice(&encode_count_value(q.value, q.value_bytes));
                // F 标志: bit7=CA, bit6=CY, bit5=IV, bit4..0=序号。
                // F 字节:bit0-4 序号, bit5 CY, bit6 CA, bit7 IV(与 101 BCR 一致)。
                let flag = ((q.iv as u8) << 7)
                    | ((q.ca_adj as u8) << 6)
                    | ((q.cy as u8) << 5)
                    | (q.sequence & 0x1F);
                a.push(flag);
                let ts = q.timestamp.unwrap_or_else(Utc::now);
                a.extend_from_slice(&encode_cp56time2a(ts, q.iv));
            }
            Iec102Object::Command { rri } => {
                a.extend_from_slice(&rri.to_le_bytes());
            }
            Iec102Object::EndOfInit => {}
        }
    }
    a
}

/// 编码一条 IEC102 ASDU 套 **104 APCI** 的帧(历史方言:**不是**标准 102 链路层)。
/// `ssn`/`rsn` 为发送/接收序号。
pub fn encode_iec102_frame(ssn: u16, rsn: u16, asdu: &Iec102Asdu) -> Vec<u8> {
    let a = encode_iec102_asdu(asdu);
    // APDU 封装: 0x68 + LEN + 控制域 + ASDU。
    let mut out = Vec::with_capacity(6 + a.len());
    out.push(0x68);
    out.push((4 + a.len()) as u8);
    out.push(((ssn << 1) & 0xFF) as u8);
    out.push(((ssn >> 7) & 0xFF) as u8);
    out.push(((rsn << 1) & 0xFF) as u8);
    out.push(((rsn >> 7) & 0xFF) as u8);
    out.extend_from_slice(&a);
    out
}

/// 把累计值按宽度编码为小端字节。
fn encode_count_value(value: u32, width: u8) -> Vec<u8> {
    let le = value.to_le_bytes(); // [b0,b1,b2,b3]
    match width {
        2 => le[..2].to_vec(),
        3 => le[..3].to_vec(),
        _ => le.to_vec(),
    }
}

/// 只解码 **ASDU 体**(不含链路层封装)。
pub fn decode_iec102_asdu(asdu: &[u8]) -> Result<Iec102Asdu, Iec102Error> {
    if asdu.len() < 6 {
        return Err(Iec102Error::TruncatedAsdu);
    }
    let type_id = Iec102TypeId::from_u8(asdu[0])
        .ok_or(Iec102Error::UnknownType(asdu[0]))?;
    let vsq = asdu[1];
    let sq = vsq & 0x80 != 0;
    let count = (vsq & 0x7F) as usize;
    let cause = u16::from_le_bytes([asdu[2], asdu[3]]);
    let common_address = u16::from_le_bytes([asdu[4], asdu[5]]);
    let mut pos = 6;
    let mut objects = Vec::with_capacity(count);

    for _ in 0..count {
        if type_id.is_accumulated() {
            // RRI(2) + value + F(1) + CP56(7)。
            if asdu.len() < pos + 2 {
                return Err(Iec102Error::TruncatedObject);
            }
            let rri = u16::from_le_bytes([asdu[pos], asdu[pos + 1]]);
            pos += 2;
            let width = type_id.value_bytes().unwrap_or(4);
            let (value, vlen) = decode_count_value(&asdu[pos..], width as usize)?;
            pos += vlen;
            if asdu.len() < pos + 1 {
                return Err(Iec102Error::TruncatedObject);
            }
            let flag = asdu[pos];
            pos += 1;
            // F 字节位布局与 IEC 60870-5-101 BCR 一致(本项目 104 路径 master.rs 同此):
            // bit0-4=序号, bit5=CY(进位), bit6=CA(计数器被调整), bit7=IV(无效)。
            const CY_BIT: u8 = 0x20;
            const CA_BIT: u8 = 0x40;
            const IV_BIT: u8 = 0x80;
            let ca_adj = flag & CA_BIT != 0;
            let cy = flag & CY_BIT != 0;
            let iv = flag & IV_BIT != 0;
            let sequence = flag & 0x1F;
            // CP56 时标在对象体内。
            if asdu.len() < pos + 7 {
                return Err(Iec102Error::TruncatedObject);
            }
            let ts = decode_cp56time2a(&asdu[pos..pos + 7])
                .and_then(|c: Cp56Time2a| c.to_datetime());
            pos += 7;
            objects.push(Iec102Object::Accumulated(AccumulatedQuantity {
                rri,
                value,
                value_bytes: width,
                iv,
                cy,
                ca_adj,
                sequence,
                timestamp: ts,
            }));
        } else if matches!(type_id, Iec102TypeId::CRdNa2) || is_command(type_id) {
            if asdu.len() < pos + 2 {
                return Err(Iec102Error::TruncatedObject);
            }
            let rri = u16::from_le_bytes([asdu[pos], asdu[pos + 1]]);
            pos += 2;
            objects.push(Iec102Object::Command { rri });
        } else if type_id == Iec102TypeId::MEiNa2 {
            // M_EI_NA_2 无对象体(每一步只产生一个对象)。
            objects.push(Iec102Object::EndOfInit);
            break;
        } else {
            // 单点信息等(步骤1 不处理,跳过该对象体)。
            return Err(Iec102Error::UnsupportedType(type_id));
        }
    }
    Ok(Iec102Asdu { type_id, cause, common_address, sq, objects })
}

/// 用 **FT1.2 可变帧**(标准 IEC 60870-5-102 链路层)封装一条 ASDU。
/// `ctrl` 见 [`crate::ft12`] 的控制域常量, `link_addr` 为二级站链路地址。
pub fn encode_iec102_ft12(ctrl: u8, link_addr: u8, asdu: &Iec102Asdu) -> Result<Vec<u8>, Iec102Error> {
    let body = encode_iec102_asdu(asdu);
    crate::ft12::encode_variable(ctrl, link_addr, &body)
        .map_err(|e| Iec102Error::LinkFrame(e.to_string()))
}

/// 解码一条 IEC102 I 帧(104 APCI 封装的历史方言)。仅解析 I 帧中的 ASDU;
/// U/S 帧返回 [`Iec102Error::NotIFrame`]。
pub fn decode_iec102_frame(data: &[u8]) -> Result<Iec102Frame, Iec102Error> {
    if data.len() < 6 {
        return Err(Iec102Error::TooShort(data.len()));
    }
    if data[0] != 0x68 {
        return Err(Iec102Error::InvalidStart(data[0]));
    }
    // I 帧判定: ctrl1 bit0 = 0。
    if data[2] & 0x01 != 0 {
        return Err(Iec102Error::NotIFrame);
    }
    // N(S)/N(R) 是 15 位序号(IEC 60870-5-104 §5.2,ctrl 中左移 1 位存放)。
    // 旧实现掩 0x0FFF(12 位):N(S) 到 4096 就回绕错位 —— 已与 encode 的 15 位不对称。
    let peer_send_seq = (((data[2] as u16) >> 1) | ((data[3] as u16) << 7)) & 0x7FFF;
    let peer_recv_seq = (((data[4] as u16) >> 1) | ((data[5] as u16) << 7)) & 0x7FFF;
    let asdu = decode_iec102_asdu(&data[6..])?;
    Ok(Iec102Frame { peer_send_seq, peer_recv_seq, asdu })
}

/// 判断是否为召唤命令(C_CI_*_2)。
fn is_command(t: Iec102TypeId) -> bool {
    matches!(t, Iec102TypeId::CCiNa2
        | Iec102TypeId::CCiNb2
        | Iec102TypeId::CCiNc2
        | Iec102TypeId::CCiNd2
        | Iec102TypeId::CCiNe2
        | Iec102TypeId::CCiNf2
        | Iec102TypeId::CCiNg2
        | Iec102TypeId::CCiNh2
        | Iec102TypeId::CCiNi2
        | Iec102TypeId::CCiNj2
        | Iec102TypeId::CCiNk2
        | Iec102TypeId::CCiNl2)
}

/// 解码累计值(小端),返回 (值, 消费字节数)。
fn decode_count_value(bytes: &[u8], width: usize) -> Result<(u32, usize), Iec102Error> {
    if bytes.len() < width {
        return Err(Iec102Error::TruncatedObject);
    }
    let mut buf = [0u8; 4];
    buf[..width].copy_from_slice(&bytes[..width]);
    Ok((u32::from_le_bytes(buf), width))
}

/// IEC102 编解码错误。
#[derive(Debug, thiserror::Error)]
pub enum Iec102Error {
    #[error("帧过短: {0} 字节")]
    TooShort(usize),
    #[error("无效起始字节: 0x{0:02X}")]
    InvalidStart(u8),
    #[error("非 I 帧")]
    NotIFrame,
    #[error("ASDU 体截断")]
    TruncatedAsdu,
    #[error("对象体截断")]
    TruncatedObject,
    #[error("未知类型标识: {0}")]
    UnknownType(u8),
    #[error("暂不支持的类型: {0}")]
    UnsupportedType(Iec102TypeId),
    #[error("链路层封装失败: {0}")]
    LinkFrame(String),
}

impl fmt::Display for Iec102TypeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    /// 构造一个 M_IT_TA_2(类型 2,4 字节计费累计量)ASDU。
    fn sample_asdu(ca: u16, rri: u16, value: u32, width: u8) -> Iec102Asdu {
        Iec102Asdu {
            type_id: Iec102TypeId::MItTa2,
            cause: 3, // 突发(spontaneous)
            common_address: ca,
            sq: false,
            objects: vec![Iec102Object::Accumulated(AccumulatedQuantity {
                rri,
                value,
                value_bytes: width,
                iv: false,
                cy: false,
                ca_adj: false,
                sequence: 0,
                timestamp: Some(Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap()),
            })],
        }
    }

    #[test]
    fn m_it_ta_2_four_byte_roundtrip() {
        let asdu = sample_asdu(1, 0x0102, 0x12345678, 4);
        let frame = encode_iec102_frame(5, 3, &asdu);
        // APDU: 0x68 LEN ctrl(4) ASDU。
        assert_eq!(frame[0], 0x68);
        assert_eq!((frame[1] as usize), 4 + 6 + (2 + 4 + 1 + 7)); // 4 ctrl + ASDU(2+2+2 + obj)
        let decoded = decode_iec102_frame(&frame).unwrap();
        assert_eq!(decoded.peer_send_seq, 5);
        assert_eq!(decoded.peer_recv_seq, 3);
        assert_eq!(decoded.asdu.type_id, Iec102TypeId::MItTa2);
        assert_eq!(decoded.asdu.common_address, 1);
        assert_eq!(decoded.asdu.objects.len(), 1);
        match &decoded.asdu.objects[0] {
            Iec102Object::Accumulated(q) => {
                assert_eq!(q.rri, 0x0102);
                assert_eq!(q.value, 0x12345678);
                assert_eq!(q.value_bytes, 4);
                assert_eq!(q.sequence, 0);
                assert!(!q.iv);
                assert_eq!(q.timestamp.unwrap().timestamp(), 1767323045);
            }
            other => panic!("expected Accumulated, got {other:?}"),
        }
        // 再编码 → 再解码,字节一致(往返稳定)。
        let re = encode_iec102_frame(5, 3, &decoded.asdu);
        assert_eq!(frame, re);
    }

    #[test]
    fn m_it_tb_2_three_byte_value() {
        let asdu = Iec102Asdu {
            type_id: Iec102TypeId::MItTb2,
            cause: 5,
            common_address: 2,
            sq: false,
            objects: vec![Iec102Object::Accumulated(AccumulatedQuantity {
                rri: 9,
                value: 0x00ABCDEF, // 截断到 3 字节
                value_bytes: 3,
                iv: false,
                cy: true,
                ca_adj: true,
                sequence: 7,
                timestamp: Some(Utc.with_ymd_and_hms(2026, 3, 4, 5, 6, 7).unwrap()),
            })],
        };
        let frame = encode_iec102_frame(0, 0, &asdu);
        let d = decode_iec102_frame(&frame).unwrap();
        match &d.asdu.objects[0] {
            Iec102Object::Accumulated(q) => {
                assert_eq!(q.value & 0xFFFFFF, 0xABCDEF);
                assert_eq!(q.value_bytes, 3);
                assert!(q.cy);
                assert!(q.ca_adj);
                assert_eq!(q.sequence, 7);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn command_c_ci_na_2_roundtrip() {
        let asdu = Iec102Asdu {
            type_id: Iec102TypeId::CCiNa2,
            cause: 6, // activation
            common_address: 1,
            sq: false,
            objects: vec![Iec102Object::Command { rri: 0 }],
        };
        let frame = encode_iec102_frame(1, 0, &asdu);
        let d = decode_iec102_frame(&frame).unwrap();
        assert_eq!(d.asdu.type_id, Iec102TypeId::CCiNa2);
        assert_eq!(d.asdu.objects[0], Iec102Object::Command { rri: 0 });
    }

    #[test]
    fn end_of_init_no_objects() {
        let asdu = Iec102Asdu {
            type_id: Iec102TypeId::MEiNa2,
            cause: 4,
            common_address: 1,
            sq: false,
            objects: vec![Iec102Object::EndOfInit],
        };
        let frame = encode_iec102_frame(0, 0, &asdu);
        let d = decode_iec102_frame(&frame).unwrap();
        assert_eq!(d.asdu.type_id, Iec102TypeId::MEiNa2);
        assert_eq!(d.asdu.objects, vec![Iec102Object::EndOfInit]);
    }

    #[test]
    fn rejects_non_iframe() {
        // U 帧 STARTDT ACT。
        let u = [0x68, 0x04, 0x07, 0x00, 0x00, 0x00];
        assert!(matches!(decode_iec102_frame(&u).unwrap_err(), Iec102Error::NotIFrame));
    }
}

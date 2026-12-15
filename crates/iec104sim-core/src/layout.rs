//! ASDU 地址域布局(IEC 60870-5-104 §7.2.1 允许的可配置变体)。
//!
//! 不同厂商 RTU 的 ASDU 地址域长度不统一:
//! - 公共地址(ASDU 地址): 1 或 2 字节
//! - 传送原因: 1 或 2 字节(2 字节时原因后跟 1 字节源发地址 OA)
//! - 信息体地址(IOA): 1/2/3 字节
//!
//! 默认组合 2/2/3 覆盖绝大多数设备;配置其他组合时主站收发帧都按
//! 此布局编解码。从站(模拟器)同理。

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AsduLayout {
    /// 公共地址(ASDU 地址)长度: 1 或 2 字节
    #[serde(default = "default_ca_len")]
    pub ca_len: u8,
    /// 传送原因长度: 1 或 2 字节
    #[serde(default = "default_cot_len")]
    pub cot_len: u8,
    /// 信息体地址(IOA)长度: 1/2/3 字节
    #[serde(default = "default_ioa_len")]
    pub ioa_len: u8,
    /// 归一化值(NVA)换算分母。标准 IEC 60870-5-101 §7.2.6.6 是 **32768**
    /// (NVA := F16[1..16] <-1 .. +1-2^-15>,lib60870 也是 /32768);
    /// 部分厂商/栈把它当 [-32767, +32767] 用(32767 表示 +1.0),那种对端配 32767。
    #[serde(default = "default_norm_divisor")]
    pub normalized_divisor: u32,
}

fn default_ca_len() -> u8 { 2 }
fn default_cot_len() -> u8 { 2 }
fn default_ioa_len() -> u8 { 3 }
fn default_norm_divisor() -> u32 { 32768 }

impl Default for AsduLayout {
    fn default() -> Self {
        Self { ca_len: 2, cot_len: 2, ioa_len: 3, normalized_divisor: 32768 }
    }
}

impl AsduLayout {
    /// 校验布局合法性。
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=2).contains(&self.ca_len) {
            return Err("公共地址长度必须为 1 或 2 字节".into());
        }
        if !(1..=2).contains(&self.cot_len) {
            return Err("传送原因长度必须为 1 或 2 字节".into());
        }
        if !(1..=3).contains(&self.ioa_len) {
            return Err("信息体地址长度必须为 1/2/3 字节".into());
        }
        if self.normalized_divisor != 32768 && self.normalized_divisor != 32767 {
            return Err(format!(
                "归一化值换算分母只能是 32768(标准)或 32767(部分厂商), 实际 {}",
                self.normalized_divisor
            ));
        }
        Ok(())
    }

    /// 归一化值换算分母(f32 形式,便于直接乘除)。
    pub fn norm_divisor_f(&self) -> f32 {
        self.normalized_divisor as f32
    }

    /// ASDU 头长度: 类型标识(1) + VSQ(1) + COT + CA。
    pub fn asdu_header_len(&self) -> usize {
        2 + self.cot_len as usize + self.ca_len as usize
    }

    /// I 帧完整 ASDU 的最小长度(APCI 6 字节 + ASDU 头)。
    pub fn min_frame_len(&self) -> usize {
        6 + self.asdu_header_len()
    }

    // ---- 读取 ----

    /// 读 COT。`off` 指向 COT 起始(通常为 8)。返回 (cause, negative, test, originator)。
    pub fn read_cot(&self, data: &[u8], off: usize) -> Option<(u8, bool, bool, Option<u8>)> {
        let cause_byte = *data.get(off)?;
        let cot = cause_byte & 0x3F;
        let negative = cause_byte & 0x40 != 0;
        let test = cause_byte & 0x80 != 0;
        let originator = if self.cot_len >= 2 { Some(*data.get(off + 1)?) } else { None };
        Some((cot, negative, test, originator))
    }

    /// 读 CA。`off` 指向 CA 起始(2 字节 COT 时为 10,1 字节 COT 时为 9)。
    pub fn read_ca(&self, data: &[u8], off: usize) -> Option<u16> {
        match self.ca_len {
            1 => data.get(off).map(|b| *b as u16),
            2 => Some(u16::from_le_bytes([*data.get(off)?, *data.get(off + 1)?])),
            _ => None,
        }
    }

    /// 读 IOA。`off` 指向 IOA 起始。返回 (ioa, 消耗字节数)。
    pub fn read_ioa(&self, data: &[u8], off: usize) -> Option<(u32, usize)> {
        match self.ioa_len {
            1 => data.get(off).map(|b| (*b as u32, 1)),
            2 => Some((
                u16::from_le_bytes([*data.get(off)?, *data.get(off + 1)?]) as u32,
                2,
            )),
            3 => Some((
                u32::from_le_bytes([*data.get(off)?, *data.get(off + 1)?, *data.get(off + 2)?, 0]),
                3,
            )),
            _ => None,
        }
    }

    // ---- 写入 ----

    /// 写 COT(2 字节长度时附源发地址 OA)。
    pub fn write_cot(&self, out: &mut Vec<u8>, cause: u8, negative: bool, test: bool, originator: u8) {
        let mut b = cause & 0x3F;
        if negative { b |= 0x40; }
        if test { b |= 0x80; }
        out.push(b);
        if self.cot_len >= 2 {
            out.push(originator);
        }
    }

    /// 写 CA。
    pub fn write_ca(&self, out: &mut Vec<u8>, ca: u16) {
        let bytes = ca.to_le_bytes();
        match self.ca_len {
            1 => out.push(ca as u8),
            _ => out.extend_from_slice(&bytes),
        }
    }

    /// 写 IOA。
    pub fn write_ioa(&self, out: &mut Vec<u8>, ioa: u32) {
        let bytes = ioa.to_le_bytes();
        match self.ioa_len {
            1 => out.push(ioa as u8),
            2 => out.extend_from_slice(&bytes[..2]),
            _ => out.extend_from_slice(&bytes[..3]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_layout_is_2_2_3() {
        let l = AsduLayout::default();
        assert_eq!((l.ca_len, l.cot_len, l.ioa_len), (2, 2, 3));
        assert_eq!(l.asdu_header_len(), 6);
        assert_eq!(l.min_frame_len(), 12);
        assert!(l.validate().is_ok());
    }

    #[test]
    fn validate_rejects_bad_lengths() {
        assert!(AsduLayout { ca_len: 0, ..Default::default() }.validate().is_err());
        assert!(AsduLayout { ca_len: 3, ..Default::default() }.validate().is_err());
        assert!(AsduLayout { cot_len: 3, ..Default::default() }.validate().is_err());
        assert!(AsduLayout { ioa_len: 4, ..Default::default() }.validate().is_err());
        assert!(AsduLayout { ca_len: 1, cot_len: 1, ioa_len: 1, ..Default::default() }.validate().is_ok());
    }

    #[test]
    fn read_write_roundtrip_all_lengths() {
        for (ca_len, cot_len, ioa_len) in [(1, 1, 1), (1, 2, 2), (2, 1, 3), (2, 2, 3)] {
            let l = AsduLayout { ca_len, cot_len, ioa_len, ..Default::default() };
            // COT
            let mut buf = Vec::new();
            l.write_cot(&mut buf, 3, true, false, 0xAB);
            let (cot, neg, test, oa) = l.read_cot(&buf, 0).unwrap();
            assert_eq!(cot, 3);
            assert!(neg);
            assert!(!test);
            assert_eq!(oa, if cot_len == 2 { Some(0xAB) } else { None });
            // CA
            let mut buf = Vec::new();
            l.write_ca(&mut buf, 0x1234);
            assert_eq!(l.read_ca(&buf, 0).unwrap(), if ca_len == 1 { 0x34 } else { 0x1234 });
            // IOA
            let mut buf = Vec::new();
            l.write_ioa(&mut buf, 0x010203);
            let (ioa, n) = l.read_ioa(&buf, 0).unwrap();
            assert_eq!(n, ioa_len as usize);
            assert_eq!(ioa & ((1 << (8 * ioa_len)) - 1), 0x010203 & ((1 << (8 * ioa_len)) - 1));
        }
    }
}

use serde::{Deserialize, Serialize};

/// IEC 104 APCI frame types.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FrameType {
    /// I-frame (Information transfer)
    IFrame {
        send_seq: u16,
        recv_seq: u16,
        asdu_type: u8,
        cause: u8,
        common_address: u16,
    },
    /// S-frame (Supervisory)
    SFrame {
        recv_seq: u16,
    },
    /// U-frame (Unnumbered)
    UFrame {
        kind: UFrameKind,
    },
}

/// U-frame subtypes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UFrameKind {
    StartDtAct,
    StartDtCon,
    StopDtAct,
    StopDtCon,
    TestFrAct,
    TestFrCon,
}

impl UFrameKind {
    pub fn name(&self) -> &'static str {
        match self {
            Self::StartDtAct => "STARTDT ACT",
            Self::StartDtCon => "STARTDT CON",
            Self::StopDtAct => "STOPDT ACT",
            Self::StopDtCon => "STOPDT CON",
            Self::TestFrAct => "TESTFR ACT",
            Self::TestFrCon => "TESTFR CON",
        }
    }
}

/// Parse an APCI frame from raw bytes.
///
/// IEC 104 frame format:
/// - Byte 0: Start byte (0x68)
/// - Byte 1: Length (of remaining bytes)
/// - Bytes 2-5: Control fields (determine frame type)
/// - Bytes 6+: ASDU (for I-frames only)
pub fn parse_apci(data: &[u8]) -> Result<FrameType, FrameError> {
    if data.len() < 6 {
        return Err(FrameError::TooShort);
    }

    if data[0] != 0x68 {
        return Err(FrameError::InvalidStartByte(data[0]));
    }

    let ctrl1 = data[2];
    let ctrl2 = data[3];
    let ctrl3 = data[4];
    let ctrl4 = data[5];

    // Determine frame type from control field byte 1
    if ctrl1 & 0x01 == 0 {
        // I-frame: bit 0 of ctrl1 is 0
        let send_seq = ((ctrl1 as u16) >> 1) | ((ctrl2 as u16) << 7);
        let recv_seq = ((ctrl3 as u16) >> 1) | ((ctrl4 as u16) << 7);

        // Parse ASDU if present。要求至少 12 字节(APCI 6 + type/vsq/cot/oa 4 + CA 2),
        // 截断帧不再用 min 夹取(会静默读出错误 CA)。
        let (asdu_type, cause, common_address) = if data.len() >= 12 {
            let asdu_type = data[6];
            let cause = data[8];
            let ca = u16::from_le_bytes([data[10], data[11]]);
            (asdu_type, cause, ca)
        } else {
            (0, 0, 0)
        };

        Ok(FrameType::IFrame {
            send_seq,
            recv_seq,
            asdu_type,
            cause,
            common_address,
        })
    } else if ctrl1 & 0x03 == 0x01 {
        // S-frame: bits 0-1 of ctrl1 are 01
        let recv_seq = ((ctrl3 as u16) >> 1) | ((ctrl4 as u16) << 7);
        Ok(FrameType::SFrame { recv_seq })
    } else if ctrl1 & 0x03 == 0x03 {
        // U-frame: bits 0-1 of ctrl1 are 11
        let kind = match ctrl1 {
            0x07 => UFrameKind::StartDtAct,
            0x0B => UFrameKind::StartDtCon,
            0x13 => UFrameKind::StopDtAct,
            0x23 => UFrameKind::StopDtCon,
            0x43 => UFrameKind::TestFrAct,
            0x83 => UFrameKind::TestFrCon,
            _ => return Err(FrameError::UnknownUFrame(ctrl1)),
        };
        Ok(FrameType::UFrame { kind })
    } else {
        Err(FrameError::UnknownFrameType(ctrl1))
    }
}

/// 最小合法 APDU 总长(起始字节 + 长度字节 + 4 字节控制域 = U/S 帧)。
pub const MIN_APDU_LEN: usize = 6;

/// 从 TCP 字节流重组缓冲区中提取完整 APDU 帧(0x68 起始,长度按字节 1),丢弃垃圾字节。
///
/// - 长度字段 < 4(总长 < 6)不是任何合法 APDU(U/S 帧长度字段恒为 4,I 帧更长)。
///   旧实现直接把 长度+2 当帧长,例如 68 03 XX YY 会吞掉紧随其后的合法帧的
///   起始字节 0x68,导致下一帧整帧丢失;此处只跳过这个假起始字节重新同步。
/// - 其余垃圾前缀一次性 drain(避免 O(n²) CPU DoS)。
/// - 帧长字段最大 255 → 单帧最多 257 字节,重组缓冲有界。
pub fn extract_apdu_frames(buf: &mut Vec<u8>) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    while buf.len() >= 2 {
        if buf[0] != 0x68 {
            if let Some(idx) = buf.iter().position(|b| *b == 0x68) {
                buf.drain(..idx);
                continue;
            }
            buf.clear();
            break;
        }
        let len_field = buf[1] as usize;
        if len_field < 4 {
            // 非法长度: 不能把后续字节当作本帧帧体吞掉;只跳过 0x68 重新找下一帧头。
            buf.drain(..1);
            continue;
        }
        let frame_len = len_field + 2;
        if buf.len() < frame_len {
            break;
        }
        out.push(buf.drain(..frame_len).collect());
    }
    out
}

/// Format a frame summary for display.
pub fn format_frame_summary(frame: &FrameType) -> String {
    match frame {
        FrameType::IFrame { send_seq, recv_seq, asdu_type, cause, common_address } => {
            let type_name = crate::types::AsduTypeId::from_u8(*asdu_type)
                .map(|t| t.name().to_string())
                .unwrap_or_else(|| format!("Type{}", asdu_type));
            let cause_name = crate::types::CauseOfTransmission::from_u8(*cause)
                .map(|c| c.name().to_string())
                .unwrap_or_else(|| format!("CoT{}", cause));
            format!("I [S={} R={}] {} {} CA={}", send_seq, recv_seq, type_name, cause_name, common_address)
        }
        FrameType::SFrame { recv_seq } => {
            format!("S [R={}]", recv_seq)
        }
        FrameType::UFrame { kind } => {
            format!("U {}", kind.name())
        }
    }
}

/// Format raw bytes as hex string.
pub fn format_hex(data: &[u8]) -> String {
    data.iter()
        .map(|b| format!("{:02X}", b))
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    #[error("frame too short (need at least 6 bytes)")]
    TooShort,
    #[error("invalid start byte: 0x{0:02X} (expected 0x68)")]
    InvalidStartByte(u8),
    #[error("unknown U-frame type: 0x{0:02X}")]
    UnknownUFrame(u8),
    #[error("unknown frame type: 0x{0:02X}")]
    UnknownFrameType(u8),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_u_frame_startdt_act() {
        let data = [0x68, 0x04, 0x07, 0x00, 0x00, 0x00];
        let frame = parse_apci(&data).unwrap();
        assert_eq!(frame, FrameType::UFrame { kind: UFrameKind::StartDtAct });
    }

    #[test]
    fn test_parse_u_frame_startdt_con() {
        let data = [0x68, 0x04, 0x0B, 0x00, 0x00, 0x00];
        let frame = parse_apci(&data).unwrap();
        assert_eq!(frame, FrameType::UFrame { kind: UFrameKind::StartDtCon });
    }

    #[test]
    fn test_parse_s_frame() {
        // S-frame with recv_seq=5: ctrl3=0x0A (5<<1), ctrl4=0x00
        let data = [0x68, 0x04, 0x01, 0x00, 0x0A, 0x00];
        let frame = parse_apci(&data).unwrap();
        assert_eq!(frame, FrameType::SFrame { recv_seq: 5 });
    }

    #[test]
    fn test_parse_too_short() {
        let data = [0x68, 0x04, 0x07];
        assert!(parse_apci(&data).is_err());
    }

    #[test]
    fn extract_resyncs_after_bogus_short_length_byte() {
        // 68 03 AA BB 不是合法 APDU(长度字段 < 4);紧随其后的合法 I 帧不得被吞掉。
        let valid = [0x68u8, 0x0E, 0x02, 0x00, 0x02, 0x00, 1, 1, 20, 0, 1, 0, 77, 0, 0, 1];
        let mut buf = vec![0x00, 0x68, 0x03, 0xAA, 0xBB];
        buf.extend_from_slice(&valid);
        let frames = extract_apdu_frames(&mut buf);
        assert_eq!(frames.len(), 1, "bogus short length must not swallow the next valid frame");
        assert_eq!(frames[0], valid);
        assert!(buf.is_empty());
    }

    #[test]
    fn extract_handles_split_coalesced_and_garbage() {
        let f1 = [0x68u8, 0x04, 0x0B, 0, 0, 0];
        let f2 = [0x68u8, 0x04, 0x43, 0, 0, 0];
        let mut buf = b"\xff\x00".to_vec();
        // 半帧: 不产出
        buf.extend_from_slice(&f1[..3]);
        assert!(extract_apdu_frames(&mut buf).is_empty());
        // 补齐 + 粘包第二帧
        buf.extend_from_slice(&f1[3..]);
        buf.extend_from_slice(&f2);
        let frames = extract_apdu_frames(&mut buf);
        assert_eq!(frames, vec![f1.to_vec(), f2.to_vec()]);
        assert!(buf.is_empty());
    }

    #[test]
    fn extract_keeps_incomplete_frame_buffered() {
        let mut buf = vec![0x68, 0x04, 0x0B];
        assert!(extract_apdu_frames(&mut buf).is_empty());
        assert_eq!(buf, vec![0x68, 0x04, 0x0B]);
    }

    #[test]
    fn test_format_hex() {
        assert_eq!(format_hex(&[0x68, 0x04, 0x07, 0x00]), "68 04 07 00");
    }
}

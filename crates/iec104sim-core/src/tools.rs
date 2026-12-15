/// Parse a hex string (e.g. "68 04 07 00") into bytes.
///
/// 非 ASCII 输入必须按字符拒绝: 旧实现直接 `&cleaned[i..i+2]` 做**字节切片**,
/// 遇到多字节 UTF-8(如 "中文" 6 字节)会落在非字符边界上 **panic** ——
/// 网关 `/api/tools/parse-frame` 对任意输入开放, 等于一个崩请求线程的口子。
pub fn parse_hex_string(s: &str) -> Result<Vec<u8>, ToolError> {
    let cleaned: Vec<char> = s.chars().filter(|c| !c.is_whitespace()).collect();
    if cleaned.iter().any(|c| !c.is_ascii_hexdigit()) {
        return Err(ToolError::InvalidHexChar);
    }
    #[allow(clippy::manual_is_multiple_of)]
    if cleaned.len() % 2 != 0 {
        return Err(ToolError::InvalidHexLength);
    }
    cleaned
        .chunks(2)
        .map(|pair| {
            let hi = pair[0].to_digit(16).ok_or(ToolError::InvalidHexChar)?;
            let lo = pair[1].to_digit(16).ok_or(ToolError::InvalidHexChar)?;
            Ok((hi * 16 + lo) as u8)
        })
        .collect()
}

/// Format bytes as hex string with spaces.
pub fn format_hex(data: &[u8]) -> String {
    data.iter()
        .map(|b| format!("{:02X}", b))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Format an IOA (Information Object Address) for display.
pub fn format_ioa(ioa: u32) -> String {
    format!("{}", ioa)
}

/// Format an IOA as hex.
pub fn format_ioa_hex(ioa: u32) -> String {
    format!("0x{:06X}", ioa)
}

#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    #[error("hex string has odd length")]
    InvalidHexLength,
    #[error("invalid hex character")]
    InvalidHexChar,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_hex_string() {
        let bytes = parse_hex_string("68 04 07 00").unwrap();
        assert_eq!(bytes, vec![0x68, 0x04, 0x07, 0x00]);
    }

    #[test]
    fn test_parse_hex_string_no_spaces() {
        let bytes = parse_hex_string("68040700").unwrap();
        assert_eq!(bytes, vec![0x68, 0x04, 0x07, 0x00]);
    }

    #[test]
    fn test_parse_hex_invalid() {
        assert!(parse_hex_string("6").is_err());
        assert!(parse_hex_string("GG").is_err());
    }

    /// 非 ASCII 输入不得 panic(旧实现字节切片会落在非字符边界上)。
    #[test]
    fn test_parse_hex_non_ascii_does_not_panic() {
        // (NBSP 等 Unicode 空白按空白跳过, 不算非法)
        for bad in ["中文", "68中4", "６８", "🙂", "ＡＢ"] {
            let r = parse_hex_string(bad);
            assert!(r.is_err(), "{bad:?} 应被拒绝, 实际 {r:?}");
        }
        // 全角/多字节混在合法串里同样拒绝
        assert!(parse_hex_string("68 04 中").is_err());
    }

    #[test]
    fn test_format_hex() {
        assert_eq!(format_hex(&[0x68, 0x04]), "68 04");
    }

    #[test]
    fn test_format_ioa() {
        assert_eq!(format_ioa(100), "100");
        assert_eq!(format_ioa_hex(100), "0x000064");
    }
}

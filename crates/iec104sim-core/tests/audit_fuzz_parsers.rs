//! 审计用健壮性/模糊测试：对协议解析入口喂随机、截断、变异输入，断言不 panic。
//! 不依赖外部 fuzz 工具；确定性 PRNG，可重复。2026-12-16 全盘审计新增。

use iec104sim_core::decode::{
    decode_cp24time2a, decode_cp56time2a, format_single_object_detail, parse_frame_full,
    parse_frame_full_with_layout,
};
use iec104sim_core::frame::parse_apci;
use iec104sim_core::ft12::{extract_frames_p, parse_frame_p, Ft12Params};
use iec104sim_core::iec102::{decode_iec102_asdu, decode_iec102_frame};
use iec104sim_core::iec102_std::{self, Params};
use iec104sim_core::layout::AsduLayout;
use std::panic::{catch_unwind, AssertUnwindSafe};

struct Rng(u64);
impl Rng {
    fn new(seed: u64) -> Self { Self(seed.max(1)) }
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13; x ^= x >> 7; x ^= x << 17;
        self.0 = x; x
    }
    fn byte(&mut self) -> u8 { (self.next() >> 24) as u8 }
    fn below(&mut self, n: usize) -> usize { (self.next() as usize) % n }
}

fn rand_bytes(rng: &mut Rng, max_len: usize) -> Vec<u8> {
    let len = rng.below(max_len + 1);
    (0..len).map(|_| rng.byte()).collect()
}

/// 生成"看起来像 IEC104"的帧：0x68、长度字段、控制域、随机 ASDU。
fn structured_104(rng: &mut Rng) -> Vec<u8> {
    let asdu_len = rng.below(80);
    let mut v = Vec::with_capacity(6 + asdu_len);
    v.extend_from_slice(&[0x68, (4 + asdu_len) as u8]);
    // 控制域：随机（含 I/S/U 各种形态）
    let ctrl = rng.next() as u32;
    v.extend_from_slice(&ctrl.to_le_bytes());
    for _ in 0..asdu_len { v.push(rng.byte()); }
    // 可选：让类型/VSQ 落在常见值附近
    if v.len() > 8 && rng.below(2) == 0 {
        v[6] = *[1u8, 3, 9, 11, 13, 15, 20, 30, 31, 34, 35, 36, 37, 38, 45, 46, 47, 48, 49, 50, 58, 59, 60, 61, 62, 63, 64, 70, 71, 72, 100, 250].get(rng.below(32)).unwrap();
        let vsq = (rng.byte() & 0x7F) | if rng.below(2) == 0 { 0x80 } else { 0 };
        v[7] = vsq;
        v[8] = rng.byte();
    }
    v
}

#[test]
fn fuzz_iec104_parsers_never_panic() {
    let layouts = [
        AsduLayout::default(),
        AsduLayout { ca_len: 1, cot_len: 1, ioa_len: 2, normalized_divisor: 32767 },
        AsduLayout { ca_len: 2, cot_len: 1, ioa_len: 4.min(3), normalized_divisor: 32768 },
    ];
    let mut rng = Rng::new(0x5EED_1040_2026_1216);
    for i in 0..20_000usize {
        let mut data = if i % 2 == 0 { rand_bytes(&mut rng, 300) } else { structured_104(&mut rng) };
        // 追加/截断变异
        match i % 5 {
            1 => { let cut = rng.below(data.len() + 1); data.truncate(cut); }
            2 => { data.push(rng.byte()); }
            3 => { if !data.is_empty() { let p = rng.below(data.len()); data[p] ^= 1 << (rng.below(8)); } }
            _ => {}
        }
        let d = data.clone();
        let r = catch_unwind(AssertUnwindSafe(move || {
            let _ = parse_apci(&d);
            let _ = parse_frame_full(&d);
            for l in layouts { let _ = parse_frame_full_with_layout(&d, l); }
            let _ = format_single_object_detail(&d);
            let _ = decode_cp56time2a(&d);
            let _ = decode_cp24time2a(&d);
        }));
        assert!(r.is_ok(), "IEC104 parser panicked on input (iter {i}): {:02X?}", data);
    }
}

#[test]
fn fuzz_iec102_and_ft12_parsers_never_panic() {
    let mut rng = Rng::new(0x5EED_1020_2026_1216);
    for i in 0..20_000usize {
        let mut data = rand_bytes(&mut rng, 300);
        // 让部分输入更像 FT1.2 / 102 帧
        if i % 3 == 0 && data.len() >= 4 {
            data[0] = 0x68;
            data[1] = (data.len() - 2) as u8;
        }
        if i % 7 == 0 { data.truncate(rng.below(data.len() + 1)); }
        let d = data.clone();
        let r = catch_unwind(AssertUnwindSafe(move || {
            let _ = decode_iec102_frame(&d);
            let _ = decode_iec102_asdu(&d);
            for addr_size in 0..=2u8 {
                let p = Ft12Params::new(addr_size).unwrap();
                let _ = parse_frame_p(&d, p);
                // extract_frames_p 会消费缓冲区；需独立副本
                let mut buf = d.clone();
                let _ = extract_frames_p(&mut buf, p);
            }
            for ca in 1..=2u8 {
                let _ = iec102_std::decode(&d, Params { common_addr_size: ca });
                let _ = iec102_std::decode(&d, Params { common_addr_size: ca });
            }
        }));
        assert!(r.is_ok(), "IEC102/FT1.2 parser panicked on input (iter {i}): {:02X?}", data);
    }
}

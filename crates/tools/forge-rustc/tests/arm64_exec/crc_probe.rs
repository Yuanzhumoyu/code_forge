unsafe extern "C" {
    fn crc_update(case: u32, a: u32, data: u64) -> u32;
}

// 独立 LLVM 观察者：按未反射多项式从最高位做长除法，不使用被测实现的常量或移位方向。
fn reference(a: u32, mut data: u64, bits: u32, polynomial: u32) -> u32 {
    let mut remainder = a.reverse_bits();
    for _ in 0..bits {
        let outgoing = (remainder >> 31) ^ (data as u32 & 1);
        remainder <<= 1;
        if outgoing != 0 {
            remainder ^= polynomial;
        }
        data >>= 1;
    }
    remainder.reverse_bits()
}

pub fn probe() -> u32 {
    for (family, polynomial) in [0x04c1_1db7, 0x1edc_6f41].into_iter().enumerate() {
        for (width, bits) in [8, 16, 32, 64].into_iter().enumerate() {
            let case = (family * 4 + width) as u32;
            for a in [0, u32::MAX, 0x1098_76ab] {
                for data in [
                    0,
                    u64::MAX,
                    0xcdef_1357_9b24_6801,
                    0x8000_0081_ffff_0000,
                    0x0102_0304_0000_ff00,
                ] {
                    if unsafe { crc_update(case, a, data) } != reference(a, data, bits, polynomial)
                    {
                        return case + 1;
                    }
                }
            }
        }
        // 标准检查串也独立验证初值与最终取反的责任属于调用者；X 后接 B 覆盖连续更新。
        let first = u64::from_le_bytes(*b"12345678");
        let state = unsafe { crc_update(family as u32 * 4 + 3, u32::MAX, first) };
        let last = unsafe { crc_update(family as u32 * 4, state, b'9' as u64) };
        if !last != [0xcbf4_3926, 0xe306_9283][family] {
            return 9 + family as u32;
        }
    }
    0
}

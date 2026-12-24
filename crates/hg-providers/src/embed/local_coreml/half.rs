//! The two number formats the Core ML export uses that Rust has no stable type for.

/// bfloat16 is the top half of an `f32`.
pub(super) fn f32_from_bf16(bits: u16) -> f32 {
    f32::from_bits(u32::from(bits) << 16)
}

/// Rounds to nearest, ties to even, as the reference pipeline does.
pub(super) fn f16_from_f32(value: f32) -> u16 {
    let sign = (value.to_bits() >> 16) as u16 & 0x8000;
    let magnitude = value.to_bits() & 0x7fff_ffff;
    if magnitude > 0x7f80_0000 {
        return sign | 0x7e00;
    }
    // At or above 65520 the nearest f16 is infinity.
    if magnitude >= 0x477f_f000 {
        return sign | 0x7c00;
    }
    // Below the smallest normal f16. Adding 0.5 leaves a sum whose lowest bit is worth
    // 2^-24, one f16 subnormal unit, so the addition itself does the rounding.
    if magnitude < 0x3880_0000 {
        let shifted = f32::from_bits(magnitude) + 0.5;
        return sign | (shifted.to_bits() - 0.5f32.to_bits()) as u16;
    }
    let rebased = magnitude - (112 << 23);
    let rounded = (rebased + 0xfff + ((rebased >> 13) & 1)) >> 13;
    sign | rounded as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f32_from_f16(bits: u16) -> f32 {
        let sign = u32::from(bits >> 15) << 31;
        let exponent = u32::from(bits >> 10) & 0x1f;
        let fraction = u32::from(bits) & 0x3ff;
        let magnitude = match exponent {
            // Subnormal: `fraction` counts units of 2^-24.
            0 => (fraction as f32 * 2f32.powi(-24)).to_bits(),
            0x1f => 0x7f80_0000 | (fraction << 13),
            _ => ((exponent + 112) << 23) | (fraction << 13),
        };
        f32::from_bits(sign | magnitude)
    }

    #[test]
    fn every_f16_survives_the_round_trip() {
        for bits in 0..=u16::MAX {
            let value = f32_from_f16(bits);
            if value.is_nan() {
                assert!(f32_from_f16(f16_from_f32(value)).is_nan());
            } else {
                assert_eq!(f16_from_f32(value), bits, "{bits:#06x} = {value}");
            }
        }
    }

    #[test]
    fn values_between_two_f16_round_to_nearest_then_even() {
        for bits in 0..0x7bffu16 {
            let (low, high) = (f32_from_f16(bits), f32_from_f16(bits + 1));
            // Exact in f32: neighbours differ by one f16 step.
            let middle = (low + high) / 2.0;
            assert_eq!(f16_from_f32(middle), bits + (bits & 1), "{bits:#06x}");
            assert_eq!(f16_from_f32(middle.next_down()), bits, "{bits:#06x}");
            assert_eq!(f16_from_f32(middle.next_up()), bits + 1, "{bits:#06x}");
        }
        assert_eq!(f16_from_f32(65519.0), 0x7bff);
        assert_eq!(f16_from_f32(65520.0), 0x7c00);
        assert_eq!(f16_from_f32(-1.0), 0xbc00);
    }

    #[test]
    fn bf16_is_the_top_of_an_f32() {
        assert_eq!(f32_from_bf16(0x3f80), 1.0);
        assert_eq!(f32_from_bf16(0xc000), -2.0);
    }
}

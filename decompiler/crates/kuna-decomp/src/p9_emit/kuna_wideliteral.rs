use kuna_base::types::uintb;

use super::printc::display_format;

pub(crate) fn negation_needs_long_suffix(negated: bool, magnitude: uintb, format: u32) -> bool {
    negated
        && format != display_format::FORCE_DEC
        && u32::try_from(magnitude).is_ok_and(|m| m > i32::MAX as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_negated_non_decimal_literal_of_unsigned_int_range_needs_the_suffix() {
        let hex = display_format::FORCE_HEX;
        assert!(negation_needs_long_suffix(true, 0x8000_0000, hex));
        assert!(negation_needs_long_suffix(true, 0xffff_ffff, hex));
        assert!(!negation_needs_long_suffix(true, 0x7fff_ffff, hex));
        assert!(!negation_needs_long_suffix(true, 0x1_0000_0000, hex));
        assert!(!negation_needs_long_suffix(false, 0x8c00_0000, hex));
        assert!(!negation_needs_long_suffix(
            true,
            0x8c00_0000,
            display_format::FORCE_DEC
        ));
    }
}

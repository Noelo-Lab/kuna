//! (kuna) The direct-field structure rules on a RISC-V image whose ELF header
//! states the soft-float or single-float ABI.
//!
//! The RISC-V language definitions name only the hard-float models
//! (`riscv64-fp.cspec`, `riscv32-fp.cspec`), so every RISC-V image is laid out
//! under them. Their `float-integer-struct` and `float-field-struct` rules pass
//! a structure's `double` field in a floating-point register, which a soft-float
//! convention never uses and a single-float one does not use for a `double`.
//! On such an image both rules are dropped from its models, and those structures
//! keep the integer convention the models gave them before the rules.

use crate::infra::architecture::Architecture;

const EM_RISCV: u16 = 243;
const EF_RISCV_FLOAT_ABI: u32 = 6;
const EF_RISCV_FLOAT_ABI_DOUBLE: u32 = 4;

/// The image is a little-endian RISC-V ELF whose header states a float ABI
/// narrower than double: soft-float or single-float.
pub fn narrow_float_abi(bytes: &[u8]) -> bool {
    let flags_at = match (bytes.get(..4), bytes.get(4), bytes.get(5)) {
        (Some(b"\x7fELF"), Some(1), Some(1)) => 36,
        (Some(b"\x7fELF"), Some(2), Some(1)) => 48,
        _ => return false,
    };
    let machine = bytes.get(18..20).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let flags = bytes.get(flags_at..flags_at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    machine == Some(EM_RISCV) && flags.is_some_and(|flags| flags & EF_RISCV_FLOAT_ABI < EF_RISCV_FLOAT_ABI_DOUBLE)
}

/// Drop the direct-field rules from the models of a RISC-V image whose header
/// states a float ABI narrower than double.
pub fn apply(arch: &mut Architecture, bytes: &[u8]) {
    if arch.archid.starts_with("RISCV:") && narrow_float_abi(bytes) {
        arch.kuna_replace_models(|model| model.kuna_without_rules(|rule| rule.kuna_selects_direct_fields()));
    }
}

#[cfg(test)]
mod tests {
    use super::narrow_float_abi;

    fn header(class: u8, flags: u32) -> Vec<u8> {
        let mut bytes = vec![0u8; 64];
        bytes[..4].copy_from_slice(b"\x7fELF");
        bytes[4] = class;
        bytes[5] = 1;
        bytes[18..20].copy_from_slice(&243u16.to_le_bytes());
        let at = if class == 1 { 36 } else { 48 };
        bytes[at..at + 4].copy_from_slice(&flags.to_le_bytes());
        bytes
    }

    #[test]
    fn soft_and_single_float_headers_are_narrow() {
        for class in [1, 2] {
            assert!(narrow_float_abi(&header(class, 0x1)), "soft-float, RVC");
            assert!(narrow_float_abi(&header(class, 0x3)), "single-float, RVC");
            assert!(!narrow_float_abi(&header(class, 0x5)), "double-float, RVC");
            assert!(!narrow_float_abi(&header(class, 0x7)), "quad-float, RVC");
        }
        let mut other = header(2, 0x1);
        other[18..20].copy_from_slice(&62u16.to_le_bytes());
        assert!(!narrow_float_abi(&other), "not RISC-V");
        assert!(!narrow_float_abi(&header(2, 0x1)[..40]), "a header cut short of its flags");
        assert!(!narrow_float_abi(b"\x7fELF"), "no header");
    }
}

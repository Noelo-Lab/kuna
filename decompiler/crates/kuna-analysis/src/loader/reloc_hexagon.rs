//! Hexagon ELF relocations: branches, 16-bit halves, and constants split
//! between an `immext` and the instruction it extends.
//!
//! `immext` holds the high 26 bits of a 32-bit constant. The low six are in the
//! extended instruction, at bits that depend on the instruction and not on the
//! relocation type. [`low6_mask`] gives them, as LLVM's linker does
//! (`lld/ELF/Arch/Hexagon.cpp`).

use super::{read_u32, require_aligned, require_signed, write_u32, RelocationFailure, RelocationInfo};

/// What the value is counted from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Base {
    Absolute,
    Place,
    /// The symbol's slot in the global offset table, from the table's start.
    GotSlot,
    /// The symbol itself, from the table's start.
    Got,
}

/// Which bits of the value go where.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    /// A word displacement of `bits` bits.
    Branch { mask: u32, bits: u8 },
    /// The constant of an `immext`.
    High26,
    /// The low six bits of an extended constant, at `mask` or by instruction.
    Low6(Option<u32>, Low6),
    Half { high: bool },
}

/// The operand widths whose relocation types leave the bits to the instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Low6 {
    Six,
    Eight,
    Eleven,
    Sixteen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::loader) struct HexagonRelocation {
    field: Field,
    base: Base,
    code: bool,
}

const B7: u32 = 0x0000_1f18;
const B9: u32 = 0x0030_00fe;
const B13: u32 = 0x0020_2ffe;
const B15: u32 = 0x00df_20fe;
const B22: u32 = 0x01ff_3ffe;

impl HexagonRelocation {
    /// The relocation of an instruction word, or `None` for a type that is not one
    /// or is not supported.
    pub(in crate::loader) fn from_type(r_type: u32) -> Option<Self> {
        let branch = |mask, bits| (Field::Branch { mask, bits }, Base::Place, true);
        let near = |mask| (Field::Low6(Some(mask), Low6::Six), Base::Place, true);
        let low = |kind| Field::Low6(None, kind);
        let (field, base, code) = match r_type {
            1 | 36 => branch(B22, 22),
            2 => branch(B15, 15),
            3 => branch(B7, 7),
            14 => branch(B13, 13),
            15 => branch(B9, 9),
            // The high part also belongs to `add(pc,##s)`, so it claims no code.
            16 => (Field::High26, Base::Place, false),
            18 => near(B22),
            19 => near(B15),
            20 => near(B13),
            21 => near(B9),
            22 => near(B7),
            65 => (low(Low6::Six), Base::Place, false),
            4 => (Field::Half { high: false }, Base::Absolute, false),
            5 => (Field::Half { high: true }, Base::Absolute, false),
            17 => (Field::High26, Base::Absolute, false),
            23 => (low(Low6::Sixteen), Base::Absolute, false),
            24 => (Field::Low6(Some(0x0000_07e0), Low6::Six), Base::Absolute, false),
            25 => (low(Low6::Eleven), Base::Absolute, false),
            26 => (Field::Low6(Some(0x0020_3fe0), Low6::Six), Base::Absolute, false),
            27 => (Field::Low6(Some(0x0000_3fe0), Low6::Six), Base::Absolute, false),
            28 => (low(Low6::Eight), Base::Absolute, false),
            30 => (low(Low6::Six), Base::Absolute, false),
            66 => (Field::High26, Base::Got, false),
            67 => (low(Low6::Sixteen), Base::Got, false),
            68 => (low(Low6::Eleven), Base::Got, false),
            69 => (Field::High26, Base::GotSlot, false),
            70 => (low(Low6::Sixteen), Base::GotSlot, false),
            71 => (low(Low6::Eleven), Base::GotSlot, false),
            _ => return None,
        };
        Some(Self { field, base, code })
    }

    /// The bytes of a data word and whether it is relative to its own address.
    pub(super) fn data_word(r_type: u32) -> Option<(u8, bool)> {
        match r_type {
            6 => Some((4, false)),
            7 => Some((2, false)),
            8 => Some((1, false)),
            31 => Some((4, true)),
            _ => None,
        }
    }

    pub(super) fn targets_code(self) -> bool {
        self.code
    }

    /// Does the instruction hold the low part of a constant, so that an `immext`
    /// has to be in front of it?
    pub(in crate::loader) fn follows_immext(self) -> bool {
        matches!(self.field, Field::Low6(..))
    }

    /// Does the value count from the global offset table?
    pub(in crate::loader) fn uses_got(self) -> bool {
        matches!(self.base, Base::Got | Base::GotSlot)
    }

    /// Does the symbol need a slot in the global offset table, whose address then
    /// stands for the symbol?
    pub(in crate::loader) fn needs_slot(self) -> bool {
        self.base == Base::GotSlot
    }

    pub(super) fn apply(
        self,
        field: &mut [u8],
        le: bool,
        reloc: RelocationInfo,
        symbol: u64,
        place: u64,
        got: Option<u64>,
    ) -> Result<(), RelocationFailure> {
        let from = match self.base {
            Base::Absolute => 0,
            Base::Place => place,
            Base::Got | Base::GotSlot => got.ok_or(RelocationFailure::UnresolvedTarget)?,
        };
        let value = i128::from(symbol) + i128::from(reloc.addend) - i128::from(from);
        let insn = read_u32(field, le);
        let (mask, bits) = match self.field {
            Field::Branch { mask, bits } => {
                require_aligned(value, 4)?;
                require_signed(value, bits + 2)?;
                (mask, value >> 2)
            }
            Field::High26 if is_immext(insn) => (0x0fff_3fff, value >> 6),
            Field::High26 => return Err(RelocationFailure::InvalidEncoding),
            Field::Low6(mask, kind) => {
                let mask = mask.or_else(|| low6_mask(insn, kind)).ok_or(RelocationFailure::InvalidEncoding)?;
                // A linker fills an eight-bit field whole. The top two bits repeat the `immext`.
                (mask, if kind == Low6::Eight { value } else { value & 0x3f })
            }
            Field::Half { high } => (0x00c0_3fff, if high { value >> 16 } else { value }),
        };
        write_u32(field, le, (insn & !mask) | deposit(bits as u32, mask));
        Ok(())
    }
}

/// The packet bits of an instruction word; a pair of 13-bit subinstructions has none.
const PARSE: u32 = 0x0000_c000;

/// Is `insn` an `immext`? Its top four bits are zero.
pub(in crate::loader) fn is_immext(insn: u32) -> bool {
    insn >> 28 == 0 && insn & PARSE != 0
}

/// Spread the low bits of `value` over the set bits of `mask`.
fn deposit(value: u32, mask: u32) -> u32 {
    let (mut out, mut left, mut rest) = (0, mask, value);
    while left != 0 {
        let bit = left & left.wrapping_neg();
        if rest & 1 != 0 {
            out |= bit;
        }
        rest >>= 1;
        left ^= bit;
    }
    out
}

/// The bits of `insn` that hold the low six of its extended constant. Where the
/// field is wider, the bits above the six are clear.
fn low6_mask(insn: u32, kind: Low6) -> Option<u32> {
    let class = insn >> 24;
    Some(match kind {
        Low6::Eight => match class {
            0xde => 0x00e0_20e8,
            0x3c => 0x0000_207f,
            _ => 0x0000_1fe0,
        },
        Low6::Eleven if class == 0xa1 => 0x0600_20ff,
        Low6::Eleven => 0x0600_3fe0,
        _ if insn & PARSE == 0 => 0x03f0_0000,
        Low6::Sixteen if matches!(class, 0x48 | 0x49 | 0x74 | 0x78) || class >> 4 == 0xb && class < 0xb8 => match class {
            0x48 => 0x061f_20ff,
            0x49 => 0x061f_3fe0,
            0x74 => 0x0000_1fe0,
            0x78 => 0x00df_3fe0,
            _ => 0x0fe0_3fe0,
        },
        _ => match class {
            0x38 | 0x39 => 0x0000_201f,
            0x3e | 0x3f | 0x6a => 0x0000_1f80,
            0x40 | 0x42 | 0x44 | 0x46 => 0x0000_20f8,
            0x41 | 0x43 | 0x45 | 0x47 => 0x0000_07e0,
            0x7c => 0x001f_2000,
            0x9a..=0x9d => 0x0000_0f60,
            0x9f => 0x001f_0100,
            0xab | 0xad => 0x0000_003f,
            0xaf => 0x0003_0078,
            0xd7 | 0xd8 | 0xdb | 0xdf => 0x0060_20e0,
            _ => return None,
        },
    })
}

#[cfg(test)]
mod tests {
    use object::{RelocationEncoding, RelocationKind};

    use super::*;

    fn reloc(r_type: u32) -> RelocationInfo {
        RelocationInfo {
            kind: RelocationKind::Unknown,
            encoding: RelocationEncoding::Unknown,
            size: 0,
            addend: 0,
            implicit_addend: false,
            r_type: Some(r_type),
        }
    }

    fn applied(r_type: u32, insn: u32, symbol: u64, place: u64, got: Option<u64>) -> Result<u32, RelocationFailure> {
        let mut field = insn.to_le_bytes();
        let kind = HexagonRelocation::from_type(r_type).expect("a supported type");
        kind.apply(&mut field, true, reloc(r_type), symbol, place, got)?;
        Ok(u32::from_le_bytes(field))
    }

    /// `(type, word before, word after, S + A - P)`, as clang 23.1.7 and `ld.lld` make them.
    const LINKED: &[(u32, u32, u32, u32)] = &[
        (17, 0x00004000, 0x01235159, 0x1234567d), // r0 = ##s
        (23, 0x7800c000, 0x7800c7a0, 0x1234567d), // r0 = ##s
        (23, 0xb002c001, 0xb002c7a1, 0x1234567d), // r1 = add(r2,##s)
        (16, 0x00004000, 0x00004029, 0x00000a7c), // r1 = add(pc,##t@PCREL)
        (65, 0x6a49c001, 0x6a49de01, 0x00000a7c), // r1 = add(pc,##t@PCREL)
        (23, 0x4980c001, 0x4980c7a1, 0x1234567d), // r1 = memw(##s)
        (23, 0x4880c300, 0x4880c33d, 0x1234567d), // memw(##s) = r3
        (25, 0x9182c001, 0x9182c7a1, 0x1234567d), // r1 = memw(r2+##s)
        (25, 0xa182c300, 0xa182c33d, 0x1234567d), // memw(r2+##s) = r3
        (30, 0x9d82f001, 0x9d82ff21, 0x1234567d), // r1 = memw(r2<<#2+##s)
        (30, 0x9b82d001, 0x9b82df21, 0x1234567d), // r1 = memw(r2=##s)
        (30, 0xab82c380, 0xab82c3bd, 0x1234567d), // memw(r2=##s) = r3
        (30, 0xad82c3c0, 0xad82c3fd, 0x1234567d), // memw(r2<<#1+##s) = r3
        (30, 0x7c80c020, 0x7c9ee020, 0x1234567d), // r1:0 = combine(#1,##s)
        (28, 0x7c00e000, 0x7c00efa0, 0x1234567d), // r1:0 = combine(##s,#1)
        (28, 0x7303e000, 0x7303efa0, 0x1234567d), // r1:0 = combine(r3,##s)
        (28, 0x7a00e001, 0x7a00efa1, 0x1234567d), // r1 = mux(p0,##s,#1)
        (26, 0x7501c000, 0x7501c7a0, 0x1234567d), // p0 = cmp.eq(r1,##s)
        (27, 0x7581c000, 0x7581c7a0, 0x1234567d), // p0 = cmp.gtu(r1,##s)
        (26, 0x7602c001, 0x7602c7a1, 0x1234567d), // r1 = and(r2,##s)
        (24, 0x7e00c001, 0x7e00c7a1, 0x1234567d), // if (p0) r1 = ##s
        (28, 0x7482c001, 0x7482cfa1, 0x1234567d), // if (!p0) r1 = add(r2,##s)
        (30, 0x9f80e081, 0x9f9ee181, 0x1234567d), // if (p0) r1 = memw(##s)
        (30, 0xaf80c384, 0xaf83c3ec, 0x1234567d), // if (!p0) memw(##s) = r3
        (30, 0x4182c001, 0x4182c7a1, 0x1234567d), // if (p0) r1 = memw(r2+##s)
        (30, 0x4082c300, 0x4082e3e8, 0x1234567d), // if (p0) memw(r2+##s) = r3
        (30, 0x38c2c080, 0x38c2e09d, 0x1234567d), // if (!p0) memw(r2+#4) = ##s
        (28, 0x3c42c080, 0x3c42c0fd, 0x1234567d), // memw(r2+#4) = ##s
        (30, 0xd702c301, 0xd762e3a1, 0x1234567d), // r1 = add(##s,mpyi(r2,r3))
        (30, 0xd802c105, 0xd862e1a5, 0x1234567d), // r1 = add(##s,mpyi(r2,#5))
        (30, 0xdb02c103, 0xdb62e1a3, 0x1234567d), // r1 = add(r2,add(r3,##s))
        (28, 0xe002c001, 0xe002cfa1, 0x1234567d), // r1 = +mpyi(r2,##s)
        (28, 0xe102c001, 0xe102cfa1, 0x1234567d), // r1 += mpyi(r2,##s)
        (28, 0xe202c001, 0xe202cfa1, 0x1234567d), // r1 += add(r2,##s)
        (28, 0xde01c300, 0xde61e3c8, 0x1234567d), // r1 = and(##s,asl(r1,#3))
        (26, 0xda02c001, 0xda02c7a1, 0x1234567d), // r1 |= and(r2,##s)
        (28, 0xdd41c000, 0xdd41cfa0, 0x1234567d), // p0 = cmpb.gtu(r1,##s)
        (1, 0x5a00c000, 0x5a00c53e, 0x00000a7c), // call T
        (1, 0x5800c000, 0x5800c53e, 0x00000a7c), // jump T
        (19, 0x5c00c000, 0x5c00c078, 0x00000a7c), // if (p0) jump:nt T
        (19, 0x5d00c000, 0x5d00c078, 0x00000a7c), // if (p0) call T
        (14, 0x6101c000, 0x6101c53e, 0x00000a7c), // if (r1!=#0) jump:nt T
        (21, 0x1401c200, 0x1401c278, 0x00000a7c), // p0 = cmp.eq(r1,r2); if (p0.new) jump:nt T
        (18, 0x5800c000, 0x5800c078, 0x00000a7c), // jump ##t
        (18, 0x5a00c000, 0x5a00c078, 0x00000a7c), // call ##t
        (5, 0x7221c000, 0x7221d234, 0x12345678), // r1.h = #HI(S)
        (4, 0x7121c000, 0x7161d678, 0x12345678), // r1.l = #LO(S)
    ];

    #[test]
    fn each_instruction_form_matches_the_linker() {
        for &(r_type, before, after, value) in LINKED {
            // A displacement may be negative: count from the middle of the address space.
            let (symbol, place) = match HexagonRelocation::from_type(r_type).unwrap().base {
                Base::Place => (0x1_0000_0000u64.wrapping_add_signed(i64::from(value as i32)), 0x1_0000_0000),
                _ => (u64::from(value), 0),
            };
            assert_eq!(applied(r_type, before, symbol, place, None), Ok(after), "type {r_type}, {before:#010x}");
        }
    }

    #[test]
    fn a_word_that_does_not_fit_the_type_is_left_alone() {
        // `r1 = r2` extends no constant, and an `immext` holds only the high part.
        assert_eq!(applied(30, 0x7062_c001, 0x1234, 0, None), Err(RelocationFailure::InvalidEncoding));
        assert_eq!(applied(17, 0x7062_c001, 0x1234, 0, None), Err(RelocationFailure::InvalidEncoding));
        let call = 0x5a00_c000;
        assert_eq!(applied(1, call, 0x1002, 0x1000, None), Err(RelocationFailure::Misaligned));
        assert_eq!(applied(1, call, 0x1000 + (1 << 23), 0x1000, None), Err(RelocationFailure::OutOfRange));
        assert_eq!(applied(69, 0x0000_4000, 0x1000, 0, None), Err(RelocationFailure::UnresolvedTarget));
    }

    #[test]
    fn a_got_relocation_counts_from_the_table() {
        assert_eq!(applied(69, 0x0000_4000, 0x2044, 0, Some(0x2000)), applied(17, 0x0000_4000, 0x44, 0, None));
        assert_eq!(applied(71, 0x9181_c001, 0x2044, 0, Some(0x2000)), applied(25, 0x9181_c001, 0x44, 0, None));
        // As in `ld.lld`, an addend moves the slot's address and not the symbol's.
        let mut field = 0x9181_c001u32.to_le_bytes();
        let moved = RelocationInfo { addend: 8, ..reloc(71) };
        HexagonRelocation::from_type(71).unwrap().apply(&mut field, true, moved, 0x2044, 0, Some(0x2000)).unwrap();
        assert_eq!(Ok(u32::from_le_bytes(field)), applied(25, 0x9181_c001, 0x4c, 0, None));
    }
}

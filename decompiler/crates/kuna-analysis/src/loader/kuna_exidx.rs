//! Shared ELF32 ARM exception-index encoding. Selection and coverage policy
//! belong to the consumer, especially for malformed or duplicate rows.

/// The signed 31-bit displacement is relative to the address of its own word.
/// Both the linker and unwinder perform the addition in the 32-bit address space.
pub fn prel31(word: u32, at: u64) -> u64 {
    let offset = i64::from(((word << 1) as i32) >> 1);
    at.wrapping_add(offset as u64) & 0xffff_ffff
}

/// Read one index entry, retaining the target's Thumb tag if present.
pub fn entry(pair: &[u8], at: u64, little: bool) -> Option<(u64, u32)> {
    let read = if little {
        u32::from_le_bytes
    } else {
        u32::from_be_bytes
    };
    let start = read(pair.get(..4)?.try_into().ok()?);
    let descriptor = read(pair.get(4..)?.try_into().ok()?);
    (start >> 31 == 0).then(|| (prel31(start, at), descriptor))
}

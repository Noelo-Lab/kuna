//! (kuna) The device memory of an ARM Cortex-M core, volatile.
//!
//! The ARMv6-M/ARMv7-M/ARMv8-M architecture fixes the default memory map: the
//! Peripheral region (0x40000000-0x5FFFFFFF), the External device region
//! (0xA0000000-0xDFFFFFFF) and the System region (0xE0000000-0xFFFFFFFF: the
//! private peripheral bus with SysTick, the NVIC, the SCB and the debug blocks,
//! then vendor system space) hold Device or Strongly-ordered memory. Every access
//! there reaches a register whose value the hardware changes and whose reads and
//! writes have effects. Read as ordinary memory, a poll of a ready flag after the
//! store that started the operation folds to the stored value (`while (true) {}`
//! where the flag test was), and the first of two writes to one register is
//! dropped as dead. [`paint_volatile`] marks the three regions volatile on a
//! Cortex-M firmware image.

use std::rc::Rc;

use kuna_base::address::Range;
use kuna_base::space::AddrSpace;
use kuna_decomp::architecture::Architecture;
use kuna_decomp::varnode::varnode_flags;

/// The `[first, last]` ranges of the Peripheral, External device and System regions.
pub const DEVICE: [(u64, u64); 3] =
    [(0x4000_0000, 0x5fff_ffff), (0xa000_0000, 0xdfff_ffff), (0xe000_0000, 0xffff_ffff)];

/// Whether `bytes` is an ARM Cortex-M firmware image: an ELF whose hardware
/// vector table discovery confirms (the `cortexmvectors` signature).
pub fn is_cortexm_firmware(bytes: &[u8]) -> bool {
    object::File::parse(bytes).is_ok_and(|file| crate::analyzers::entry::cortexm_firmware(&file))
}

/// Mark each [`DEVICE`] range no `mapped` `(vma, size, flags)` range overlaps
/// volatile in `space`; a region the image loads bytes into stays memory.
/// Painted before any symbol is mapped, so the symbols over it take the property.
pub fn paint_volatile(arch: &mut Architecture, space: &Rc<AddrSpace>, mapped: &[(u64, u64, u32)]) {
    for &(first, last) in &DEVICE {
        let overlaps = mapped
            .iter()
            .any(|&(vma, size, _)| vma <= last && first < vma.saturating_add(size));
        if overlaps || last > space.get_highest() {
            continue;
        }
        let range = Range::new(Rc::clone(space), first, last);
        let last_open = range.get_last_addr_open(arch.manage());
        arch.symboltab.set_property_range(varnode_flags::volatil, &range.get_first_addr(), &last_open);
    }
}

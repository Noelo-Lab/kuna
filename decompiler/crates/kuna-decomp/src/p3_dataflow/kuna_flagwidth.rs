//! (kuna `flagwidth`) A register flag the program tests at the register's full
//! width keeps that width.
//!
//! `RuleSubvarCompZero` rebuilds a value whose only possibly-set bit is tested
//! against zero as that one bit, and the web of a flag (`int first = 1; ...
//! if (first) ...; first = 0;`) joined by MULTIEQUALs becomes a one-byte
//! `bool` declared in whatever storage the rebuilt bit landed in (`zf`, a
//! temporary). Where the instruction set can test the low byte of the register
//! (x86's `test %al,%al`, which is what a compiler emits for a `_Bool`), a test
//! of the whole 32-bit register is the program's evidence that the flag is an
//! `int`; such a flow is declined when it would rebuild a register web, and
//! the flag keeps its register and width. A register with no byte of its own
//! (every ARM and AArch64 register, x86-32's `esi`) carries no such evidence
//! and keeps upstream's flow.

use kuna_base::space::spacetype;
use kuna_num::opcodes::OpCode;

use crate::context::VarnodeId;
use crate::funcdata::Funcdata;

/// Is `vn` the operand of a full-width flag test: a value of at least four
/// bytes?
pub fn tested_at_full_width(data: &Funcdata, vn: VarnodeId) -> bool {
    data.get_arch().flag_width
        && data.vbank().get(vn).is_some_and(|v| v.get_size() >= 4 && !v.is_constant())
}

/// Does `vn` live in a register whose low byte the instruction set names as a
/// register of its own?
fn byte_addressable_register(data: &Funcdata, vn: VarnodeId) -> bool {
    let Some(v) = data.vbank().get(vn) else { return false };
    let addr = v.get_addr();
    let Some(space) = addr.get_space() else { return false };
    if space.get_type() != spacetype::IPTR_PROCESSOR {
        return false;
    }
    let low = if space.is_big_endian() { addr.get_offset() + v.get_size() as u64 - 1 } else { addr.get_offset() };
    data.get_arch()
        .manage()
        .register_lookup()
        .is_some_and(|lookup| !lookup.get_exact_register_name(space, low, 1).is_empty())
}

/// Does a flow over `traced` rebuild a variable web of a whole register: a
/// MULTIEQUAL output of at least four bytes in a byte-addressable register?
pub fn joins_register_web(data: &Funcdata, traced: impl Iterator<Item = VarnodeId>) -> bool {
    traced.into_iter().any(|vn| {
        let Some(v) = data.vbank().get(vn) else { return false };
        v.get_size() >= 4
            && byte_addressable_register(data, vn)
            && v.get_def().and_then(|d| data.obank().get(d)).is_some_and(|op| op.code() == OpCode::CPUI_MULTIEQUAL)
    })
}

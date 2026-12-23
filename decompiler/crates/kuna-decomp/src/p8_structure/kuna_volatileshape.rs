//! (kuna `volatileshape`) Volatile accesses are loads and stores to the shaping
//! passes.
//!
//! Heritage rewrites every access to a volatile range as a `CALLOTHER` of the
//! `read_volatile` / `write_volatile` built-ins, so passes that classify a
//! block's ops by opcode see a call where the source wrote a read or an
//! assignment of a global.  The P8 cost and shape models (tail form, return
//! shapes, guard folding, condition statements, tail duplication) read
//! [`shape_code`] instead of the opcode: a volatile read is a `LOAD`, a volatile
//! write a `STORE`.  Only which printed form a pass picks changes; every access
//! still runs once, in binary order, on the path it ran on (a pass that moves,
//! drops or merges ops keeps testing the opcode itself, and a `STORE` is never
//! duplicated, moved or merged by the passes that read this).

use kuna_num::opcodes::OpCode;

use crate::context::{BlockId, OpId};
use crate::funcdata::Funcdata;
use crate::op::PcodeOp;
use crate::userop::{BUILTIN_VOLATILE_READ, BUILTIN_VOLATILE_WRITE};

/// The volatile built-in `op` calls, when `volatileshape` is on.
fn builtin(fd: &Funcdata, op: &PcodeOp) -> Option<u32> {
    if op.code() != OpCode::CPUI_CALLOTHER || !fd.get_arch().volatile_shape {
        return None;
    }
    let id = fd.vbank().get(op.get_in(0)?)?;
    if !id.is_constant() {
        return None;
    }
    let id = id.get_offset();
    [BUILTIN_VOLATILE_READ, BUILTIN_VOLATILE_WRITE].into_iter().find(|&b| u64::from(b) == id)
}

/// The opcode a cost or shape model reads for `op`: `LOAD` for a volatile read,
/// `STORE` for a volatile write, otherwise the op's own.
pub(crate) fn shape_code(fd: &Funcdata, op: &PcodeOp) -> OpCode {
    match builtin(fd, op) {
        Some(BUILTIN_VOLATILE_READ) => OpCode::CPUI_LOAD,
        Some(_) => OpCode::CPUI_STORE,
        None => op.code(),
    }
}

/// `op` is a volatile read or write the shaping passes read as a memory access.
pub(crate) fn is_access(fd: &Funcdata, op: &PcodeOp) -> bool {
    builtin(fd, op).is_some()
}

/// `op` is a volatile write the shaping passes read as a store.
pub(crate) fn is_write(fd: &Funcdata, op: &PcodeOp) -> bool {
    builtin(fd, op) == Some(BUILTIN_VOLATILE_WRITE)
}

/// `PcodeOp::is_call` for the shaping passes: a volatile access is no call.
pub(crate) fn is_call(fd: &Funcdata, op: &PcodeOp) -> bool {
    op.is_call() && !is_access(fd, op)
}

/// The op at `o` writes volatile memory.
pub(crate) fn writes(fd: &Funcdata, o: OpId) -> bool {
    fd.obank().get(o).is_some_and(|op| is_write(fd, op))
}

/// Some block of `blocks` writes volatile memory.
pub(crate) fn any_write(fd: &Funcdata, blocks: &[BlockId]) -> bool {
    blocks.iter().any(|&b| fd.bb_ops(b).iter().any(|&o| writes(fd, o)))
}

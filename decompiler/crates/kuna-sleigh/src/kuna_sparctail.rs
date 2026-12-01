//! Remove the impossible continuation of a SPARC call whose slot sets `didrestore`.

use kuna_base::space::spacetype;
use kuna_num::{opcodes::OpCode::*, pcoderaw::VarnodeData};

use super::PcodeCacher;
use crate::sleighbase::SleighBase;

fn constant(vn: &VarnodeData, value: u64) -> bool {
    vn.offset == value && vn.space.as_ref().is_some_and(|s| s.get_type() == spacetype::IPTR_CONSTANT)
}

pub(super) fn finish(cache: &mut PcodeCacher, spec: &SleighBase) {
    let [prefix @ .., call, test, resume, ret] = cache.issued.as_slice() else { return };
    if (call.opc, test.opc, resume.opc, ret.opc) != (CPUI_CALL, CPUI_INT_EQUAL, CPUI_CBRANCH, CPUI_RETURN) {
        return;
    }
    let (Some(in_test), Some(out_test), Some(in_resume)) = (test.invar, test.outvar, resume.invar) else { return };
    let pool = &cache.pool;
    let Ok(marker) = spec.get_register(b"didrestore") else { return };
    if pool[in_test] != marker || !constant(&pool[in_test + 1], 0) || pool[in_resume + 1] != pool[out_test] {
        return;
    }
    let Some((at, set)) = prefix.iter().enumerate().rfind(|(_, op)| op.outvar.is_some_and(|out| pool[out] == marker)) else { return };
    if set.opc != CPUI_COPY || !set.invar.is_some_and(|input| constant(&pool[input], 1)) {
        return;
    }
    // Every route to the call must execute the assignment. Never move a label target.
    let call_index = prefix.len();
    if cache.label_refs.iter().any(|r| {
        let target = cache.labels.get(pool[r.dataptr].offset as usize).copied().unwrap_or(u64::MAX);
        target > call_index as u64 || r.calling_index < at && target > at as u64
    }) {
        return;
    }
    let last = cache.issued.len() - 1;
    cache.issued.swap(call_index + 1, last);
    cache.issued.truncate(call_index + 2);
}

//! Identify the Go scheduler entry whose caller can resume.
//!
//! `runtime.mcall` saves its caller's return address and switches stacks, and the
//! scheduler resumes there later. So its body has no return of its own on any
//! processor, and the caller goes on all the same.

use crate::listing::Listing;
use crate::pass::AnalysisCtx;

use super::{exec_end, recover_go_table};

pub(crate) fn resuming_entry(ctx: &AnalysisCtx<'_>, listing: &Listing) -> Option<u64> {
    if !ctx.arch.source_lang_detected.is_go() {
        return None;
    }
    mcall_entry(ctx.file, listing.exec_ranges())
}

/// Where the function table of `file` puts `runtime.mcall`: `None` unless one row has
/// the name, no other has its address, and one of the `code` ranges holds it.
pub(super) fn mcall_entry(file: &object::File<'_>, code: &[(u64, u64)]) -> Option<u64> {
    let (functions, _) = recover_go_table(file);
    let mut entries = functions.iter().filter(|function| function.name == "runtime.mcall");
    let entry = entries.next()?.addr;
    if entries.next().is_some()
        || functions
            .iter()
            .filter(|function| function.addr == entry)
            .count()
            != 1
    {
        return None;
    }
    exec_end(code, entry)?;
    Some(entry)
}

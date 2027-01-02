//! (kuna `calleereginputs`) The `registers decide N` console command: the
//! step of a `kuna decompile` text run that decides which registers the
//! function just printed, and the functions it calls, take as arguments.
//!
//! The decision itself reads the image's call sites and belongs to the driver
//! that hosts this console (`kuna-cli`, `custom_reg_callers`), which hands it in
//! through [`set_decider`]. The script prints the function first and asks
//! after; the command ends the script where the printed text stands, and
//! returns where the function has to be decompiled and printed again under what
//! was decided. Without a host it ends the script.

use std::sync::OnceLock;

use crate::engine::{ConsoleProgram, FunctionEntry};
use crate::ifacedecomp::{IfaceDecompData, DECOMPILE_MODULE};
use crate::interface::{CommandStream, IfaceCommandAction, IfaceResult, IfaceStatus};

/// Decide for the function the last drive printed, or that it could not finish
/// (`false`), with this many more drives to come (at least one); answers
/// whether it has to be driven again.
pub type Decider = fn(&mut ConsoleProgram, &FunctionEntry, bool, usize) -> bool;

static DECIDER: OnceLock<Decider> = OnceLock::new();

/// Install the host's decision. The first one stays.
pub fn set_decider(decider: Decider) {
    let _ = DECIDER.set(decider);
}

/// `registers decide N` (see the module).
pub struct IfcRegistersDecide;

impl IfaceCommandAction for IfcRegistersDecide {
    fn execute(&self, status: &mut IfaceStatus, s: &mut CommandStream) -> IfaceResult<()> {
        let left = s.read_token().parse::<usize>().unwrap_or(1).max(1);
        let again = status
            .get_data_mut(DECOMPILE_MODULE)
            .and_then(|d| d.as_any_mut().downcast_mut::<IfaceDecompData>())
            .and_then(|dcp| {
                let decider = DECIDER.get()?;
                let (fd, prog) = (dcp.fd.as_ref()?, dcp.conf.as_mut()?);
                let addr = fd.get_address().clone();
                kuna_decomp::kuna_calleereginputs::resolve_auto(prog.arch_mut());
                if !kuna_decomp::kuna_calleereginputs::custom_applies(prog.arch()) {
                    return None;
                }
                let entry = prog.function_entries_canonical().into_iter().find(|e| e.addr == addr)?;
                let finished = dcp.drive_finished;
                if finished {
                    kuna_decomp::kuna_calleereginputs::record(prog.arch_mut(), &addr, fd);
                }
                Some(decider(prog, &entry, finished, left))
            });
        status.done |= again != Some(true);
        Ok(())
    }

    fn module(&self) -> String {
        DECOMPILE_MODULE.to_string()
    }
}

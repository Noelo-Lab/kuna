//! (kuna) The edits of a function's locals between two console `decompile`s, and how one that
//! the second does not show is undone.
//!
//! `rename`, `retype`, `isolate` and `force constant` change the decompiled function in place,
//! and the next `decompile` carries them over. Whether the output then declares the local as
//! asked is only known after that, when the function they changed is gone. [`EditLog`] keeps what
//! the decompile would have carried over without them, so [`settle`] can decompile again from
//! there with the other edits alone: a refused edit leaves the C as it is without it.

use std::collections::BTreeSet;
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::types::{int4, uint4};
use kuna_decomp::architecture::ArchWarning;
use kuna_decomp::database::{DynamicSymbolSpec, SymbolId};
use kuna_decomp::dtype::Datatype;
use kuna_decomp::fspec::ParameterPieces;
use kuna_decomp::kuna_dynamichashmax::MAX_DUPLICATES;
use kuna_decomp::kuna_framelayout::Layout;
use kuna_decomp::kuna_stablenames::PriorNames;

use crate::ifacedecomp::{DecompileOnce, IfaceDecompData};
use crate::interface::{CommandStream, IfaceCommandAction, IfaceResult, IfaceStatus};

/// What a `decompile` carries over from the function it replaces.
#[derive(Clone)]
pub struct LocalState {
    /// The storage of each mapped symbol.
    pub mapped_before: Vec<(Address, int4)>,
    pub mapped_symbols: Vec<(String, Rc<Datatype>, Address, uint4)>,
    pub usepoint_symbols: Vec<(String, Rc<Datatype>, Address, uint4, Address, bool)>,
    pub dynamic_symbols: Vec<DynamicSymbolSpec>,
    pub object_assertions: Vec<kuna_decomp::kuna_stackobjectasserts::ObjectAssertion>,
    pub mapped_params: Vec<(int4, String, ParameterPieces)>,
    pub prior_names: PriorNames,
    /// The function's entry in `local_edit_names`.
    edit_names: Option<PriorNames>,
    /// The function's comments, its warnings among them.
    comments: Vec<ArchWarning>,
}

/// One edit of a local.
#[derive(Clone)]
pub enum LocalEdit {
    Rename { old: String, new: String },
    Retype { name: String, text: String, new: String, ct: Rc<Datatype> },
    Isolate { name: String },
    Format { addr: Address, format: String, value: Option<u64> },
}

impl LocalEdit {
    /// The console line that states it.
    pub fn line(&self) -> String {
        match self {
            LocalEdit::Rename { old, new } => format!("rename {old} {new}"),
            LocalEdit::Retype { name, text, .. } => format!("retype {name} {}", text.trim()),
            LocalEdit::Isolate { name } => format!("isolate {name}"),
            LocalEdit::Format { addr, format, value } => {
                crate::kuna_constformat::console_line(addr.get_offset(), format, *value)
            }
        }
    }
}

/// The edits since the last `decompile`.
pub struct EditLog {
    before: LocalState,
    /// The frame before them.
    layout: Layout,
    /// Each edit that parsed, and why it could not be applied, if so.
    edits: Vec<(LocalEdit, Result<(), String>)>,
    /// The sequence number of the last edit command.
    last: u64,
    /// Only edits ran since the first one, so `before` and `edits` say all that changed.
    whole: bool,
}

impl EditLog {
    /// Does the log say all that changed up to the command `seq`?
    pub fn reaches(&self, seq: u64) -> bool {
        self.whole && self.last.wrapping_add(1) == seq
    }
}

impl IfaceDecompData {
    /// What a `decompile` of the current function carries over, which an undone edit replaces.
    pub(crate) fn take_local_state(&mut self) -> Option<LocalState> {
        let Some(state) = self.rebuild_from.take() else { return self.local_state() };
        let fd = self.fd.as_ref()?;
        let (name, entry) = (fd.get_name().to_string(), fd.get_address().clone());
        if state.mapped_params.is_empty() {
            self.pending_param_maps.remove(&name);
        }
        if let Some(prog) = self.conf.as_mut() {
            prog.arch_mut().commentdb.replace_comments_of(&entry, state.comments.clone());
        }
        match state.edit_names.clone() {
            Some(names) => self.local_edit_names.insert(entry, names),
            None => self.local_edit_names.remove(&entry),
        };
        Some(state)
    }

    fn local_state(&self) -> Option<LocalState> {
        let fd = self.fd.as_ref()?;
        let params = self.pending_param_maps.get(fd.get_name()).cloned().unwrap_or_default();
        Some(LocalState {
            mapped_before: fd.mapped_symbol_specs().into_iter().map(|(_, ty, addr, _)| (addr, ty.get_size())).collect(),
            mapped_symbols: crate::assertions::carried_symbols(fd),
            usepoint_symbols: crate::assertions::carried_usepoint_symbols(fd),
            dynamic_symbols: crate::assertions::carried_dynamic_symbols(fd),
            object_assertions: kuna_decomp::kuna_stackobjectasserts::specs(fd).to_vec(),
            mapped_params: crate::kuna_paramasserts::carried(fd, &params),
            prior_names: self.local_names_for_rebuild(),
            edit_names: self.local_edit_names.get(fd.get_address()).cloned(),
            comments: self.conf.as_ref().map(|prog| prog.arch().commentdb.comments_of(fd.get_address())).unwrap_or_default(),
        })
    }

    /// The command `seq` edits the current function.
    pub(crate) fn edit_begins(&mut self, seq: u64) {
        if let Some(log) = self.edit_log.as_mut().filter(|log| !log.edits.is_empty()) {
            log.whole &= log.last.wrapping_add(1) == seq;
            log.last = seq;
            return;
        }
        let arch = self.conf.as_ref().map(|prog| prog.arch());
        let layout = arch.zip(self.fd.as_ref()).map(|(arch, fd)| Layout::of(arch, fd)).unwrap_or_default();
        self.edit_log = self.local_state().map(|before| EditLog { before, layout, edits: Vec::new(), last: seq, whole: true });
    }

    /// Apply `edit` to the current function.
    pub(crate) fn edit_local(&mut self, edit: LocalEdit) -> Result<(), String> {
        let index = self.edit_log.as_ref().map_or(0, |log| log.edits.len());
        let applied = self.apply_edit(&edit, index);
        if let Some(log) = self.edit_log.as_mut() {
            log.edits.push((edit, applied.clone()));
        }
        applied
    }

    /// Apply `edit`, the one at `index` of the log.
    fn apply_edit(&mut self, edit: &LocalEdit, index: usize) -> Result<(), String> {
        let (Some(fd), arch) = (self.fd.as_mut(), self.conf.as_ref().map(|prog| prog.arch())) else {
            return Err("no function selected".into());
        };
        let check: (Option<SymbolId>, Option<Rc<Datatype>>) = match edit {
            LocalEdit::Rename { old, new } => {
                (crate::kuna_hightarget::apply_local(fd, old, new, None, MAX_DUPLICATES, arch)?, None)
            }
            LocalEdit::Retype { name, new, ct, .. } => {
                let symbol = crate::kuna_hightarget::apply_local(fd, name, new, Some(ct.clone()), MAX_DUPLICATES, arch)?;
                (symbol, Some(ct.clone()))
            }
            LocalEdit::Isolate { name } => return crate::kuna_hightarget::isolate_local(fd, name, MAX_DUPLICATES, arch).map(|_| ()),
            LocalEdit::Format { addr, format, value } => {
                let arch = arch.ok_or("No load image present")?;
                crate::kuna_constformat::apply(fd, arch, addr, format, *value, MAX_DUPLICATES)?;
                self.pending_format_checks.push((addr.clone(), format.clone(), *value));
                return Ok(());
            }
        };
        self.remember_local_edit();
        if let (Some(symbol), retype) = check {
            self.pending_local_checks.push((index, edit.line(), symbol, retype));
        }
        Ok(())
    }
}

/// Check the edits of `log` against the decompile that carried them over, and decompile again
/// without those that do not hold ([`crate::kuna_resizecheck::settle`]). The next `print C`
/// reports them. An edit that could not be applied is tried again then, since what stood in its
/// way may be gone.
pub(crate) fn settle(status: &mut IfaceStatus, stream: &mut CommandStream, log: EditLog) -> IfaceResult<()> {
    let EditLog { before, layout, edits, .. } = log;
    let mut outcomes: Vec<Result<(), String>> = edits.iter().map(|(_, applied)| applied.clone()).collect();
    let mut first = true;
    let mut failed = None;
    let refused = crate::kuna_resizecheck::settle(|left_out| {
        if !std::mem::take(&mut first) {
            match rerun(status, stream, &before, &edits, left_out) {
                Ok(tried) => outcomes = tried,
                Err(error) => {
                    failed = Some(error);
                    return None;
                }
            }
        }
        failed = None;
        let dcp = crate::ifacedecomp::dcp_mut(status).ok()?;
        let (prog, fd) = (dcp.conf.as_ref()?, dcp.fd.as_ref()?);
        let expected = dcp.printed_checks.as_ref().map_or(&[][..], |(_, expected)| expected);
        let held = |i: usize| !left_out.contains(&i) && outcomes[i].is_ok();
        let lays_out = edits.iter().enumerate().any(|(i, (edit, _))| match edit {
            LocalEdit::Isolate { .. } => held(i),
            LocalEdit::Retype { .. } => held(i) && !expected.iter().any(|local| local.directives.contains(&i)),
            _ => false,
        });
        let is_type = |i: usize| matches!(edits.get(i), Some((LocalEdit::Retype { .. }, _)));
        Some(crate::kuna_resizecheck::Run::of(prog.arch(), layout.clone(), fd, expected, is_type, lays_out))
    });
    if let Some(error) = failed {
        return Err(error);
    }
    for (i, reason) in refused {
        outcomes[i] = Err(reason);
    }
    let report = edits.iter().zip(outcomes).filter_map(|((edit, applied), outcome)| match outcome {
        outcome if outcome == *applied => None,
        Err(reason) => Some(format!("Rejected {}: {reason}\n", edit.line())),
        Ok(()) => Some(format!("Applied {}\n", edit.line())),
    });
    crate::ifacedecomp::dcp_mut(status)?.refused_edits = report.collect();
    Ok(())
}

/// Decompile from `before` with the `edits` that are not `left_out`, and say how each went.
fn rerun(
    status: &mut IfaceStatus,
    stream: &mut CommandStream,
    before: &LocalState,
    edits: &[(LocalEdit, Result<(), String>)],
    left_out: &BTreeSet<usize>,
) -> IfaceResult<Vec<Result<(), String>>> {
    crate::ifacedecomp::dcp_mut(status)?.rebuild_from = Some(before.clone());
    DecompileOnce.execute(status, stream)?;
    let dcp = crate::ifacedecomp::dcp_mut(status)?;
    let tried: Vec<_> = edits
        .iter()
        .enumerate()
        .map(|(i, (edit, _))| if left_out.contains(&i) { Ok(()) } else { dcp.apply_edit(edit, i) })
        .collect();
    if tried.iter().enumerate().any(|(i, tried)| tried.is_ok() && !left_out.contains(&i)) {
        DecompileOnce.execute(status, stream)?;
    }
    Ok(tried)
}

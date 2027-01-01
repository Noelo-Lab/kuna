//! (kuna) The edits of a function's locals between two console `decompile`s, and how one that
//! the second does not show is undone.
//!
//! `rename`, `retype`, `isolate` and `force constant` change the decompiled function in place,
//! and the next `decompile` carries them over. Whether the output then declares the local as
//! asked is only known after that, when the function they changed is gone. [`EditLog`] keeps what
//! the decompile would have carried over without them, so [`redo`] can decompile again from
//! there with the other edits alone: a refused edit leaves the C as it is without it.

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::types::{int4, uint4};
use kuna_decomp::architecture::ArchWarning;
use kuna_decomp::database::{DynamicSymbolSpec, SymbolId};
use kuna_decomp::dtype::Datatype;
use kuna_decomp::fspec::ParameterPieces;
use kuna_decomp::kuna_dynamichashmax::MAX_DUPLICATES;
use kuna_decomp::kuna_stablenames::PriorNames;

use crate::ifacedecomp::{IfaceDecompData, IfcDecompile};
use crate::interface::{CommandStream, IfaceCommandAction, IfaceResult, IfaceStatus};

/// What a `decompile` carries over from the function it replaces.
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
    edits: Vec<LocalEdit>,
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

    /// Apply `edit`, the command `seq`, to the current function.
    pub(crate) fn edit_local(&mut self, edit: LocalEdit, seq: u64) -> Result<(), String> {
        match self.edit_log.as_mut().filter(|log| !log.edits.is_empty()) {
            Some(log) => {
                log.whole &= log.last.wrapping_add(1) == seq;
                log.last = seq;
            }
            None => {
                self.edit_log = self.local_state().map(|before| EditLog { before, edits: Vec::new(), last: seq, whole: true });
            }
        }
        self.apply_edit(&edit)?;
        if let Some(log) = self.edit_log.as_mut() {
            log.edits.push(edit);
        }
        Ok(())
    }

    fn apply_edit(&mut self, edit: &LocalEdit) -> Result<(), String> {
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
            self.pending_local_checks.push((edit.line(), symbol, retype));
        }
        Ok(())
    }
}

/// Decompile again without the edits of `log` that `refused` names, each with its reason, for the
/// `decompile` command `seq`. The next `print C` reports them.
pub(crate) fn redo(
    status: &mut IfaceStatus,
    stream: &mut CommandStream,
    log: EditLog,
    mut refused: Vec<(String, String)>,
    seq: u64,
) -> IfaceResult<()> {
    let EditLog { before, edits, .. } = log;
    crate::ifacedecomp::dcp_mut(status)?.rebuild_from = Some(before);
    IfcDecompile.execute(status, stream)?;
    let dcp = crate::ifacedecomp::dcp_mut(status)?;
    let mut kept = false;
    for edit in edits {
        let line = edit.line();
        if refused.iter().any(|(other, _)| *other == line) {
            continue;
        }
        match dcp.edit_local(edit, seq) {
            Ok(()) => kept = true,
            Err(reason) => refused.push((line, reason)),
        }
    }
    if let Some(log) = dcp.edit_log.as_mut() {
        (log.last, log.whole) = (seq.wrapping_sub(1), true);
    }
    if kept {
        IfcDecompile.execute(status, stream)?;
    }
    let lines = refused.into_iter().map(|(line, reason)| format!("Rejected {line}: {reason}\n"));
    crate::ifacedecomp::dcp_mut(status)?.refused_edits.splice(0..0, lines);
    Ok(())
}

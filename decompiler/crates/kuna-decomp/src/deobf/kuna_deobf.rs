//! (kuna deobf) The deobfuscation plane: which techniques run, and the stage
//! hooks they act at.
//!
//! A deobfuscator is not tied to one phase.  A protector that replaces a
//! function's code (a VM, a packer, a dispatcher loop) has to be undone
//! before anything is lifted, because every later stage takes the flow graph
//! for the program's; an obfuscation that only respells values (mixed
//! boolean-arithmetic, opaque predicates) is cheapest to undo on SSA, where
//! constants are already folded.  So the pipeline calls the plane at fixed
//! points, and each [`Deobfuscator`] implements the ones it needs:
//!
//! * [`front`], before the flow follower: a deobfuscator may recover a body
//!   ([`RecoveredBody`]), a synthetic p-code program the translator's overlay
//!   serves in place of the function's bytes.
//! * [`after_flow`], once the plain flow is known: the same, for a
//!   deobfuscator whose detection reads the function's own ops.  The flow is
//!   then followed again from the recovered body.
//! * the rule pool (`infra/universalaction.rs`): rules a deobfuscator
//!   contributes, each gated by the body's [`BodyPolicy`].
//! * [`audit`], once the function is decompiled: what the result still holds
//!   that its reader must be told.
//!
//! One option selects the techniques, `option deobfuscate` (the CLI's
//! `--deobfuscate`), whose value is a [`Selection`]: `auto` lets every
//! technique act where its own detection finds its obfuscation, `off` runs
//! none, and a comma-separated list of technique names runs those alone, each
//! on the function it is handed whether or not its detection would have found
//! it.  A technique is named for what it undoes ([`Deobfuscator::name`]), and
//! the plane, not the technique, reads the option: a hook is told how it was
//! engaged ([`Engage`]).  A technique may have a switch of its own beside the
//! list: `option mba` (the CLI's `--mba`) turns mixed boolean-arithmetic on or
//! off whatever the list says, and by default follows a list that names `mba` or
//! `devirtualize` ([`MbaMode`](crate::kuna_mba::MbaMode)).
//!
//! Between the front and everything after it stands one contract: the stages
//! read the body's facts and policy from [`Funcdata::kuna_body`] and never
//! ask which deobfuscator produced it.  Adding a technique is a module, a
//! row in [`DEOBFUSCATORS`] (which makes its name a value of the option), and
//! whatever it states about the bodies it recovers.  A stage with no hook yet
//! gets one as a method here with an empty default and one call from that
//! stage.
//!
//! Recovered bodies are cached by function entry, since a restart follows the
//! flow again.  Setting the option clears [`Architecture::deobf_bodies`].

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::error::{KunaError, KunaResult};
use kuna_base::types::{int4, uint4};
use kuna_sleigh::kuna_pcodeoverlay::PcodeOverlay;

use super::kuna_body::RecoveredBody;
use crate::architecture::{comment_type, Architecture, CommentDatabase};
use crate::funcdata::Funcdata;

/// The instruction bound of a flow followed from a recovered body, whose
/// length is the protected program's and not its stub's.
pub const RECOVERED_MAX_INSTRUCTIONS: u32 = 4_000_000;

/// How the plane asks a deobfuscator to act on a function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engage {
    /// Where its own detection finds its obfuscation (`deobfuscate auto`).
    Detect,
    /// On the function it is handed (the technique was named).
    Force,
}

/// Which techniques run: the value of `option deobfuscate`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selection {
    /// Every technique, each where its own detection finds its obfuscation.
    Auto,
    /// These alone, each without waiting for its detection.  Empty is `off`.
    Only(Vec<&'static str>),
}

impl Selection {
    pub const NAME: &'static str = "deobfuscate";

    /// `auto`, `off`, or technique names separated by commas.
    pub fn parse(value: &str) -> KunaResult<Selection> {
        match value.trim() {
            "auto" => return Ok(Selection::Auto),
            "off" => return Ok(Selection::Only(Vec::new())),
            _ => {}
        }
        let mut names = Vec::new();
        for part in value.split(',').map(str::trim) {
            let Some(d) = DEOBFUSCATORS.iter().find(|d| d.name() == part) else {
                let known: Vec<&str> = DEOBFUSCATORS.iter().map(|d| d.name()).collect();
                return Err(KunaError::parse(format!(
                    "deobfuscate expects auto, off or techniques separated by commas ({}), got {part:?}",
                    known.join(", ")
                )));
            };
            if !names.contains(&d.name()) {
                names.push(d.name());
            }
        }
        Ok(Selection::Only(names))
    }

    /// How the technique `name` is engaged, when it runs at all.
    pub fn engage(&self, name: &str) -> Option<Engage> {
        match self {
            Selection::Auto => Some(Engage::Detect),
            Selection::Only(names) => names.contains(&name).then_some(Engage::Force),
        }
    }

    /// Did the user name the technique, instead of leaving it to its detection?
    pub fn names(&self, name: &str) -> bool {
        self.engage(name) == Some(Engage::Force)
    }

    /// The option value that states this selection.
    pub fn value(&self) -> String {
        match self {
            Selection::Auto => "auto".into(),
            Selection::Only(names) if names.is_empty() => "off".into(),
            Selection::Only(names) => names.join(","),
        }
    }

    /// The option's reply.
    pub fn describe(&self) -> String {
        match self {
            Selection::Auto => "Deobfuscation set to auto (each technique where it detects its obfuscation)".into(),
            Selection::Only(names) if names.is_empty() => "Deobfuscation turned off".into(),
            Selection::Only(names) => format!("Deobfuscation forced: {}", names.join(", ")),
        }
    }
}

pub trait Deobfuscator: Sync {
    /// The technique's name: a value of `option deobfuscate`, which also
    /// heads its header lines.
    fn name(&self) -> &'static str;

    /// The body to lift in place of the function's bytes, when it recovers one.
    fn front(&self, _arch: &mut Architecture, _fd: &mut Funcdata, _how: Engage) -> Option<RecoveredBody> {
        None
    }

    /// The same, decided from the function's plain flow.
    fn after_flow(&self, _arch: &mut Architecture, _fd: &Funcdata, _how: Engage) -> Option<RecoveredBody> {
        None
    }

    /// Report what the decompiled function still holds of a body it recovered.
    fn audit(&self, _arch: &Architecture, _fd: &mut Funcdata, _body: &RecoveredBody) {}
}

/// Every technique, in the order the hooks ask them.
pub static DEOBFUSCATORS: &[&dyn Deobfuscator] = &[&super::kuna_devirtualize::Devirtualize, &super::kuna_deflatten::Deflatten, &super::kuna_mba::Mba];

/// Ask each selected technique in turn, and take the first answer.
fn first<T>(arch: &mut Architecture, mut ask: impl FnMut(&dyn Deobfuscator, &mut Architecture, Engage) -> Option<T>) -> Option<T> {
    DEOBFUSCATORS.iter().find_map(|d| {
        let how = arch.deobfuscate.engage(d.name())?;
        ask(*d, arch, how)
    })
}

/// Decide what the flow follower lifts for `fd`: the body a selected technique
/// recovers for it, the first that does, or its own bytes.  Installs the
/// body's overlay (clearing a stale one otherwise) and hands `fd` its facts.
/// An overlay an earlier flow installed is taken down before a technique is
/// asked, which has to read the program's own instructions.
pub fn front(arch: &mut Architecture, fd: &mut Funcdata) -> Option<Rc<RecoveredBody>> {
    let entry = fd.get_address().get_offset();
    let body = arch.deobf_bodies.get(&entry).cloned().or_else(|| {
        uninstall(arch);
        let body = Rc::new(first(arch, |d, arch, how| d.front(arch, fd, how))?);
        arch.deobf_bodies.insert(entry, Rc::clone(&body));
        Some(body)
    });
    install(arch, body.as_ref().map(|b| Rc::clone(&b.overlay)));
    if let Some(body) = &body {
        adopt(arch, body, fd);
    }
    body
}

/// Whether a deobfuscator recovered a body from `fd`'s plain flow, which the
/// caller then follows again.  A front-end whose translator is not SLEIGH
/// (Ghidra's) cannot serve an overlay and is never asked.
pub fn after_flow(arch: &mut Architecture, fd: &Funcdata) -> bool {
    let entry = fd.get_address().get_offset();
    if fd.kuna_recovered().is_some() || arch.translate().as_sleigh().is_none() || arch.deobf_bodies.contains_key(&entry) {
        return false;
    }
    let Some(body) = first(arch, |d, arch, how| d.after_flow(arch, fd, how)) else { return false };
    arch.deobf_bodies.insert(entry, Rc::new(body));
    true
}

pub fn withdraw(arch: &mut Architecture, entry: &Address, why: &str) -> bool {
    let entry = entry.get_offset();
    let rewritten = arch.deobf_bodies.get(&entry).is_some_and(|body| body.by == super::kuna_deflatten::NAME);
    if rewritten {
        arch.deobf_bodies.remove(&entry);
        arch.deobf_withdrawn.insert(entry, why.into());
    }
    rewritten
}

/// Let the deobfuscator that recovered `fd`'s body report on the result.
pub fn audit(arch: &Architecture, fd: &mut Funcdata) {
    if fd.kuna_recovered().is_none() {
        return;
    }
    let Some(body) = arch.deobf_bodies.get(&fd.get_address().get_offset()).cloned() else { return };
    for d in DEOBFUSCATORS.iter().filter(|d| d.name() == body.by) {
        d.audit(arch, fd, &body);
    }
}

/// Take down the overlay of the last recovered body, so the translator reads the
/// program's own bytes at every address again.
pub(crate) fn uninstall(arch: &mut Architecture) {
    install(arch, None);
}

/// Drop the header lines a technique published for the function at `entry`, as a
/// new flow of it states its own (`pending`).  The scan is skipped while no
/// technique has published one ([`Architecture::deobf_reported`]).
pub(crate) fn clear_stale_warnings(arch: &mut Architecture, entry: &Address, pending: &[(uint4, Address, String)]) {
    if arch.deobf_reported {
        drop_reports(&mut arch.commentdb, entry);
    }
    arch.deobf_reported |= pending.iter().any(|(kind, _, text)| is_report(*kind, text));
}

/// Remove the header lines techniques published for the function at `entry`.
fn drop_reports(comments: &mut CommentDatabase, entry: &Address) {
    comments.retain_comments(|c| &c.func_addr != entry || !is_report(c.tp, &c.text));
}

/// Is this comment a header line that a technique's name heads?
fn is_report(kind: uint4, text: &str) -> bool {
    let names_its_technique = |line: &str| DEOBFUSCATORS.iter().any(|d| line.strip_prefix(d.name()).is_some_and(|rest| rest.starts_with(": ")));
    kind == comment_type::warningheader && text.strip_prefix("WARNING: ").is_some_and(names_its_technique)
}

/// Point `fd` at its recovered body: the flow follower lifts the overlay
/// instead of a byte range, and the later stages read the body's facts.  The
/// body's string literals are planted and, when that moved the symbol table,
/// the function takes a fresh view of it: the one it was built with predates
/// them.
fn adopt(arch: &mut Architecture, body: &Rc<RecoveredBody>, fd: &mut Funcdata) {
    if plant_strings(arch, &body.strings) {
        fd.kuna_set_arch(arch.build_arch_handle_for_entry(Some(fd.get_address())));
    }
    fd.kuna_set_size(0);
    fd.kuna_set_body(Some(Rc::clone(body)));
}

/// Point the translator at `overlay`. Through the shared handle: taking the
/// translator mutably resets per-image state other passes keep.
pub(crate) fn install(arch: &mut Architecture, overlay: Option<Rc<PcodeOverlay>>) {
    if let Some(s) = arch.translate().as_sleigh() {
        if overlay.is_some() || s.pcode_overlay().is_some() {
            s.set_pcode_overlay(overlay);
        }
    }
}

/// Define a typelocked `char[len]` at each literal a recovered body refers
/// to, so its constant pointers print as strings: a read-only string symbol
/// is otherwise found only through an instruction operand, which in a
/// protected image exists only inside the bytecode. True when one was planted.
fn plant_strings(arch: &mut Architecture, strings: &[(u64, u32)]) -> bool {
    let (Some(global), Some(space)) = (arch.symboltab.get_global_scope(), arch.manage().get_default_data_space().cloned()) else {
        return false;
    };
    let mut planted = false;
    for &(off, len) in strings {
        let addr = Address::new(Rc::clone(&space), off);
        let occupied = arch.symboltab.find_function(global, &addr).is_some()
            || arch.is_lazy_entry(off)
            || arch.symboltab.find_container(global, &addr, 1, &Address::new_invalid()).is_some();
        if occupied || !arch.is_global_read_only(&addr, len as int4) {
            continue;
        }
        let types = arch.types();
        let Ok(arr) = types.get_type_char(types.get_size_of_char()).and_then(|ch| types.get_type_array(len as i32, ch)) else {
            continue;
        };
        if let Ok((sid, _)) = arch.symboltab.add_symbol_mapped(global, &format!("s_{off:x}"), arr, &addr, &Address::new_invalid()) {
            arch.symboltab.set_attribute(sid, crate::varnode::varnode_flags::typelock);
            planted = true;
        }
    }
    planted
}

#[cfg(test)]
mod tests;

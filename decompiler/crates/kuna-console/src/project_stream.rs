//! The **streaming** half of the project export: the pieces
//! `kuna decompile-project --stream` needs that the one-shot builders in
//! [`crate::project`] do not expose.
//!
//! A streamed export writes its artifacts while it runs, so the two artifacts a
//! non-stream run builds in one call have to come apart:
//!
//! * [`AsmSweep`] — the linear disassembly as a resumable walk over a
//!   `std::io::Write` sink, so the `.asm` can be filled in bounded steps
//!   interleaved with decompilation.  [`crate::project::build_asm`] is the same
//!   walk with an unbounded budget, which is what keeps the two byte-identical.
//! * [`render_variables_section`] / [`render_data_tail`] — the two tails a
//!   streamed `.asm` appends once the decompile finishes, because the sweep
//!   itself completes long before the variables they describe exist.
//!
//! [`AsmSweep`] borrows the `ConsoleProgram` only for the duration of a step, so
//! a caller can hold a half-finished sweep across a `&mut ConsoleProgram`
//! decompile — which is what lets a serial streamed export interleave the two.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};

use kuna_sleigh::loadimage::section_flags;

use crate::disasm::{crosses_marked_switch, instruction_grid, resume_span};
use crate::engine::{ConsoleProgram, FunctionEntry};
use crate::project::{self, AssemblyScratch, FuncResult};

/// Flush the step buffer to the sink once it passes this, so a sweep of a large
/// image never holds the whole `.asm` in memory.  Only ever crossed between two
/// whole lines, so where it lands cannot change the bytes written.
const FLUSH_BYTES: usize = 64 * 1024;

/// One function label the sweep plants in the disassembly.
#[derive(Debug, Clone)]
pub struct AsmLabel {
    /// Engine byte address — where in the sweep the label lands.
    pub byte_address: u64,
    /// The address printed in the label comment (target units on a raw image).
    pub display_address: u64,
    pub name: String,
    /// The lines printed under the label, each already newline-terminated.  The
    /// variable comment block for a non-stream export; empty for a streamed one,
    /// which collects those lines into [`render_variables_section`] instead.
    pub header: String,
}

/// Label blocks for a finished result list, in the results' own order.
///
/// The sweep groups labels by address, keeping each group in the order given —
/// so passing the address-sorted result list every export builds reproduces the
/// non-stream `.asm` exactly.
pub fn asm_labels_from_results(results: &[FuncResult]) -> Vec<AsmLabel> {
    results
        .iter()
        .map(|r| AsmLabel {
            byte_address: r.byte_address,
            display_address: r.address,
            name: r.name.clone(),
            header: project::var_header_lines(r),
        })
        .collect()
}

/// Label blocks for a target list, before any of it has been decompiled —
/// address-ordered, then by name, with no variable comments (a streamed export
/// sweeps the image while the decompile is still running, so the variables do
/// not exist yet).
pub fn asm_labels_from_entries(prog: &ConsoleProgram, entries: &[FunctionEntry]) -> Vec<AsmLabel> {
    let arm = is_arm(prog);
    let mut labels: Vec<AsmLabel> = entries
        .iter()
        .map(|e| AsmLabel {
            byte_address: e.addr.get_offset(),
            display_address: prog.output_code_offset(e.addr.get_offset()),
            name: e.name.clone(),
            header: String::new(),
        })
        .collect();
    labels.sort_by(|a, b| {
        normalize(arm, a.byte_address)
            .cmp(&normalize(arm, b.byte_address))
            .then_with(|| a.name.cmp(&b.name))
    });
    labels
}

/// The two lines that open a `.asm`.
pub fn asm_header_lines(prog: &ConsoleProgram, file_name: &str) -> String {
    format!("; kuna decompile-project — {file_name}\n; arch: {}\n", prog.description())
}

/// A resumable linear disassembly of every CODE section, or of a narrowed
/// export's selection ([`Self::over`]).
///
/// [`Self::step`] walks at most a byte budget of code and writes whole lines to
/// the sink; [`Self::is_done`] reports when every block has been swept.  The
/// scratch state (an in-progress `db` run above all) is carried across steps, so
/// the byte stream a bounded walk produces is the one an unbounded walk
/// produces.
pub struct AsmSweep {
    header: String,
    labels: BTreeMap<u64, Vec<AsmLabel>>,
    /// (kuna #1288) Where a function's flow ends short of the next label, with
    /// the line that says so ([`flow_ends`]).
    ends: BTreeMap<u64, String>,
    /// The byte spans swept, ascending: the CODE sections, or the selection.
    blocks: Vec<(u64, u64)>,
    /// What each block's opening line calls it: `code section` or `code range`.
    kind: &'static str,
    block: usize,
    addr: u64,
    in_block: bool,
    /// (kuna #1978) The constants a narrowed sweep's operands print, which its
    /// data tail keeps a label for; `None` for a whole-image sweep.
    operands: Option<BTreeSet<u64>>,
    scratch: AssemblyScratch,
    pending: String,
    done: bool,
}

impl AsmSweep {
    pub fn new(prog: &ConsoleProgram, file_name: &str, labels: Vec<AsmLabel>) -> Self {
        let mut sections: Vec<(u64, u64)> = code_sections(prog)
            .into_iter()
            .map(|(vma, size)| (vma, vma.saturating_add(size)))
            .collect();
        sections.sort_unstable();
        Self::sweeping(prog, file_name, labels, sections, "code section", None)
    }

    /// The sweep of a narrowed export: only `spans`, ascending disjoint byte
    /// ranges inside the CODE sections ([`crate::kuna_asmscope::selection_spans`]),
    /// each opened by a `; --- code range` line.
    pub fn over(
        prog: &ConsoleProgram,
        file_name: &str,
        labels: Vec<AsmLabel>,
        spans: Vec<(u64, u64)>,
    ) -> Self {
        Self::sweeping(prog, file_name, labels, spans, "code range", Some(BTreeSet::new()))
    }

    fn sweeping(
        prog: &ConsoleProgram,
        file_name: &str,
        labels: Vec<AsmLabel>,
        blocks: Vec<(u64, u64)>,
        kind: &'static str,
        operands: Option<BTreeSet<u64>>,
    ) -> Self {
        let arm = is_arm(prog);
        let ends = flow_ends(prog, &labels);
        let mut map: BTreeMap<u64, Vec<AsmLabel>> = BTreeMap::new();
        for label in labels {
            map.entry(normalize(arm, label.byte_address)).or_default().push(label);
        }
        let done = blocks.is_empty();
        Self {
            header: asm_header_lines(prog, file_name),
            labels: map,
            ends,
            blocks,
            kind,
            block: 0,
            addr: 0,
            in_block: false,
            operands,
            scratch: AssemblyScratch::new(),
            pending: String::new(),
            done,
        }
    }

    /// The two lines that open a `.asm`.  Not written by [`Self::step`]: a
    /// streamed export writes them when it creates the file, before the sweep
    /// starts.
    pub fn header_lines(&self) -> &str {
        &self.header
    }

    pub fn is_done(&self) -> bool {
        self.done
    }

    /// (kuna #1978) The constants a narrowed sweep's operands printed so far
    /// ([`crate::kuna_asmscope::TailScope::operands`]); empty for a
    /// whole-image sweep.
    pub fn take_operands(&mut self) -> BTreeSet<u64> {
        self.operands.take().unwrap_or_default()
    }

    /// Sweep at most `byte_budget` bytes of code, writing whole lines to `out`,
    /// and report whether the sweep is now complete.
    ///
    /// Everything this step produced is written to `out` before it returns
    /// (large steps flush as they go); `out` itself is never flushed, so a
    /// buffered sink stays the caller's to drive.  A step that writes nothing
    /// still costs a decode, so a zero budget is a no-op rather than an error.
    ///
    /// `prog` must be the program the sweep was built from.
    pub fn step(
        &mut self,
        prog: &ConsoleProgram,
        byte_budget: u64,
        out: &mut dyn Write,
    ) -> io::Result<bool> {
        if self.done {
            return Ok(true);
        }
        let mut remaining = byte_budget;
        self.pending.clear();
        while self.block < self.blocks.len() {
            let (start, end) = self.blocks[self.block];
            if !self.in_block {
                let display_start = prog.output_code_offset(start);
                let display_end = prog.output_code_end_offset(end);
                self.pending.push_str(&format!(
                    "\n; --- {} 0x{display_start:x}..0x{display_end:x} ---\n",
                    self.kind
                ));
                self.addr = start;
                self.in_block = true;
            }
            while self.addr < end && remaining > 0 {
                let consumed = sweep_one(
                    prog,
                    &self.labels,
                    &self.ends,
                    self.addr,
                    end,
                    &mut self.scratch,
                    &mut self.pending,
                    self.operands.as_mut(),
                );
                self.addr = self.addr.saturating_add(consumed);
                remaining = remaining.saturating_sub(consumed);
                if self.pending.len() >= FLUSH_BYTES {
                    out.write_all(self.pending.as_bytes())?;
                    self.pending.clear();
                }
            }
            if self.addr >= end {
                self.scratch.flush_db(&mut self.pending);
                self.block += 1;
                self.in_block = false;
            }
            if remaining == 0 {
                break;
            }
        }
        self.done = self.block >= self.blocks.len();
        out.write_all(self.pending.as_bytes())?;
        self.pending.clear();
        Ok(self.done)
    }
}

/// Follow the instruction line `out` ends with by the words it branches to,
/// as the labels spell addresses: a decoder can print a target as a byte
/// offset (AVR's `call 0x20c` goes to word `0x106`).
fn note_word_targets(prog: &ConsoleProgram, addr: u64, out: &mut String) {
    let Some(flow) = prog.insn_flow(addr).filter(|flow| !flow.targets.is_empty()) else { return };
    out.truncate(out.trim_end().len());
    for (i, &target) in flow.targets.iter().enumerate() {
        let lead = if i == 0 { "  ; to word" } else { "," };
        out.push_str(&format!("{lead} 0x{:x}", prog.output_code_offset(target)));
    }
    out.push('\n');
}

/// Sweep one unit at `addr`: the labels anchored there, then either the
/// instruction that decodes there or the raw bytes up to where the next one can
/// start ([`resume_span`]).  Returns the bytes consumed.
fn sweep_one(
    prog: &ConsoleProgram,
    labels: &BTreeMap<u64, Vec<AsmLabel>>,
    ends: &BTreeMap<u64, String>,
    addr: u64,
    end: u64,
    scratch: &mut AssemblyScratch,
    out: &mut String,
    operands: Option<&mut BTreeSet<u64>>,
) -> u64 {
    if let Some(anchored) = labels.get(&addr) {
        scratch.flush_db(out);
        for label in anchored {
            out.push('\n');
            out.push_str(&format!("{}:  ; 0x{:x}\n", label.name, label.display_address));
            out.push_str(&label.header);
        }
    }
    if let Some(line) = ends.get(&addr) {
        scratch.flush_db(out);
        out.push_str(line);
    }
    // Never decode across the next label (a mis-sync would otherwise swallow a
    // function label into an instruction's byte extent), a function's end, the
    // section end or a switch between A32 and Thumb that a mapping symbol marks.
    let next_label = labels.range(addr + 1..).next().map(|(&a, _)| a);
    let next_end = ends.range(addr + 1..).next().map(|(&a, _)| a);
    let next_stop = next_label.into_iter().chain(next_end).fold(end, u64::min);
    match prog.disassemble_at_into(addr, &mut scratch.mnem, &mut scratch.body) {
        Ok(len)
            if len > 0
                && addr + len as u64 <= next_stop
                && !crosses_marked_switch(prog, addr, len as u64) =>
        {
            scratch.flush_db(out);
            prog.read_bytes_into(addr, len as usize, &mut scratch.raw);
            scratch.emit_instruction(prog.output_code_offset(addr), out);
            if prog.code_unit_bytes() > 1 {
                note_word_targets(prog, addr, out);
            }
            if let Some(operands) = operands {
                crate::kuna_asmscope::operand_constants(&scratch.body, operands);
            }
            len as u64
        }
        _ => {
            // Decode failure (or a decode that would cross one of those stops): raw
            // bytes to the next instruction boundary, coalesced into
            // up-to-8-byte `db` lines.
            let span = resume_span(prog, addr, instruction_grid(prog, addr), Some(next_stop));
            for at in addr..addr.saturating_add(span) {
                if prog.read_bytes_into(at, 1, &mut scratch.raw) {
                    scratch.push_db(prog.output_code_offset(at), scratch.raw[0], out);
                } else {
                    scratch.flush_db(out);
                    scratch.emit_unreadable(prog.output_code_offset(at), out);
                }
            }
            span
        }
    }
}

/// `; --- variables ---`: the per-function variable comment blocks a non-stream
/// export prints under each `.asm` label, collected into one address-ordered
/// section.
///
/// A streamed `.asm` is swept before the decompile finishes, so the blocks
/// cannot go under the labels; appending them keeps every offset a reader
/// already took valid.  The section marker is unconditional — it is where a
/// reader splits the sweep from the tails.
pub fn render_variables_section(results: &[FuncResult]) -> String {
    let mut ordered: Vec<(&FuncResult, String)> = results
        .iter()
        .map(|r| (r, project::var_header_lines(r)))
        .filter(|(_, lines)| !lines.is_empty())
        .collect();
    ordered.sort_by(|(a, _), (b, _)| a.address.cmp(&b.address).then_with(|| a.name.cmp(&b.name)));
    let mut out = String::from("\n; --- variables ---\n");
    for (r, lines) in ordered {
        out.push('\n');
        out.push_str(&format!("; {}:  ; 0x{:x}\n", r.name, r.address));
        out.push_str(&lines);
    }
    out
}

/// `; --- data ---`: the `.asm` data tail, identical to the one
/// [`crate::project::build_asm`] appends.
pub fn render_data_tail(prog: &ConsoleProgram, dat_addrs: &project::DatNames) -> String {
    let mut out = String::new();
    project::emit_data_tail(prog, &prog.sections(), dat_addrs, None, &mut out);
    out
}

/// (kuna #1978) The data tail of a narrowed export, identical to the one
/// [`crate::project::build_selection_asm`] appends when `scope` holds the names
/// [`crate::kuna_asmscope::referenced_names`] collected from its results and the
/// operands its sweep printed ([`AsmSweep::take_operands`]).
pub fn render_selection_data_tail(
    prog: &ConsoleProgram,
    dat_addrs: &project::DatNames,
    scope: &crate::kuna_asmscope::TailScope,
) -> String {
    let mut out = String::new();
    project::emit_data_tail(prog, &prog.sections(), dat_addrs, Some(scope), &mut out);
    out
}

/// (kuna #1288) The end of each labeled function whose flow stops short of
/// the bytes up to the next function (an MS-DOS program's data after its
/// code, `ConsoleProgram::extent_cut_by_flow`), keyed by the byte address the
/// sweep reaches it at, with the comment line the `.asm` prints there. Empty
/// on every image that measured no flow ends.
fn flow_ends(prog: &ConsoleProgram, labels: &[AsmLabel]) -> BTreeMap<u64, String> {
    let cuts = prog.extents_cut_by_flow();
    let arm = is_arm(prog);
    let mut ends = BTreeMap::new();
    for label in labels {
        let Some(&(extent, clip)) = cuts.get(&label.byte_address) else { continue };
        if extent == 0 {
            continue;
        }
        let stop = prog.output_code_offset(label.byte_address + clip);
        ends.entry(normalize(arm, label.byte_address + extent)).or_insert_with(|| {
            format!(
                "  ; end of {}: its flow reaches none of the {} bytes from here to 0x{stop:x}\n",
                label.name,
                clip - extent
            )
        });
    }
    ends
}

/// Every CODE section as `(vma, size)`, in the loader's order.
pub(crate) fn code_sections(prog: &ConsoleProgram) -> Vec<(u64, u64)> {
    prog.sections()
        .iter()
        .filter(|(_, _, flags)| flags & section_flags::CODE != 0)
        .map(|&(vma, size, _)| (vma, size))
        .collect()
}

/// On ARM-family specs a Thumb function's entry VMA carries the mode bit; the
/// sweep walks even byte addresses, so labels are keyed on `vma & !1`.
pub(crate) fn is_arm(prog: &ConsoleProgram) -> bool {
    prog.description().starts_with("ARM")
}

pub(crate) fn normalize(arm: bool, vma: u64) -> u64 {
    if arm {
        vma & !1
    } else {
        vma
    }
}

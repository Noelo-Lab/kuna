//! Address selections that land inside another function's extent.
//!
//! `--addr` declares that a function starts where it points, which is how an
//! entry discovery missed gets decompiled at all, so such a selection is never
//! refused. But the same command at an address inside a function discovery did
//! find prints a plausible `sub_<addr>` body that is a fragment of its
//! neighbour, and nothing said so -- nor did the `sub_<addr>` name of that
//! fragment, which selects the same address. Every surface that takes an
//! explicit selection now prints a `note:` on stderr naming the containing
//! inventory entry and the offset, decided from the address the selection
//! resolved to, and the `--json` record of such a target carries the same fact
//! as `interior_to` (absent everywhere else, so every other document is
//! byte-identical). A `--define-function` at the address makes it an entry,
//! which is the way to say the fragment is meant.
//!
//! (kuna #2122) "Not an entry kuna discovered" is a claim about the inventory
//! `kuna functions` prints. A load that skips discovery for latency -- an
//! address selection turns the `fast_funcdisc` walk off, and the text
//! `decompile` holds back the non-x86-64 discovery bundle -- has fewer entries,
//! so the entry in front of a selection reaches over a function that inventory
//! lists. A note such a load would print is decided against the `functions`
//! load of the same request instead ([`inventory_program`]); that second load
//! happens only when there is a note to check.

use std::collections::BTreeMap;

use kuna_console::engine::{ConsoleProgram, EntrySelector, FunctionEntry};

use crate::decompile_all::{Args, DriverDefaults};
use crate::jsonfmt::Json;

/// The containing entry of one addressed target, in the target's display units.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Interior {
    pub(crate) addr: u64,
    pub(crate) owner: String,
    pub(crate) entry: u64,
}

/// The selected targets inside another entry's extent, keyed by the target's
/// byte address.
pub(crate) type Interiors = BTreeMap<u64, Interior>;

/// What a selection that is not an entry lands in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    /// Inside another entry's extent.
    Interior(Interior),
    /// (kuna #1288) Past the end of the flow of the function in front of it:
    /// the stderr line.
    PastFlow(String),
}

/// The [`Answer`] for each of `bytes` against `prog`'s inventory; `None` for
/// an entry and for an address no function holds.
pub(crate) fn answers(prog: &ConsoleProgram, bytes: &[u64]) -> Vec<Option<Answer>> {
    bytes
        .iter()
        .zip(prog.entries_containing(bytes))
        .map(|(byte, owner)| match owner {
            Some(owner) => Some(Answer::Interior(Interior {
                addr: prog.output_code_offset(*byte),
                owner: owner.name,
                entry: prog.output_code_offset(owner.addr.get_offset()),
            })),
            None => past_flow_note(prog, *byte).map(Answer::PastFlow),
        })
        .collect()
}

/// The `kuna functions` load of `args`' request with `options`: same image,
/// declarations and assertions, no selection.
pub(crate) fn inventory_program(args: &Args, options: &[(String, String)]) -> Option<ConsoleProgram> {
    let load = Args {
        binary: args.binary.clone(),
        options: options.to_vec(),
        func_decls: args.func_decls.clone(),
        assertions: args.assertions.clone(),
        slice: args.slice.clone(),
        target: args.target.clone(),
        sleighpath: args.sleighpath.clone(),
        isa: args.isa,
        mode: args.mode,
        ..Args::serial()
    };
    crate::decompile_all::load_program(&load, DriverDefaults::Functions).ok()
}

/// The address the console's `function containing <selection>` asks about.
pub(crate) fn selection_byte(prog: &ConsoleProgram, selection: &str) -> Option<u64> {
    let token = kuna_decomp::kuna_symbolnamebound::bound_scope_path(selection, "::");
    let selector = match EntrySelector::parse(&token) {
        EntrySelector::Numeric(display) => EntrySelector::Numeric(prog.input_code_offset(display).ok()?),
        selector => selector,
    };
    prog.selection_address(&selector)
}

/// Note each explicitly selected target (`--addr`/`--functions`, already
/// resolved and deduplicated) that lands inside another function. An
/// unfiltered run selects inventory entries only, so it asks nothing.
pub(crate) fn selections(prog: &ConsoleProgram, args: &Args, targets: &[FunctionEntry]) -> Interiors {
    let mut found = Interiors::new();
    if args.addrs.is_empty() && args.names.is_none() {
        return found;
    }
    let bytes: Vec<u64> = targets.iter().map(|t| t.addr.get_offset()).collect();
    let mut said = answers(prog, &bytes);
    if said.iter().any(Option::is_some) {
        let wide = args.inventory_options.as_deref().and_then(|options| inventory_program(args, options));
        if let Some(wide) = wide {
            said = answers(&wide, &bytes);
        }
    }
    for (byte, answer) in bytes.iter().zip(said) {
        match answer {
            Some(Answer::Interior(interior)) => {
                eprintln!("{}", note(&interior));
                found.insert(*byte, interior);
            }
            Some(Answer::PastFlow(line)) => eprintln!("{line}"),
            None => {}
        }
    }
    found
}

/// The stderr line, one wording for every surface.
pub(crate) fn note(i: &Interior) -> String {
    format!(
        "note: {:#x} is interior to {} ({:#x}+{:#x}), not an entry kuna discovered; \
         decompiled from {:#x} as asked (--define-function {:#x} declares a function there)",
        i.addr,
        i.owner,
        i.entry,
        i.addr - i.entry,
        i.addr,
        i.addr
    )
}

/// (kuna #1288) The stderr line for a selection past the end of the flow of
/// the function in front of it (`ConsoleProgram::flow_ended_before`): an
/// MS-DOS program's data after a function's code is in no function.
fn past_flow_note(prog: &ConsoleProgram, byte: u64) -> Option<String> {
    let (owner, end) = prog.flow_ended_before(byte)?;
    Some(past_flow_line(prog.output_code_offset(byte), &owner.name, prog.output_code_offset(end)))
}

fn past_flow_line(at: u64, owner: &str, end: u64) -> String {
    format!(
        "note: {at:#x} is past the end of {owner} at {end:#x}, after the last instruction its flow \
         reaches, and in no function kuna discovered; decompiled from {at:#x} as asked \
         (--define-function {at:#x} declares a function there)"
    )
}

/// The `function containing` answer for a selection past the end of the flow
/// of the function in front of it, as [`past_flow_note`] words it:
/// `<addr> is past the end of <name> at <end>`.
pub(crate) fn past_flow_from_transcript(transcript: &str) -> Option<String> {
    transcript.lines().find_map(|line| {
        let line = line.trim();
        let line = line.strip_prefix("[decomp]>").unwrap_or(line).trim();
        let (addr, rest) = line.split_once(" is past the end of ")?;
        let (owner, end) = rest.rsplit_once(" at ")?;
        Some(past_flow_line(hex(addr)?, owner, hex(end)?))
    })
}

/// The record field: the containing function and the offset into it.
pub(crate) fn json(i: &Interior) -> Json {
    Json::Object(vec![
        ("name".into(), Json::Str(i.owner.clone())),
        ("address".into(), Json::Number(i.entry.to_string())),
        ("address_hex".into(), Json::Str(format!("{:#x}", i.entry))),
        ("offset".into(), Json::Number((i.addr - i.entry).to_string())),
    ])
}

/// The `function containing` answer in a `decomp_dbg` transcript:
/// `<addr> is interior to <name> at <entry> (+<offset>)`.
pub(crate) fn from_transcript(transcript: &str) -> Option<Interior> {
    transcript.lines().find_map(|line| {
        let line = line.trim();
        let line = line.strip_prefix("[decomp]>").unwrap_or(line).trim();
        let (addr, rest) = line.split_once(" is interior to ")?;
        let (rest, _) = rest.strip_suffix(')')?.rsplit_once(" (+")?;
        let (owner, entry) = rest.rsplit_once(" at ")?;
        Some(Interior { addr: hex(addr)?, owner: owner.to_string(), entry: hex(entry)? })
    })
}

fn hex(token: &str) -> Option<u64> {
    u64::from_str_radix(token.strip_prefix("0x")?, 16).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jsonfmt::dumps_compact;

    #[test]
    fn transcript_answer_round_trips_through_the_note_and_the_record() {
        let transcript = "[decomp]> function containing 0x140001040\n\
                          0x140001040 is interior to sub_140001030 at 0x140001030 (+0x10)\n\
                          Registered sub_140001040 at 0x140001040 without a body assertion\n";
        let interior = from_transcript(transcript).expect("parsed");
        assert_eq!(
            interior,
            Interior { addr: 0x140001040, owner: "sub_140001030".into(), entry: 0x140001030 }
        );
        assert_eq!(
            note(&interior),
            "note: 0x140001040 is interior to sub_140001030 (0x140001030+0x10), not an entry \
             kuna discovered; decompiled from 0x140001040 as asked (--define-function \
             0x140001040 declares a function there)"
        );
        assert_eq!(
            dumps_compact(&json(&interior)),
            r#"{"name":"sub_140001030","address":5368713264,"address_hex":"0x140001030","offset":16}"#
        );
    }

    #[test]
    fn an_owner_name_with_spaces_and_parentheses_survives() {
        let line = "0x401010 is interior to Foo::bar(int, char) at 0x401000 (+0x10)";
        let interior = from_transcript(line).expect("parsed");
        assert_eq!(interior.owner, "Foo::bar(int, char)");
        assert_eq!(interior.entry, 0x401000);
        assert!(from_transcript("0x401010 is interior to no function").is_none());
    }
}

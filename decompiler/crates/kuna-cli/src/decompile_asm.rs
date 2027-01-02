//! `--asm`: the C of a function with its instructions beside it, as comments.
//!
//! Each instruction the function's flow decoded stands once, above the first line of
//! C it is behind (`FuncResult::line_mappings`), and a later line it is also behind
//! ends in its address. An instruction behind no line stands after the one before it
//! in the listing, marked `-`, so nothing the machine runs is left out of the text.
//! The C is that of the run without the flag: take the comment lines and the
//! `// also` ends away and it is the same bytes.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use kuna_console::disasm::{self, Window};
use kuna_console::engine::ConsoleProgram;
use kuna_console::project::FuncResult;

/// Put the listing beside the C of each function in `funcs`.
pub(crate) fn beside(prog: &ConsoleProgram, funcs: &mut [FuncResult]) {
    for f in funcs {
        if let Some(code) = &f.code {
            f.code = Some(annotated(code, &lines_of(f), &listing(prog, f)));
        }
    }
}

/// The addresses behind each line of the C, by the line's number.
fn lines_of(f: &FuncResult) -> BTreeMap<usize, &[u64]> {
    f.line_mappings.iter().map(|line| (line.line_number, line.addresses.as_slice())).collect()
}

/// The text of every instruction the flow of `f` decoded, by its address.
fn listing(prog: &ConsoleProgram, f: &FuncResult) -> BTreeMap<u64, String> {
    let mut rows = BTreeMap::new();
    let mut walk = |start: u64, end: Option<u64>, count: Option<usize>| {
        let window = Window { start, end, derived: false, mapped_end: None };
        for row in disasm::walk(prog, &window, count, false).rows {
            rows.entry(prog.output_code_offset(row.addr)).or_insert_with(|| row.text());
        }
    };
    let unit = prog.code_unit_bytes();
    for &(start, end) in &f.ranges {
        if let Ok(first) = prog.input_code_offset(start) {
            walk(first, Some(first + (end - start) * unit), None);
        }
    }
    // Code entered at two offsets decodes a second way, which the walk passes over.
    let behind = f.line_mappings.iter().flat_map(|line| &line.addresses);
    let missed: Vec<u64> = behind.copied().filter(|at| !rows.contains_key(at)).collect();
    let mut walk = |start: u64| {
        let window = Window { start, end: None, derived: false, mapped_end: None };
        for row in disasm::walk(prog, &window, Some(1), false).rows {
            rows.insert(prog.output_code_offset(row.addr), row.text());
        }
    };
    for at in missed {
        if let Ok(at) = prog.input_code_offset(at) {
            walk(at);
        }
    }
    rows
}

fn annotated(code: &str, behind: &BTreeMap<usize, &[u64]>, listing: &BTreeMap<u64, String>) -> String {
    let mut first: BTreeMap<u64, usize> = BTreeMap::new();
    for (&line, addresses) in behind {
        for &at in *addresses {
            first.entry(at).or_insert(line);
        }
    }
    let Some(top) = first.values().min().copied() else {
        return code.to_owned() + &closing(code, listing.len(), listing.len());
    };
    let mut above: BTreeMap<usize, Vec<(u64, bool)>> = BTreeMap::new();
    let mut line = top;
    for &at in listing.keys() {
        let own = first.get(&at).copied();
        line = own.unwrap_or(line);
        above.entry(line).or_default().push((at, own.is_some()));
    }
    let width = listing.keys().next_back().map_or(0, |at| format!("{at:x}").len());
    let mut out = String::with_capacity(code.len() + listing.len() * 48);
    for (index, text) in code.split_inclusive('\n').enumerate() {
        let number = index + 1;
        let (line, end) = text.strip_suffix('\n').map_or((text, ""), |line| (line, "\n"));
        let indent = &line[..line.len() - line.trim_start().len()];
        for (at, own) in above.get(&number).into_iter().flatten() {
            let mark = if *own { ' ' } else { '-' };
            let _ = writeln!(out, "{indent}// {at:width$x} {mark} {}", listing[at]);
        }
        out.push_str(line);
        let again = behind.get(&number).into_iter().flat_map(|at| at.iter()).filter(|at| first[*at] != number);
        for (nth, at) in again.enumerate() {
            let _ = write!(out, "{}{at:x}", if nth == 0 { "  // also " } else { ", " });
        }
        out.push_str(end);
    }
    let alone = listing.keys().filter(|at| !first.contains_key(at)).count();
    let last = closing(code, listing.len(), alone);
    out + &last
}

/// The last row: how many instructions there are.
fn closing(code: &str, all: usize, alone: usize) -> String {
    let start = if code.ends_with('\n') { "" } else { "\n" };
    let plural = if all == 1 { "" } else { "s" };
    format!("{start}// {all} instruction{plural}, {alone} without a line of C of their own")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(code: &str, behind: &[(usize, &[u64])], rows: &[(u64, &str)]) -> String {
        annotated(
            code,
            &behind.iter().copied().collect(),
            &rows.iter().map(|&(at, text)| (at, text.to_owned())).collect(),
        )
    }

    #[test]
    fn each_instruction_stands_once_and_none_is_left_out() {
        let code = "int f(int a)\n{\n  a += 1;\n  return a;\n}";
        let rows = [(0xfe, "push"), (0x100, "inc"), (0x101, "nop"), (0x102, "ret"), (0x103, "pop")];
        assert_eq!(
            text(code, &[(3, &[0x100]), (4, &[0x100, 0x102])], &rows),
            "int f(int a)\n{\n  //  fe - push\n  // 100   inc\n  // 101 - nop\n  a += 1;\n  // 102   ret\n  \
             // 103 - pop\n  return a;  // also 100\n}\n// 5 instructions, 3 without a line of C of their own"
        );
    }

    #[test]
    fn a_function_whose_c_maps_to_nothing_says_how_much_is_missing() {
        assert_eq!(
            text("void f(void)\n{\n}\n", &[], &[(0, "ret")]),
            "void f(void)\n{\n}\n// 1 instruction, 1 without a line of C of their own"
        );
    }
}

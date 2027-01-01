//! `raw-pcode --follow`: the lifts direct flow reaches from the start, grouped
//! into blocks with their successors, and every place the walk could not go on.
//!
//! Successors are read off each lift's own p-code by the rule the decompiler's
//! flow follows ([`successors`]), so a predicated instruction falls through and
//! calls return unless the caller supplies a checked site and target.
//! The walk stays inside one window: the caller's
//! `--bytes` or range, else the function extent (64 bytes outside any function).

use super::*;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

struct Edge {
    kind: &'static str,
    target: Option<u64>,
}

impl Edge {
    fn json(&self, region: &Region) -> Json {
        let target = self.target.map(|addr| region.address(addr));
        Json::Object(vec![
            ("kind".into(), Json::Str(self.kind.into())),
            (
                "target".into(),
                target.map_or(Json::Null, |t| Json::Number(t.to_string())),
            ),
            (
                "target_hex".into(),
                target.map_or(Json::Null, |t| Json::Str(format!("0x{t:x}"))),
            ),
        ])
    }

    fn text(&self, region: &Region) -> String {
        match self.target.map(|addr| region.address(addr)) {
            Some(t) => format!("{} 0x{t:x}", self.kind),
            None => self.kind.to_string(),
        }
    }
}

/// A place the walk could not go on: its reason, the lift's address, and the
/// target or error message that goes with it.
struct Issue {
    reason: &'static str,
    address: u64,
    target: Option<u64>,
    message: Option<String>,
}

impl Issue {
    fn at(reason: &'static str, address: u64) -> Self {
        Self {
            reason,
            address,
            target: None,
            message: None,
        }
    }

    fn json(&self, region: &Region) -> Json {
        let address = region.address(self.address);
        let target = self.target.map(|addr| region.address(addr));
        let mut members = vec![
            ("reason".into(), Json::Str(self.reason.into())),
            ("address".into(), Json::Number(address.to_string())),
            ("address_hex".into(), Json::Str(format!("0x{address:x}"))),
        ];
        match &self.message {
            Some(message) => members.push(("message".into(), Json::Str(message.clone()))),
            None => {
                members.push((
                    "target".into(),
                    target.map_or(Json::Null, |t| Json::Number(t.to_string())),
                ));
                members.push((
                    "target_hex".into(),
                    target.map_or(Json::Null, |t| Json::Str(format!("0x{t:x}"))),
                ));
            }
        }
        Json::Object(members)
    }

    fn text(&self, region: &Region) -> String {
        let address = region.address(self.address);
        match (&self.message, self.target.map(|addr| region.address(addr))) {
            (Some(message), _) => format!("{} at 0x{address:x}: {message}", self.reason),
            (None, Some(t)) => format!("{} at 0x{address:x} -> 0x{t:x}", self.reason),
            (None, None) => format!("{} at 0x{address:x}", self.reason),
        }
    }
}

struct Node {
    end: u64,
    row: String,
    edges: Vec<Edge>,
}

/// A contract applies only to a single direct CALL that ends the lift.
/// Conditional skips around it still have their own successor. Reject
/// competing transfers, even if one looks dead, rather than guessing.
fn direct_call(ops: &[RawPcodeOp], space: &str) -> Option<u64> {
    let (last, prefix) = ops.split_last()?;
    if last.opcode != "CALL" || prefix.iter().any(|op| {
        matches!(op.opcode, "CALL" | "CALLIND" | "BRANCH" | "BRANCHIND" | "RETURN")
    }) {
        return None;
    }
    let [dest] = last.inputs.as_slice() else { return None };
    (dest.space == space).then_some(dest.offset)
}

fn validate_call(
    prog: &ConsoleProgram, region: &Region, lift: &Lift, target: u64,
) -> Result<(), String> {
    let site = region.address(lift.addr);
    let contract = format!("--noreturn 0x{site:x} 0x{target:x}");
    let space = prog.arch().manage().get_default_code_space()
        .ok_or_else(|| format!("{contract}: no code space"))?;
    let dest = direct_call(&lift.ops, space.get_name())
        .ok_or_else(|| format!("{contract}: expected a single direct CALL ending the lift"))?;
    if target.checked_mul(region.word_size) != Some(dest) {
        return Err(format!("{contract}: call targets 0x{:x}", region.address(dest)));
    }
    // A load_fill probe can read padding left in the decoder's window.
    let address = Address::new(Rc::clone(space), dest);
    let loader = prog.arch().translate().loader_rc();
    let mapped = loader.borrow().mapped_bytes(&address, 1).unwrap_or_else(|| {
        // TE exposes its mapped sections as segments without a byte map.
        prog.segments().iter().any(|&(start, size, _)| dest >= start && dest - start < size)
    });
    if !mapped {
        return Err(format!("{contract}: destination is not mapped in this image"));
    }
    Ok(())
}

/// The successors of one lift, by the rule `FlowInfo::xrefControlFlow` applies
/// (`p2_lift/flow.rs`): a branch into the constant space is p-code-relative and
/// stays inside the lift, the ops after an unconditional transfer that no
/// internal branch skips past are dead, and the lift falls through unless its
/// last live op is a BRANCH, BRANCHIND or RETURN, or an internal branch runs to
/// its end. A predicated instruction (ARM `movle`, x86 `CMOVG`) that skips its
/// own body therefore names the next address twice, as a branch and as its
/// fall-through. `None` for a relative branch that lands outside the lift.
fn successors(ops: &[RawPcodeOp], next: u64, noreturn: bool) -> Option<Vec<Edge>> {
    let mut edges = Vec::new();
    let (mut deepest, mut to_end, mut last) = (0usize, false, None);
    for (i, op) in ops.iter().enumerate() {
        last = Some(op.opcode);
        match op.opcode {
            "BRANCH" | "CBRANCH" => {
                let dest = op.inputs.first()?;
                if dest.space == "const" {
                    let target = relative_target(i, dest)?;
                    match target.cmp(&ops.len()) {
                        std::cmp::Ordering::Less => deepest = deepest.max(target),
                        std::cmp::Ordering::Equal => to_end = true,
                        std::cmp::Ordering::Greater => return None,
                    }
                } else {
                    edges.push(Edge {
                        kind: "branch",
                        target: Some(dest.offset),
                    });
                }
                if op.opcode == "BRANCH" && i >= deepest {
                    break;
                }
            }
            "BRANCHIND" => {
                edges.push(Edge {
                    kind: "indirect",
                    target: None,
                });
                if i >= deepest {
                    break;
                }
            }
            "RETURN" if i >= deepest => break,
            _ => {}
        }
    }
    // A relative skip to the end bypasses even a no-return CALL.
    if to_end || (!noreturn && !matches!(last, Some("BRANCH" | "BRANCHIND" | "RETURN"))) {
        edges.push(Edge {
            kind: "fallthrough",
            target: Some(next),
        });
    }
    Some(edges)
}

/// The op index a p-code-relative branch at `index` lands on: SLEIGH stores the
/// distance in ops, masked to the varnode's size.
fn relative_target(index: usize, dest: &RawPcodeVarnode) -> Option<usize> {
    let bits = dest.size.clamp(1, 8) * 8;
    let distance = if bits == 64 {
        dest.offset as i64
    } else {
        let raw = dest.offset & ((1u64 << bits) - 1);
        if raw >> (bits - 1) == 1 {
            raw as i64 - (1i64 << bits)
        } else {
            raw as i64
        }
    };
    usize::try_from(index as i64 + distance).ok()
}

/// Walk direct flow from the start and render the blocks it reached.
pub(super) fn render(args: &DisArgs) -> Result<Output, String> {
    // A count limits work, not the window, so only a byte bound is the caller's.
    let bounded = args.bytes.is_some() || split_range(args.spec.trim()).is_some();
    with_target(args, bounded, |prog, args, region| walk(args, prog, region))
}

fn walk(args: &DisArgs, prog: &ConsoleProgram, mut region: Region) -> Result<Output, String> {
    require_mapped(args, prog, &region)?;
    let notes = data_notes(prog, &region);
    if region.end.is_none() {
        let extent = if args.raw_base.is_some() { 0 } else { prog.function_extent_at(region.start) };
        let span = if extent > 0 {
            extent
        } else {
            DEFAULT_WINDOW_BYTES
        };
        region.end = Some(region.start.saturating_add(span));
    }
    let end = region.stop().ok_or("cannot bound control-flow walk")?;
    let inside = |address: u64| address >= region.start && address < end;
    let limit = args.count.unwrap_or(DERIVED_INSTRUCTION_CAP);
    let mut queue = VecDeque::from([region.start]);
    let mut leaders = BTreeSet::from([region.start]);
    let mut nodes = BTreeMap::<u64, Node>::new();
    let mut issues = Vec::new();
    let mut widest = 0u64;
    let mut failed = BTreeSet::new();
    while let Some(addr) = queue.pop_front() {
        if nodes.contains_key(&addr) || failed.contains(&addr) || !inside(addr) {
            continue;
        }
        if nodes.len() >= limit {
            issues.push(Issue::at("instruction_limit", addr));
            break;
        }
        let lifted = match lift(prog, &region, addr, Some(end)) {
            Ok(lifted) => lifted,
            Err(message) => {
                issues.push(Issue {
                    message: Some(message),
                    ..Issue::at("decode_error", addr)
                });
                failed.insert(addr);
                continue;
            }
        };
        let next = lifted.end();
        let lowest = addr.saturating_sub(widest.saturating_sub(1));
        if nodes.range(lowest..next).any(|(_, node)| node.end > addr) {
            issues.push(Issue::at("overlapping_instruction", addr));
        }
        widest = widest.max(lifted.size);
        let site = region.address(addr);
        let contract = args.noreturn.get(&site);
        if let Some(&target) = contract {
            validate_call(prog, &region, &lifted, target)?;
            // A p-code-relative skip can still reach next. It begins a
            // separate block because the path taking the call ends here.
            leaders.insert(next);
        }
        let edges = successors(&lifted.ops, next, contract.is_some());
        if contract.is_some() && edges.is_none() {
            return Err(format!("--noreturn at 0x{site:x}: unsupported p-code flow"));
        }
        let edges = edges.unwrap_or_else(|| {
            issues.push(Issue::at("unsupported_pcode_flow", addr));
            vec![Edge {
                kind: "unresolved",
                target: None,
            }]
        });
        for edge in &edges {
            match edge.target {
                Some(target) if inside(target) => queue.push_back(target),
                Some(target) => issues.push(Issue {
                    target: Some(target),
                    ..Issue::at("out_of_range", addr)
                }),
                None if edge.kind == "indirect" => issues.push(Issue::at("indirect_branch", addr)),
                None => {}
            }
        }
        let row = if args.json {
            dumps_indent2(&lifted.json(&region))
        } else {
            lifted.text(&region)
        };
        nodes.insert(
            addr,
            Node {
                end: next,
                row,
                edges,
            },
        );
    }

    for &site in args.noreturn.keys() {
        if !site.checked_mul(region.word_size).is_some_and(|addr| nodes.contains_key(&addr)) {
            return Err(format!("--noreturn site 0x{site:x} was not reached and lifted in this walk"));
        }
    }
    let mut incoming = BTreeMap::<u64, usize>::new();
    for node in nodes.values() {
        for edge in &node.edges {
            if let Some(target) = edge.target.filter(|t| nodes.contains_key(t)) {
                *incoming.entry(target).or_default() += 1;
                if node.edges.len() != 1 || edge.kind != "fallthrough" || target != node.end {
                    leaders.insert(target);
                }
            }
        }
    }
    leaders.extend(
        incoming
            .iter()
            .filter_map(|(&addr, &n)| (n > 1).then_some(addr)),
    );

    let mut seen = BTreeSet::new();
    let (mut blocks, mut text) = (Vec::new(), String::new());
    for &start in nodes.keys() {
        if seen.contains(&start) {
            continue;
        }
        let (mut current, mut rows) = (start, Vec::new());
        let mut last: &[Edge] = &[];
        let address = region.address(start);
        if !args.json {
            text.push_str(&format!("block 0x{address:x}:\n"));
        }
        while let Some(node) = nodes.get(&current) {
            if !seen.insert(current) {
                break;
            }
            if args.json {
                rows.push(node.row.clone());
            } else {
                text.push_str(&node.row);
            }
            last = &node.edges;
            let [Edge {
                kind: "fallthrough",
                target: Some(next),
            }] = node.edges.as_slice()
            else {
                break;
            };
            if *next != node.end || leaders.contains(next) || !nodes.contains_key(next) {
                break;
            }
            current = *next;
        }
        if args.json {
            let members = vec![
                ("start".into(), Json::Number(address.to_string())),
                ("start_hex".into(), Json::Str(format!("0x{address:x}"))),
                (
                    "successors".into(),
                    Json::Array(last.iter().map(|edge| edge.json(&region)).collect()),
                ),
            ];
            blocks.push(object_with_rows(members, "instructions", &rows));
        } else {
            let edges: Vec<String> = last.iter().map(|edge| edge.text(&region)).collect();
            let edges = if edges.is_empty() {
                "none".to_string()
            } else {
                edges.join(", ")
            };
            text.push_str(&format!("  successors: {edges}\n"));
        }
    }

    let complete = issues.is_empty();
    let error = issues
        .iter()
        .find_map(|issue| issue.message.as_ref())
        .map(|first| {
            format!("{} instruction(s) in the walk did not lift; the first: {first}", failed.len())
        });
    let start = region.address(region.start);
    let range_end = region.end_address(end);
    let text = if args.json {
        let mut doc = vec![
            ("binary".into(), Json::Str(args.binary.clone())),
            ("kind".into(), Json::Str("flow".into())),
            ("target".into(), target_json(&region)),
            ("start".into(), Json::Number(start.to_string())),
            ("start_hex".into(), Json::Str(format!("0x{start:x}"))),
            ("range_end".into(), Json::Number(range_end.to_string())),
            ("range_end_hex".into(), Json::Str(format!("0x{range_end:x}"))),
            ("complete".into(), Json::Bool(complete)),
            (
                "instruction_count".into(),
                Json::Number(nodes.len().to_string()),
            ),
            (
                "notes".into(),
                Json::Array(
                    crate::funcdecl::json_notes(prog, &notes).into_iter().map(Json::Str).collect(),
                ),
            ),
            (
                "issues".into(),
                Json::Array(issues.iter().map(|issue| issue.json(&region)).collect()),
            ),
        ];
        if !args.noreturn.is_empty() {
            let assumptions = args.noreturn.iter().map(|(site, target)| {
                Json::Object(vec![
                    ("kind".into(), Json::Str("noreturn".into())),
                    ("site".into(), Json::Number(site.to_string())),
                    ("site_hex".into(), Json::Str(format!("0x{site:x}"))),
                    ("target".into(), Json::Number(target.to_string())),
                    ("target_hex".into(), Json::Str(format!("0x{target:x}"))),
                ])
            }).collect();
            doc.push(("assumptions".into(), Json::Array(assumptions)));
        }
        object_with_rows(doc, "blocks", &blocks) + "\n"
    } else {
        let plural = if nodes.len() == 1 {
            "instruction"
        } else {
            "instructions"
        };
        let mut out = format!(
            "# {} {plural} reached from {} (window 0x{start:x}..0x{range_end:x})\n",
            nodes.len(),
            label(&region),
        );
        for (site, target) in &args.noreturn {
            out.push_str(&format!("# assume noreturn 0x{site:x} -> 0x{target:x}\n"));
        }
        out.push_str(&text);
        if !complete {
            let issues: Vec<String> = issues.iter().map(|issue| issue.text(&region)).collect();
            out.push_str(&format!("# incomplete: {}\n", issues.join("; ")));
        }
        out
    };
    Ok(Output { text, notes, error })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn op(opcode: &'static str, inputs: &[(&str, u64, u32)]) -> RawPcodeOp {
        RawPcodeOp {
            opcode,
            output: None,
            inputs: inputs
                .iter()
                .map(|&(space, offset, size)| RawPcodeVarnode {
                    space: space.into(),
                    offset,
                    size,
                })
                .collect(),
        }
    }

    fn edges(ops: &[RawPcodeOp]) -> Vec<(&'static str, Option<u64>)> {
        successors(ops, 0x104, false)
            .unwrap()
            .iter()
            .map(|e| (e.kind, e.target))
            .collect()
    }

    #[test]
    fn noreturn_requires_one_terminal_call_and_preserves_internal_skips() {
        let call = || op("CALL", &[("ram", 0x300, 4)]);
        let ops = [op("CBRANCH", &[("const", 2, 4)]), call()];
        assert_eq!(direct_call(&ops, "ram"), Some(0x300));
        let bypass = successors(&ops, 0x104, true).unwrap();
        assert_eq!(bypass.len(), 1);
        assert_eq!(bypass[0].target, Some(0x104));
        assert_eq!(direct_call(&ops, "other"), None);
        assert_eq!(direct_call(&[call(), call()], "ram"), None);
        assert_eq!(direct_call(&[op("RETURN", &[]), call()], "ram"), None);
        assert_eq!(direct_call(&[call(), op("COPY", &[])], "ram"), None);
    }

    #[test]
    fn flow_is_read_the_way_the_decompiler_reads_it() {
        let predicated = [
            op("CBRANCH", &[("ram", 0x104, 4), ("unique", 0, 1)]),
            op("COPY", &[]),
        ];
        assert_eq!(
            edges(&predicated),
            [("branch", Some(0x104)), ("fallthrough", Some(0x104))]
        );
        let conditional_return = [op("CBRANCH", &[("ram", 0x104, 4)]), op("RETURN", &[])];
        assert_eq!(edges(&conditional_return), [("branch", Some(0x104))]);
        let jump = [op("BRANCH", &[("ram", 0x200, 4)])];
        assert_eq!(edges(&jump), [("branch", Some(0x200))]);
        let skip_to_end = [
            op("CBRANCH", &[("const", 2, 4)]),
            op("BRANCH", &[("ram", 0x200, 4)]),
        ];
        assert_eq!(
            edges(&skip_to_end),
            [("branch", Some(0x200)), ("fallthrough", Some(0x104))]
        );
        let internal = [
            op("CBRANCH", &[("const", 2, 4)]),
            op("RETURN", &[]),
            op("COPY", &[]),
        ];
        assert_eq!(edges(&internal), [("fallthrough", Some(0x104))]);
        let backward = [op("COPY", &[]), op("CBRANCH", &[("const", 0xffff_ffff, 4)])];
        assert_eq!(edges(&backward), [("fallthrough", Some(0x104))]);
        assert!(successors(&[op("BRANCH", &[("const", 5, 4)])], 0x104, false).is_none());
        assert_eq!(
            edges(&[op("BRANCHIND", &[("register", 0, 4)])]),
            [("indirect", None)]
        );
        assert_eq!(
            edges(&[op("CALL", &[("ram", 0x300, 4)])]),
            [("fallthrough", Some(0x104))]
        );
        assert_eq!(edges(&[]), [("fallthrough", Some(0x104))]);
    }
}

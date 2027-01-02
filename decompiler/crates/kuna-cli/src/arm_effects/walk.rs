use super::*;
use kuna_console::engine::{RawPcodeOp as Op, RawPcodeVarnode as Node};

#[derive(Clone, Default)]
struct State {
    // Register and instruction-local unique storage. Never reuse an
    // expression after even a partial write to its storage.
    values: BTreeMap<(bool, u64, u32), Origin>,
    steps: Vec<u64>,
    choices: Vec<bool>,
    links: std::collections::BTreeSet<i64>,
    events: Vec<slot::Event>,
    returned: bool,
    open: bool,
    escaped: bool,
}

impl State {
    // Capture only the evidence emitted while this path was active.
    // A fork inherits the prefix and never inherits its sibling's cuts.
    fn collect(&mut self, report: &Report, mark: (usize, usize)) {
        self.open |= report.unresolved[mark.0..].iter().any(|issue| {
            !issue.chain.is_empty()
                || !matches!(
                    issue.reason,
                    "unbalanced return SP" | "unverified return target"
                )
        });
        self.escaped |= report.escapes.len() > mark.1;
    }

    fn read(&self, v: &Node) -> Option<Origin> {
        match v.space.as_str() {
            "register" | "unique" => self
                .values
                .get(&(v.space == "register", v.offset, v.size))
                .copied(),
            _ => None,
        }
    }

    fn invalidate_link(&mut self, write: &Access) {
        if write.address.base == "sp" {
            let at = write.address.offset;
            self.links
                .retain(|&slot| slot + 4 <= at || slot >= at + i64::from(write.width));
        } else {
            // No disjointness proof for an incoming argument.
            self.links.clear();
        }
    }

    fn assign(&mut self, v: &Node, value: Option<Origin>) {
        let reg = v.space == "register";
        self.values.retain(|&(r, start, width), _| {
            r != reg
                || start.saturating_add(width as u64) <= v.offset
                || start >= v.offset.saturating_add(v.size as u64)
        });
        if let Some(value) = value.filter(|_| v.size == 4) {
            self.values.insert((reg, v.offset, v.size), value);
        }
    }
}

impl Walk<'_> {
    fn issue(&mut self, chain: &[Edge], site: u64, reason: &'static str, width: Option<u32>) {
        self.report.unresolved.push(Issue {
            chain: chain.to_vec(),
            site,
            site_hex: format!("{site:#x}"),
            reason,
            width,
        });
    }

    fn reg(&self, state: &State, name: &str) -> Option<Origin> {
        let (&at, _) = self.registers.iter().find(|(_, n)| **n == name)?;
        state.values.get(&(true, at, 4)).copied()
    }

    fn access(
        &mut self,
        state: &mut State,
        site: u64,
        chain: &[Edge],
        ops: &[Op],
        entry_sp: Origin,
    ) {
        let op = &ops[0];
        let store = op.opcode == "STORE";
        let node = if store {
            op.inputs.get(2)
        } else {
            op.output.as_ref()
        };
        let Some(node) = node else {
            return self.issue(chain, site, "missing operand", None);
        };
        let width = node.size;
        let at = state.read(&op.inputs[1]);
        let Some(address) = at.filter(|o| ARGS.contains(&o.base)) else {
            return self.issue(chain, site, "unbound address", Some(width));
        };
        if op.inputs[0].offset != self.memory || width == 0 || width > 16 {
            return self.issue(chain, site, "unsupported memory access", Some(width));
        }
        let region = if address.base == "sp" {
            if address.offset < 0 && address.offset + i64::from(width) > 0 {
                return self.issue(chain, site, "crosses stack boundary", Some(width));
            }
            if address.offset < 0 {
                "local_frame"
            } else {
                "incoming_stack"
            }
        } else {
            "argument"
        };
        let value = if store { state.read(node) } else { None };
        let register = if node.space == "register" && width == 4 {
            self.registers.get(&node.offset).copied()
        } else if !store
            && node.space == "unique"
            && width == 4
            && ops.iter().skip(1).any(|later| {
                later.opcode == "INT_AND"
                    && later.inputs.first() == Some(node)
                    && later
                        .inputs
                        .get(1)
                        .is_some_and(|v| v.space == "const" && v.offset == 0xffff_fffe)
                    && later.output.as_ref().is_some_and(|v| {
                        v.space == "register" && self.registers.get(&v.offset) == Some(&"pc")
                    })
            })
        {
            // LDR into PC loads a temporary, then separates the mode bit.
            Some("pc")
        } else {
            None
        };
        let access = Access {
            choices: state.choices.clone(),
            site,
            site_hex: format!("{site:#x}"),
            width,
            region,
            address,
            value,
            register,
            chain: chain.to_vec(),
        };
        if self.report.slot.is_some() && chain.is_empty() {
            state.events.push(if store {
                slot::Event::Save(self.report.observed_writes.len())
            } else {
                slot::Event::Load(self.report.reads.len())
            });
        }
        if store {
            let private =
                address.base == "sp" && address.offset + i64::from(width) <= entry_sp.offset;
            state.invalidate_link(&access);
            if private && width == 4 && value == Some(Origin::entry("lr")) {
                state.links.insert(address.offset);
            }
            if width >= 4 && region != "local_frame" {
                self.report.escapes.push(access.clone());
            }
            self.report.observed_writes.push(access);
        } else {
            self.report.reads.push(access);
        }
    }

    fn after_call(
        &self,
        state: &mut State,
        chain: &[Edge],
        site: u64,
        target: Option<u64>,
        first: usize,
    ) {
        if self.report.slot.is_some() && chain.is_empty() {
            let arguments = ARGS.into_iter().map(|r| (r, self.reg(state, r))).collect();
            state.events.push(slot::Event::Call(slot::Call {
                site,
                site_hex: format!("{site:#x}"),
                target_hex: target.map(|a| format!("{a:#x}")),
                target,
                arguments,
                writes: first..self.report.observed_writes.len(),
            }));
        }
        const SAVED: &[&str] = &["r4", "r5", "r6", "r7", "r8", "r10", "r11", "sp"];
        state.values.retain(|&(reg, off, _), _| {
            reg && self
                .registers
                .get(&off)
                .is_some_and(|name| SAVED.contains(name))
        });
    }

    fn transfer(
        &mut self,
        state: &State,
        site: u64,
        chain: &[Edge],
        target: u64,
        kind: &'static str,
    ) {
        let arguments: Bindings = ARGS.into_iter().map(|r| (r, self.reg(state, r))).collect();
        let mut child = chain.to_vec();
        child.push(Edge {
            site,
            site_hex: format!("{site:#x}"),
            kind,
            target,
            target_hex: format!("{target:#x}"),
            choices: state.choices.clone(),
            arguments: arguments.clone(),
        });
        self.visit(target, &arguments, &child);
    }

    pub(super) fn visit(&mut self, entry: u64, inputs: &Bindings, chain: &[Edge]) {
        if chain.len() > 3 || self.bodies >= 32 {
            return self.issue(chain, entry, "call budget", None);
        }
        self.bodies += 1;
        let end = match self.image.end(entry) {
            Ok(end) => end,
            Err(reason) => return self.issue(chain, entry, reason, None),
        };
        let Some(entry_sp) = inputs["sp"].filter(|o| o.base == "sp") else {
            return self.issue(chain, entry, "unbound call SP", None);
        };
        let mut initial = State::default();
        for (&offset, &name) in &self.registers {
            let value = inputs.get(name).copied().unwrap_or_else(|| {
                (name == "lr" || chain.is_empty() && name != "pc").then_some(Origin::entry(name))
            });
            // A link passed as data is not the child's own return address.
            if let Some(value) = value.filter(|v| v.base != "lr" || name == "lr") {
                initial.values.insert((true, offset, 4), value);
            }
        }
        let mut pending = vec![(entry, initial)];
        while let Some((mut pc, mut state)) = pending.pop() {
            let mut mark = (self.report.unresolved.len(), self.report.escapes.len());
            'path: loop {
                if self.steps >= 256 || state.steps.contains(&pc) {
                    self.issue(chain, pc, "loop or instruction budget", None);
                    break;
                }
                self.steps += 1;
                if pc < entry || pc >= end || !pc.is_multiple_of(4) {
                    self.issue(chain, pc, "outside function", None);
                    break;
                }
                let arch = self.program.arch();
                let Some(space) = arch.manage().get_default_code_space() else {
                    self.issue(chain, pc, "missing code space", None);
                    break;
                };
                let address = kuna_base::address::Address::new(space.clone(), pc);
                if arch.with_context_db(|db| db.get_variable_value(b"TMode", &address).ok())
                    != Some(0)
                {
                    self.issue(chain, pc, "non-A32 context", None);
                    break;
                }
                let Ok((4, ops)) = self.program.raw_pcode_at(pc) else {
                    self.issue(chain, pc, "A32 lift failed", None);
                    break;
                };
                if ops.len() > 64
                    || (ops.is_empty()
                        && !self
                            .program
                            .disassemble_at(pc)
                            .is_ok_and(|(_, mnemonic, _)| mnemonic.eq_ignore_ascii_case("nop")))
                {
                    self.issue(chain, pc, "unsupported lift", None);
                    break;
                }
                state.steps.push(pc);
                state.values.retain(|(reg, _, _), _| *reg);
                for (index, op) in ops.iter().enumerate() {
                    let src = &op.inputs;
                    let mut value = None;
                    if src.iter().enumerate().any(|(i, v)| {
                        !(matches!(v.space.as_str(), "const" | "register" | "unique")
                            || i == 0 && matches!(op.opcode, "CALL" | "BRANCH" | "CBRANCH"))
                    }) {
                        self.issue(chain, pc, "implicit memory input", None);
                        break 'path;
                    }
                    match op.opcode {
                        "LOAD" | "STORE" => {
                            self.access(&mut state, pc, chain, &ops[index..], entry_sp);
                            if op.opcode == "LOAD"
                                && op.output.as_ref().is_some_and(|v| v.size == 4)
                                && state.read(&src[1]).is_some_and(|a| {
                                    a.base == "sp" && state.links.contains(&a.offset)
                                })
                            {
                                value = Some(Origin::entry("lr"));
                            }
                        }
                        // A32 interworking clears bit zero before returning.
                        "INT_AND"
                            if src[1].space == "const"
                                && src[1].offset == 0xffff_fffe
                                && state.read(&src[0]) == Some(Origin::entry("lr")) =>
                        {
                            value = Some(Origin::entry("lr"));
                        }
                        "COPY" => value = state.read(&src[0]),
                        "INT_ADD" | "INT_SUB" if src[1].space == "const" && src[1].size == 4 => {
                            let delta = i64::from(src[1].offset as i32);
                            let delta = if op.opcode == "INT_ADD" {
                                delta
                            } else {
                                -delta
                            };
                            value = state.read(&src[0]).and_then(|o| o.shift(delta));
                        }
                        "CALLOTHER"
                            if src.first().is_some_and(|v| {
                                v.space == "const" && Some(v.offset) == self.mode_switch
                            }) && ops.last().is_some_and(|op| {
                                matches!(op.opcode, "RETURN" | "BRANCHIND" | "CALLIND")
                            }) && op.output.is_none() => {}
                        "CALLIND" => {
                            self.issue(chain, pc, "indirect call", None);
                            self.after_call(
                                &mut state,
                                chain,
                                pc,
                                None,
                                self.report.observed_writes.len(),
                            );
                        }
                        "BRANCHIND" if state.read(&src[0]) != Some(Origin::entry("lr")) => {
                            self.issue(chain, pc, "indirect branch", None);
                            break 'path;
                        }
                        "BRANCH" | "CBRANCH" | "CALL" if src[0].space == "ram" => {
                            let target = src[0].offset;
                            if op.opcode == "CBRANCH" {
                                if self.forks >= 32 {
                                    self.issue(chain, pc, "path budget", None);
                                    break 'path;
                                }
                                self.forks += 1;
                                state.collect(&self.report, mark);
                                mark = (self.report.unresolved.len(), self.report.escapes.len());
                                let mut taken = state.clone();
                                taken.choices.push(true);
                                state.choices.push(false);
                                // A non-final branch to next skips a predicated operation.
                                if (entry..end).contains(&target)
                                    || (target == pc + 4 && index + 1 < ops.len())
                                {
                                    pending.push((target, taken));
                                } else {
                                    self.tail(&mut taken, pc, chain, target, entry_sp);
                                    taken.collect(&self.report, mark);
                                    mark =
                                        (self.report.unresolved.len(), self.report.escapes.len());
                                    self.finish_path(entry, chain, taken);
                                }
                            } else if op.opcode == "CALL" {
                                if !self
                                    .program
                                    .disassemble_at(pc)
                                    .is_ok_and(|(_, mnemonic, _)| {
                                        mnemonic.starts_with("bl") && !mnemonic.starts_with("blx")
                                    })
                                {
                                    self.issue(chain, pc, "mode-changing call", None);
                                    break 'path;
                                }
                                let first = self.report.observed_writes.len();
                                let issues = self.report.unresolved.len();
                                self.transfer(&state, pc, chain, target, "call");
                                for write in &self.report.observed_writes[first..] {
                                    state.invalidate_link(write);
                                }
                                self.after_call(&mut state, chain, pc, Some(target), first);
                                // The ABI assumption cannot override a witnessed imbalance.
                                if self.report.unresolved[issues..].iter().any(|i| {
                                    matches!(
                                        i.reason,
                                        "unbalanced return SP" | "unbalanced tail SP"
                                    )
                                }) {
                                    state.values.retain(|&(reg, off, _), _| {
                                        !reg || self.registers.get(&off) != Some(&"sp")
                                    });
                                }
                            } else if (entry..end).contains(&target) {
                                pc = target;
                                continue 'path;
                            } else {
                                self.tail(&mut state, pc, chain, target, entry_sp);
                                break 'path;
                            }
                        }
                        "RETURN" | "BRANCHIND" => {
                            if state.read(&src[0]) != Some(Origin::entry("lr")) {
                                self.issue(chain, pc, "unverified return target", None);
                            }
                            state.returned = true;
                            if self.reg(&state, "sp") != Some(entry_sp) {
                                self.issue(chain, pc, "unbalanced return SP", None);
                            }
                            break 'path;
                        }
                        "INT_ADD" | "INT_SUB" | "INT_AND" | "INT_OR" | "INT_RIGHT" | "INT_LEFT"
                        | "INT_EQUAL" | "INT_NOTEQUAL" | "INT_LESSEQUAL" | "INT_SLESS"
                        | "INT_CARRY" | "INT_SCARRY" | "INT_SBORROW" | "SUBPIECE" | "BOOL_AND"
                        | "BOOL_OR" | "BOOL_NEGATE" | "INT_ZEXT" | "INT_SEXT" => {}
                        _ => {
                            self.issue(chain, pc, op.opcode, None);
                            break 'path;
                        }
                    }
                    if let Some(out) = &op.output {
                        if !matches!(out.space.as_str(), "register" | "unique") {
                            self.issue(chain, pc, "unsupported output", Some(out.size));
                            break 'path;
                        }
                        state.assign(out, value);
                    }
                }
                pc += 4;
            }
            state.collect(&self.report, mark);
            self.finish_path(entry, chain, state);
        }
    }

    fn tail(&mut self, state: &mut State, pc: u64, chain: &[Edge], target: u64, entry_sp: Origin) {
        if self.reg(state, "sp") != Some(entry_sp) {
            self.issue(chain, pc, "unbalanced tail SP", None);
        }
        if self.reg(state, "lr") != Some(Origin::entry("lr")) {
            self.issue(chain, pc, "unverified tail link", None);
        }
        let issues = self.report.unresolved.len();
        self.transfer(state, pc, chain, target, "tail");
        state.returned = self.report.unresolved.len() == issues;
    }

    fn finish_path(&mut self, entry: u64, chain: &[Edge], state: State) {
        if chain.is_empty() {
            if let Some(origin) = self.report.slot.as_ref().map(|slot| slot.origin) {
                let restored =
                    state.returned && self.reg(&state, "sp") == Some(Origin::entry("sp"));
                let mut proof = slot::explain(origin, &state.events, &self.report, restored);
                proof.include_cuts(state.open, state.escaped);
                self.report.slot.as_mut().unwrap().paths.push(proof);
            }
        }
        self.report.paths.push(Path {
            entry,
            entry_hex: format!("{entry:#x}"),
            final_sp: self.reg(&state, "sp"),
            choices: state.choices,
            chain: chain.to_vec(),

            steps: state
                .steps
                .into_iter()
                .map(|pc| format!("{pc:#x}"))
                .collect(),
        });
    }
}

use std::collections::BTreeMap;
use std::sync::OnceLock;

use kuna_num::opcodes::OpCode;

use super::super::kuna_residuerules::Expr as FirstFormula;
use super::expr::{BinOp, ExprId};
use super::Algebra;

pub(super) const MAX_MEMBERS: usize = 3;

#[derive(Clone, Copy, Debug)]
enum Form {
    Constant(bool),
    Member(usize),
    Not(u16),
    Bin(BinOp, u16, u16),
}

#[derive(Clone, Copy, Debug)]
struct Entry {
    form: Form,
    ops: u32,
    reads: u32,
}

pub(super) fn full_table(members: usize) -> u16 {
    ((1u32 << (1 << members)) - 1) as u16
}

fn table_of_member(members: usize, member: usize) -> u16 {
    (0..1u16 << members)
        .filter(|row| row >> member & 1 == 1)
        .fold(0, |table, row| table | 1 << row)
}

fn shortest_formulas(members: usize) -> Vec<Entry> {
    let full = full_table(members);
    let mut best: Vec<Option<Entry>> = vec![None; usize::from(full) + 1];
    let mut levels: Vec<Vec<(u16, u32)>> = vec![Vec::new()];
    let leaves = [(0, Form::Constant(false)), (full, Form::Constant(true))]
        .into_iter()
        .chain((0..members).map(|i| (table_of_member(members, i), Form::Member(i))));
    for (table, form) in leaves {
        let reads = u32::from(matches!(form, Form::Member(_)));
        best[usize::from(table)] = Some(Entry {
            form,
            ops: 0,
            reads,
        });
        levels[0].push((table, reads));
    }
    while best.iter().any(Option::is_none) {
        let ops = levels.len();
        let mut found: BTreeMap<u16, Entry> = BTreeMap::new();
        let mut offer = |table: u16, form: Form, reads: u32| {
            if best[usize::from(table)].is_some()
                || found.get(&table).is_some_and(|known| known.reads <= reads)
            {
                return;
            }
            let entry = Entry {
                form,
                ops: ops as u32,
                reads,
            };
            found.insert(table, entry);
        };
        for &(table, reads) in &levels[ops - 1] {
            offer(!table & full, Form::Not(table), reads);
        }
        for left in 0..ops {
            for &(a, first) in &levels[left] {
                for &(b, second) in &levels[ops - 1 - left] {
                    for op in [BinOp::And, BinOp::Or, BinOp::Xor] {
                        let table = op.apply(a.into(), b.into()) as u16;
                        offer(table, Form::Bin(op, a, b), first + second);
                    }
                }
            }
        }
        levels.push(found.iter().map(|(&table, e)| (table, e.reads)).collect());
        for (table, entry) in found {
            best[usize::from(table)] = Some(entry);
        }
    }
    best.into_iter().flatten().collect()
}

fn formula(members: usize, table: u16) -> Entry {
    static TABLES: [OnceLock<Vec<Entry>>; MAX_MEMBERS + 1] =
        [const { OnceLock::new() }; MAX_MEMBERS + 1];
    TABLES[members].get_or_init(|| shortest_formulas(members))[usize::from(table)]
}

pub(super) fn table_ops(members: usize, table: u16) -> u32 {
    formula(members, table).ops
}

pub(super) fn table_reads(members: usize, table: u16) -> u32 {
    formula(members, table).reads
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Spelling {
    FirstFound,
    FewestReads,
}

impl Algebra {
    pub(super) fn build_formula(
        &mut self,
        spelling: Spelling,
        table: u16,
        members: &[usize],
        atoms: &[ExprId],
    ) -> ExprId {
        match spelling {
            Spelling::FirstFound => {
                let formula = FirstFormula::from_form(members.len(), table, members);
                self.build_first_formula(&formula, atoms)
            }
            Spelling::FewestReads => self.build_shortest(table, members, atoms),
        }
    }

    fn build_shortest(&mut self, table: u16, members: &[usize], atoms: &[ExprId]) -> ExprId {
        match formula(members.len(), table).form {
            Form::Constant(ones) => self.arena.constant(if ones { u64::MAX } else { 0 }),
            Form::Member(i) => atoms[members[i]],
            Form::Not(a) => {
                let a = self.build_shortest(a, members, atoms);
                self.arena.not(a)
            }
            Form::Bin(op, a, b) => {
                let a = self.build_shortest(a, members, atoms);
                let b = self.build_shortest(b, members, atoms);
                self.arena.bin(op, a, b)
            }
        }
    }

    fn build_first_formula(&mut self, formula: &FirstFormula, atoms: &[ExprId]) -> ExprId {
        match formula {
            FirstFormula::Leaf(i) => atoms[*i],
            FirstFormula::Const(c) => self.arena.constant(*c),
            FirstFormula::Not(a) => {
                let a = self.build_first_formula(a, atoms);
                self.arena.not(a)
            }
            FirstFormula::Bin(op, a, b) => {
                let a = self.build_first_formula(a, atoms);
                let b = self.build_first_formula(b, atoms);
                let op = match op {
                    OpCode::CPUI_INT_AND => BinOp::And,
                    OpCode::CPUI_INT_XOR => BinOp::Xor,
                    _ => BinOp::Or,
                };
                self.arena.bin(op, a, b)
            }
        }
    }
}

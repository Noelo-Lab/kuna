use std::rc::Rc;

use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;
use kuna_sleigh::translate::UniqueLayout;

use super::kuna_body::{BodyFacts, RecoveredBody};
use super::kuna_deobf::{Deobfuscator, Engage};
use super::kuna_devirtualize::{abi_for, past_all_registers, ArchTarget};
use super::kuna_symemu::SymTarget;
use crate::architecture::Architecture;
use crate::funcdata::Funcdata;

mod bits;
mod facts;
mod layout;
mod walk;

use layout::Synthetic;
use walk::{Scratch, Walker};

pub const NAME: &str = "deflatten";

const SCRATCH_OFFSET: u64 = 0x4000;
const UNDEFINED_OFFSET: u64 = 0x10;
const ROWS_OFFSET: u64 = 0x1000;
const MAX_GROWTH: usize = 5;
const SMALL_FUNCTION: usize = 100;

pub struct Deflatten;

impl Deobfuscator for Deflatten {
    fn name(&self) -> &'static str {
        NAME
    }

    fn front(
        &self,
        arch: &mut Architecture,
        fd: &mut Funcdata,
        how: Engage,
    ) -> Option<RecoveredBody> {
        if how == Engage::Detect {
            return None;
        }
        let entry = fd.get_address().get_offset();
        let found = match arch.deobf_withdrawn.get(&entry) {
            Some(why) => Err(format!(
                "the rewritten function could not be decompiled ({why})"
            )),
            None => deflattened(arch, entry),
        };
        found
            .map_err(|why| {
                fd.warning_header(&format!("{NAME}: {why}; the function is shown as it is"));
            })
            .ok()
    }
}

fn evaluate(arch: &Architecture, opc: OpCode, out: u32, width: u32, inputs: &[u64]) -> Option<u64> {
    let behavior = arch.op_behavior(opc)?;
    let (out, width) = (out as i32, width as i32);
    match *inputs {
        [a] if behavior.is_unary() => behavior.evaluate_unary(out, width, a).ok(),
        [a, b] if !behavior.is_unary() => behavior.evaluate_binary(out, width, a, b).ok(),
        _ => None,
    }
}

fn deflattened(arch: &Architecture, entry: u64) -> Result<RecoveredBody, String> {
    let target = ArchTarget::new(arch, entry).ok_or("the program has no code space")?;
    let mut abi = abi_for(arch, &target).ok_or("only x86 and x86-64 code is supported")?;
    if arch.archid.ends_with(":golang") {
        let sp = abi.sp;
        abi.callee_saved.retain(|&(register, _)| register == sp);
    }
    let evaluate = |opc, out, width, inputs: &[u64]| evaluate(arch, opc, out, width, inputs);
    let spaces = arch.manage();
    let temporaries = spaces.get_unique_space().ok_or("no temporary space")?;
    let constants = spaces.get_constant_space().ok_or("no constant space")?;
    let translate = arch.translate();
    let injected = translate.get_unique_start(UniqueLayout::INJECT);
    let second_return = ["RDX", "EDX"]
        .iter()
        .find_map(|name| translate.probe_register_varnode(name.as_bytes()))
        .ok_or("no second return register")?;
    let flag = VarnodeData {
        space: Some(Rc::clone(temporaries)),
        offset: injected as u64 + SCRATCH_OFFSET,
        size: 1,
    };
    let scratch = Scratch {
        flag: flag.clone(),
        constants: Rc::clone(constants),
        code: target.code_space(),
        undefined: VarnodeData {
            offset: flag.offset + UNDEFINED_OFFSET,
            size: second_return.size,
            ..flag.clone()
        },
        rows: VarnodeData {
            offset: past_all_registers(arch) + ROWS_OFFSET,
            ..second_return.clone()
        },
        second_return,
    };
    let graph = Walker::new(&target, &abi, &evaluate, scratch, entry).run()?;
    if let Some(why) = graph.refusal() {
        return Err(why.into());
    }
    let states = graph.states;
    let synthetic = Synthetic {
        ram: target.code_space(),
        constants: Rc::clone(constants),
        flag,
        base: target.synthetic_base(layout::room(&graph)),
    };
    let instructions = graph.instructions();
    let blocks = layout::merged(graph);
    if blocks.len() > MAX_GROWTH * instructions + SMALL_FUNCTION {
        return Err("following each state apart would multiply the code".into());
    }
    let listing = |at| {
        target
            .lift(at)
            .map_or(String::new(), |insn| format!("{at:#x} {}", insn.asm))
    };
    let overlay = synthetic.overlay(entry, &blocks, listing);
    let header = vec![format!(
        "{NAME}: dispatcher removed ({states} states, {} instructions from {instructions})",
        blocks.len()
    )];
    Ok(RecoveredBody {
        by: NAME,
        overlay: Rc::new(overlay),
        facts: BodyFacts::default(),
        strings: Vec::new(),
        header,
        detail: Box::new(()),
    })
}

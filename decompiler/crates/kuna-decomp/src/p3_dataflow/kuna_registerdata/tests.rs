//! What a call does to a register declared as data, on hand-built IR:
//! `reg = 1; call; out = reg`, through one heritage pass.

use super::*;
use crate::context::{ArchContext, GlobalEntry, GlobalQuery, VarnodeId};
use crate::dtype::{type_metatype, Datatype};
use crate::fspec::{EffectRecord, ProtoModel};
use crate::heritage::Heritage;
use crate::kuna_body::{BodyPolicy, RecoveredBody};
use kuna_base::address::RangeList;
use kuna_base::partmap::PartMap;
use kuna_base::space::{addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, IopSpace, UniqueSpace};
use kuna_num::pcoderaw::VarnodeData;

const OFFSET: u64 = 0x20;
const DECLARED: uint4 = varnode_flags::persist | varnode_flags::addrtied | varnode_flags::mapped | varnode_flags::typelock;

/// Who says what the call does to the register.
#[derive(Default)]
struct Says {
    convention: Option<uint4>,
    callee: Option<uint4>,
    body_keeps: bool,
    body_kills: bool,
}

/// What the call was found to do.
#[derive(Debug, PartialEq)]
enum Found {
    /// Nothing stands between the assignment and the read after the call.
    Nothing,
    /// The callee sees the assignment and may change it.
    Unknown,
    /// The callee sees the assignment, which is still there after the call.
    ReadAndKept,
    /// The callee sees the assignment, and what is there after the call is its own.
    ReadAndKilled,
}

fn record(space: &Rc<AddrSpace>, offset: u64, size: u32, effect: uint4) -> EffectRecord {
    EffectRecord::from_varnode(VarnodeData { space: Some(space.clone()), offset, size }, effect)
}

/// `global` is the offset, size and flags of the global and whether the user declared it;
/// the code uses `OFFSET:used` of the space called `space`.
fn found(space: &str, global: (u64, int4, uint4, bool), used: int4, says: Says) -> Found {
    let mut manager = AddrSpaceManager::new();
    manager.insert_space(Rc::new(ConstantSpace::new())).unwrap();
    manager.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
    for (index, name) in [(2, "ram"), (3, "register"), (4, "io")] {
        let space = AddrSpace::new(spacetype::IPTR_PROCESSOR, name, false, 8, 1, index, addrspace_flags::hasphysical, 0, 0);
        manager.insert_space(Rc::new(space)).unwrap();
    }
    manager.insert_space(Rc::new(IopSpace::new(5))).unwrap();
    let ram = manager.get_space_by_name("ram").unwrap().clone();
    let space = manager.get_space_by_name(space).unwrap().clone();
    let (first, size, all_flags, user) = global;
    let entry = GlobalEntry {
        space_index: space.get_index(),
        first,
        last: first + size as u64 - 1,
        size,
        all_flags,
        addrtied: true,
        uselimit: RangeList::new(),
        symbol_name: "state".into(),
        symbol_offset: 0,
        symbol_type: Some(Rc::new(Datatype::new(size, type_metatype::TYPE_UINT))),
        scope_path: Vec::new(),
        is_function: false,
        func_inject_id: -1,
        func_no_return: false,
        func_extra_pop: None,
        symbol_id: 0,
    };
    let mut arch = ArchContext::new(manager);
    let declared = user.then_some((space.get_index(), first, first + size as u64 - 1)).into_iter().collect();
    let globals = GlobalQuery::new(vec![entry], RangeList::new(), PartMap::new(0)).with_declared_registers(declared);
    arch.global_query = Some(Rc::new(globals));
    let at = Address::new(ram, 0x1000);
    let mut fd = Funcdata::new("worker", "worker", Rc::new(arch), at.clone(), 0x1000_0000, 0x40).unwrap();
    let mut body = RecoveredBody::with_policy(BodyPolicy::default());
    body.facts.call_preserves.extend(says.body_keeps.then_some((OFFSET, 8)));
    body.facts.call_kills.extend(says.body_kills.then_some((OFFSET, 8)));
    fd.kuna_set_body(Some(Rc::new(body)));

    let root = fd.bblocks_ref().root.unwrap();
    let block = fd.bblocks_mut().new_block_basic(root);
    fd.bblocks_mut().calc_forward_dominator(root, &[block]);
    let register = Address::new(space.clone(), OFFSET);
    let append = |fd: &mut Funcdata, code: OpCode, input: VarnodeId| {
        let op = fd.new_op(1, at.clone());
        fd.op_set_opcode_code(op, code);
        fd.op_set_input(op, input, 0).unwrap();
        fd.op_insert_end(op, block);
        op
    };
    let one = fd.new_constant(used, 1);
    let write = append(&mut fd, OpCode::CPUI_COPY, one);
    let written = fd.new_varnode_out(used, &register, write).unwrap();
    let target = fd.new_constant(8, 0x2000);
    let call = append(&mut fd, OpCode::CPUI_CALL, target);
    let value = fd.new_varnode(used, &register, None);
    let read = append(&mut fd, OpCode::CPUI_COPY, value);
    fd.new_unique_out(used, read).unwrap();

    let mut model = ProtoModel::new(fd.get_arch().manage());
    model.build_param_list("standard").unwrap();
    model.input_mut().finish_decode();
    if let Some(effect) = says.convention {
        model.push_effect(record(&space, OFFSET, 8, effect));
    }
    let mut spec = FuncCallSpecs::new(call, Address::default());
    spec.proto_mut().set_internal(Rc::new(model), Rc::new(Datatype::new(0, type_metatype::TYPE_VOID)));
    if let Some(effect) = says.callee {
        spec.proto_mut().push_effect_override(record(&space, OFFSET, 8, effect));
    }
    fd.restore_call_specs(vec![spec]);

    let mut heritage = Heritage::new();
    heritage.build_info_list(&fd);
    heritage.heritage(&mut fd, None).unwrap();

    let input = |op: OpId| fd.obank().get(op).unwrap().get_in(0).unwrap();
    let after = input(read);
    if after == written {
        return Found::Nothing;
    }
    let definition = fd.vbank().get(after).unwrap().get_def().expect("the read after the call has a definition");
    let reads_assignment: Vec<OpId> = fd.vbank().get(written).unwrap().descend_iter().collect();
    assert_eq!(reads_assignment.len(), 1, "one operation at the call reads the assignment");
    let observer = fd.obank().get(reads_assignment[0]).unwrap();
    assert!(fd.vbank().get(observer.get_out().unwrap()).unwrap().is_addr_force());
    match (observer.code(), definition == reads_assignment[0]) {
        (OpCode::CPUI_INDIRECT, true) => Found::Unknown,
        (OpCode::CPUI_COPY, true) => Found::ReadAndKept,
        (OpCode::CPUI_COPY, false) => {
            assert!(fd.obank().get(definition).unwrap().is_indirect_creation());
            Found::ReadAndKilled
        }
        other => panic!("{other:?}"),
    }
}

const WHOLE: (u64, int4, uint4, bool) = (OFFSET, 8, DECLARED, true);

#[test]
fn a_declaration_overrides_only_what_the_convention_assumes() {
    let register = |says| found("register", WHOLE, 8, says);
    for convention in [None, Some(effect_type::UNAFFECTED), Some(effect_type::KILLEDBYCALL)] {
        assert_eq!(register(Says { convention, ..Says::default() }), Found::Unknown);
        assert_eq!(register(Says { convention, callee: Some(effect_type::UNAFFECTED), ..Says::default() }), Found::ReadAndKept);
        assert_eq!(register(Says { convention, callee: Some(effect_type::KILLEDBYCALL), ..Says::default() }), Found::ReadAndKilled);
        assert_eq!(register(Says { convention, body_keeps: true, ..Says::default() }), Found::ReadAndKept);
        assert_eq!(register(Says { convention, body_kills: true, ..Says::default() }), Found::ReadAndKilled);
    }
}

#[test]
fn only_a_range_wholly_inside_a_declared_register_is_shared() {
    let preserved = || Says { convention: Some(effect_type::UNAFFECTED), ..Says::default() };
    assert_eq!(found("register", WHOLE, 4, preserved()), Found::Unknown);
    // The declaration holds only the lower or only the upper half of what the code uses.
    assert_eq!(found("register", (OFFSET, 4, DECLARED, true), 8, preserved()), Found::Nothing);
    assert_eq!(found("register", (OFFSET + 4, 4, DECLARED, true), 8, preserved()), Found::Nothing);
    // Global with a type of its own, but not by the user; volatile; not a register.
    assert_eq!(found("register", (OFFSET, 8, DECLARED, false), 8, preserved()), Found::Nothing);
    assert_eq!(found("register", (OFFSET, 8, DECLARED | varnode_flags::volatil, true), 8, preserved()), Found::Nothing);
    assert_eq!(found("io", WHOLE, 8, preserved()), Found::Nothing);
}

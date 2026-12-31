use std::rc::Rc;

use kuna_base::address::{Address, RangeList};
use kuna_base::partmap::PartMap;
use kuna_base::space::{spacetype, AddrSpace};

use crate::dtype::{type_metatype, Datatype, DatatypeKind};

use super::{GlobalEntry, GlobalQuery, IndirectSlotType};

fn space(index: i32) -> Rc<AddrSpace> {
    Rc::new(AddrSpace::new(
        spacetype::IPTR_PROCESSOR,
        "space",
        false,
        8,
        1,
        index,
        0,
        0,
        0,
    ))
}

fn addr(space: &Rc<AddrSpace>, offset: u64) -> Address {
    Address::new(Rc::clone(space), offset)
}

fn entry(
    space: &Rc<AddrSpace>,
    first: u64,
    size: i32,
    flags: u32,
    name: &str,
    addrtied: bool,
    uselimit: RangeList,
) -> GlobalEntry {
    GlobalEntry {
        space_index: space.get_index(),
        first,
        last: first.wrapping_add(size as u64).wrapping_sub(1),
        size,
        all_flags: flags,
        addrtied,
        uselimit,
        symbol_name: name.to_string(),
        symbol_offset: 0,
        symbol_type: None,
        scope_path: Vec::new(),
        is_function: false,
        func_inject_id: -1,
        func_no_return: false,
        func_extra_pop: None,
        symbol_id: 0,
    }
}

fn query(entries: Vec<GlobalEntry>) -> GlobalQuery {
    GlobalQuery::new(entries, RangeList::new(), PartMap::new(0))
}

#[test]
fn global_symbol_name_snapshot_exposes_names_reserved_from_local_suffixes() {
    let ram = space(2);
    let globals = query(vec![
        entry(&ram, 0x1000, 4, 0, "value_1", true, RangeList::new()),
        entry(&ram, 0x2000, 1, 0, "callee_1", true, RangeList::new()),
    ]);
    assert_eq!(globals.symbol_names().collect::<Vec<_>>(), ["value_1", "callee_1"]);
}

#[test]
fn global_symbol_name_lookup_matches_the_snapshot_names() {
    let ram = space(1);
    let globals = query(vec![
        entry(&ram, 0x1000, 4, 0, "value_1", true, RangeList::new()),
        entry(&ram, 0x1004, 4, 4, "value_1", true, RangeList::new()),
        entry(&ram, 0x2000, 1, 0, "callee_1", true, RangeList::new()),
    ]);
    assert!(globals.has_symbol_name("value_1"));
    assert!(globals.has_symbol_name("callee_1"));
    assert!(!globals.has_symbol_name("value"));
    assert!(!globals.has_symbol_name("value_2"));
    assert!(!GlobalQuery::default().has_symbol_name("value_1"));
}

fn typed_entry(
    space: &Rc<AddrSpace>,
    first: u64,
    size: i32,
    name: &str,
    ty: Rc<Datatype>,
    is_function: bool,
) -> GlobalEntry {
    let mut result = entry(space, first, size, 0, name, true, RangeList::new());
    result.symbol_type = Some(ty);
    result.is_function = is_function;
    result
}

fn code_noproto() -> Rc<Datatype> {
    let mut ty = Datatype::new(1, type_metatype::TYPE_CODE);
    ty.kind = DatatypeKind::Code { proto: None };
    Rc::new(ty)
}

fn code_proto(proto: Rc<crate::fspec::FuncProto>) -> Rc<Datatype> {
    let mut ty = Datatype::new(1, type_metatype::TYPE_CODE);
    ty.kind = DatatypeKind::Code { proto: Some(proto) };
    Rc::new(ty)
}

fn ptr_to(ty: Rc<Datatype>) -> Rc<Datatype> {
    let mut ptr = Datatype::new(8, type_metatype::TYPE_PTR);
    ptr.kind = DatatypeKind::Pointer {
        ptrto: ty,
        spaceid: None,
        truncate: None,
        wordsize: 1,
    };
    Rc::new(ptr)
}

#[test]
fn indirect_slot_accepts_only_an_exact_function_or_prototyped_function_pointer() {
    let data = space(3);
    let at = addr(&data, 0x100);
    let usepoint = Address::new_invalid();

    let function = query(vec![typed_entry(
        &data,
        0x100,
        1,
        "target",
        code_noproto(),
        true,
    )]);
    assert!(matches!(
        function.indirect_slot_type(&at, 8, &usepoint),
        Some(IndirectSlotType::FunctionCode)
    ));
    for malformed_width in [4, 16] {
        assert!(matches!(
            function.indirect_slot_type(&at, malformed_width, &usepoint),
            Some(IndirectSlotType::Untyped)
        ));
    }

    let non_pointer = query(vec![typed_entry(
        &data,
        0x100,
        8,
        "scalar",
        Rc::new(Datatype::new(8, type_metatype::TYPE_INT)),
        false,
    )]);
    assert!(matches!(
        non_pointer.indirect_slot_type(&at, 8, &usepoint),
        Some(IndirectSlotType::Untyped)
    ));

    let pointer_to_data = query(vec![typed_entry(
        &data,
        0x100,
        8,
        "data_ptr",
        ptr_to(Rc::new(Datatype::new(4, type_metatype::TYPE_INT))),
        false,
    )]);
    assert!(matches!(
        pointer_to_data.indirect_slot_type(&at, 8, &usepoint),
        Some(IndirectSlotType::Untyped)
    ));

    let unprototyped_code_pointer = query(vec![typed_entry(
        &data,
        0x100,
        8,
        "code_ptr",
        ptr_to(code_noproto()),
        false,
    )]);
    assert!(matches!(
        unprototyped_code_pointer.indirect_slot_type(&at, 8, &usepoint),
        Some(IndirectSlotType::Untyped)
    ));

    let proto = Rc::new(crate::fspec::FuncProto::new());
    let function_pointer = query(vec![typed_entry(
        &data,
        0x100,
        8,
        "function_ptr",
        ptr_to(code_proto(Rc::clone(&proto))),
        false,
    )]);
    match function_pointer.indirect_slot_type(&at, 8, &usepoint) {
        Some(IndirectSlotType::Prototype(resolved)) => assert!(
            Rc::ptr_eq(&resolved, &proto),
            "the exact FuncProto, including its model, must survive classification"
        ),
        other => panic!("function pointer was not classified as callable: {other:?}"),
    }
    assert!(matches!(
        function_pointer.indirect_slot_type(&at, 4, &usepoint),
        Some(IndirectSlotType::Untyped)
    ));
}

#[test]
fn explicit_data_at_slot_shadows_loader_function_metadata() {
    let data = space(3);
    let at = addr(&data, 0x100);
    let query = query(vec![
        typed_entry(&data, 0x100, 1, "target", code_noproto(), true),
        typed_entry(
            &data,
            0x100,
            8,
            "operator_data",
            Rc::new(Datatype::new(8, type_metatype::TYPE_INT)),
            false,
        ),
    ]);

    assert!(matches!(
        query.indirect_slot_type(&at, 8, &Address::new_invalid()),
        Some(IndirectSlotType::Untyped)
    ));
}

#[test]
fn usepoint_limited_data_shadows_only_where_it_is_active() {
    let data = space(3);
    let code = space(4);
    let at = addr(&data, 0x100);
    let mut limited = typed_entry(
        &data,
        0x100,
        8,
        "local_view",
        Rc::new(Datatype::new(8, type_metatype::TYPE_INT)),
        false,
    );
    limited.addrtied = false;
    limited.uselimit.insert_range(Rc::clone(&code), 0x400, 0x4ff);
    let query = query(vec![
        typed_entry(&data, 0x100, 1, "target", code_noproto(), true),
        limited,
    ]);

    assert!(matches!(
        query.indirect_slot_type(&at, 8, &addr(&code, 0x440)),
        Some(IndirectSlotType::Untyped)
    ));
    assert!(matches!(
        query.indirect_slot_type(&at, 8, &addr(&code, 0x540)),
        Some(IndirectSlotType::FunctionCode)
    ));
}

#[test]
fn indirect_slot_does_not_reinterpret_an_interior_aggregate_address() {
    let data = space(3);
    let query = query(vec![typed_entry(
        &data,
        0x100,
        16,
        "aggregate",
        Rc::new(Datatype::new(16, type_metatype::TYPE_STRUCT)),
        false,
    )]);

    assert!(matches!(
        query.indirect_slot_type(&addr(&data, 0x108), 8, &Address::new_invalid()),
        Some(IndirectSlotType::Untyped)
    ));
    assert!(query
        .indirect_slot_type(&addr(&data, 0x200), 8, &Address::new_invalid())
        .is_none());
}

fn linear_container_flags(
    entries: &[GlobalEntry],
    address: &Address,
    size: i32,
    usepoint: &Address,
) -> Option<u32> {
    let space_index = address.get_space()?.get_index();
    let start = address.get_offset();
    let end = start.wrapping_add(size as u64).wrapping_sub(1);
    let mut best = None;
    let mut oldsize = -1;
    for candidate in entries {
        if candidate.space_index != space_index
            || candidate.first > start
            || candidate.last < end
        {
            continue;
        }
        if candidate.size >= oldsize && oldsize != -1 {
            continue;
        }
        let in_use = if candidate.addrtied {
            true
        } else if usepoint.is_invalid() {
            false
        } else {
            candidate.uselimit.in_range(usepoint, 1)
        };
        if in_use {
            best = Some(candidate.all_flags);
            if candidate.size == size {
                break;
            }
            oldsize = candidate.size;
        }
    }
    best
}

#[test]
fn groups_cross_space_entries_without_changing_within_space_order() {
    let space3 = space(3);
    let space9 = space(9);
    let query = query(vec![
        entry(
            &space9,
            0x100,
            4,
            0x91,
            "first-nine",
            true,
            RangeList::new(),
        ),
        entry(
            &space3,
            0x100,
            4,
            0x31,
            "only-three",
            true,
            RangeList::new(),
        ),
        entry(
            &space9,
            0x200,
            4,
            0x92,
            "second-nine",
            true,
            RangeList::new(),
        ),
    ]);

    let names: Vec<&str> = query
        .entries_for_space(9)
        .iter()
        .map(|entry| entry.symbol_name.as_str())
        .collect();
    assert_eq!(names, ["first-nine", "second-nine"]);
    assert!(query.entries_for_space(5).is_empty());
    assert_eq!(
        query.query_properties(&addr(&space3, 0x100), 4, &Address::new_invalid()),
        0x31
    );
    assert_eq!(
        query.query_properties(&addr(&space9, 0x100), 4, &Address::new_invalid()),
        0x91
    );
}

#[test]
fn equal_size_overlap_keeps_the_original_first_match() {
    let space3 = space(3);
    let space9 = space(9);
    let query = query(vec![
        entry(&space3, 0x100, 4, 0x31, "first", true, RangeList::new()),
        entry(
            &space9,
            0x100,
            4,
            0x91,
            "other-space",
            true,
            RangeList::new(),
        ),
        entry(&space3, 0x100, 4, 0x32, "second", true, RangeList::new()),
    ]);

    assert_eq!(
        query.query_properties(&addr(&space3, 0x100), 4, &Address::new_invalid()),
        0x31
    );
}

#[test]
fn in_use_filter_still_selects_the_smallest_active_entry() {
    let data = space(3);
    let code = space(4);
    let mut inactive = RangeList::new();
    inactive.insert_range(Rc::clone(&code), 0x400, 0x4ff);
    let mut active = RangeList::new();
    active.insert_range(Rc::clone(&code), 0x500, 0x5ff);
    let query = query(vec![
        entry(&data, 0x100, 16, 0x10, "outer", true, RangeList::new()),
        entry(&data, 0x100, 4, 0x20, "inactive", false, inactive),
        entry(&data, 0x100, 4, 0x30, "active", false, active),
    ]);

    assert_eq!(
        query.query_properties(&addr(&data, 0x100), 4, &addr(&code, 0x500)),
        0x30
    );
    assert_eq!(
        query.query_properties(&addr(&data, 0x100), 4, &Address::new_invalid()),
        0x10
    );
}

#[test]
fn interval_order_does_not_replace_original_order_for_equal_sizes() {
    let data = space(3);
    let query = query(vec![
        entry(&data, 0x108, 16, 0x11, "original-first", true, RangeList::new()),
        entry(&data, 0x100, 16, 0x22, "offset-first", true, RangeList::new()),
    ]);

    assert_eq!(
        query.find_container_flags(&addr(&data, 0x108), 8, &Address::new_invalid()),
        Some(0x11)
    );
}

#[test]
fn wrapped_end_preserves_exact_size_break_order() {
    let data = space(3);
    let exact = entry(
        &data,
        u64::MAX - 1,
        2,
        0x11,
        "exact",
        true,
        RangeList::new(),
    );
    let smaller = entry(&data, 0, 1, 0x22, "smaller", true, RangeList::new());
    let address = addr(&data, u64::MAX);

    let exact_first = query(vec![exact.clone(), smaller.clone()]);
    assert_eq!(
        exact_first.find_container_flags(&address, 2, &Address::new_invalid()),
        Some(0x11)
    );

    let smaller_first = query(vec![smaller, exact]);
    assert_eq!(
        smaller_first.find_container_flags(&address, 2, &Address::new_invalid()),
        Some(0x22)
    );
}

#[test]
fn interval_index_matches_linear_overlap_and_usepoint_semantics() {
    let data = space(3);
    let other_data = space(9);
    let code = space(4);

    let mut use_400 = RangeList::new();
    use_400.insert_range(Rc::clone(&code), 0x400, 0x4ff);
    let mut use_500 = RangeList::new();
    use_500.insert_range(Rc::clone(&code), 0x500, 0x5ff);

    let entries = vec![
        entry(&data, 0x108, 16, 0x11, "original-first", true, RangeList::new()),
        entry(
            &other_data,
            0x100,
            64,
            0x90,
            "other-space",
            true,
            RangeList::new(),
        ),
        entry(&data, 0x80, 192, 0x12, "outer", true, RangeList::new()),
        entry(&data, 0x100, 16, 0x13, "offset-first", true, RangeList::new()),
        entry(&data, 0x104, 12, 0x14, "limited-400", false, use_400),
        entry(&data, 0x104, 12, 0x15, "limited-500", false, use_500),
        entry(&data, 0x108, 4, 0x16, "exact", false, {
            let mut use_exact = RangeList::new();
            use_exact.insert_range(Rc::clone(&code), 0x520, 0x52f);
            use_exact
        }),
        entry(&data, 0x200, 8, 0x17, "disjoint", true, RangeList::new()),
        entry(
            &data,
            u64::MAX - 1,
            2,
            0x18,
            "tail-exact",
            true,
            RangeList::new(),
        ),
        entry(&data, 0, 1, 0x19, "wrapped-smaller", true, RangeList::new()),
    ];
    let query = query(entries.clone());
    let usepoints = [
        Address::new_invalid(),
        addr(&code, 0x450),
        addr(&code, 0x525),
        addr(&code, 0x580),
        addr(&code, 0x600),
    ];

    for offset in (0x70..=0x210).step_by(3) {
        for size in [1, 2, 4, 8, 12, 16, 24] {
            for usepoint in &usepoints {
                let address = addr(&data, offset);
                assert_eq!(
                    query.find_container_flags(&address, size, usepoint),
                    linear_container_flags(&entries, &address, size, usepoint),
                    "offset={offset:#x} size={size} usepoint={usepoint:?}"
                );
            }
        }
    }

    for offset in [u64::MAX - 4, u64::MAX - 3, u64::MAX - 2, u64::MAX - 1, u64::MAX] {
        for size in [1, 2, 3, 4, 8] {
            for usepoint in &usepoints {
                let address = addr(&data, offset);
                assert_eq!(
                    query.find_container_flags(&address, size, usepoint),
                    linear_container_flags(&entries, &address, size, usepoint),
                    "wrapped offset={offset:#x} size={size} usepoint={usepoint:?}"
                );
            }
        }
    }
}

#[test]
fn function_owner_counts_the_entries_lazyfuncs_left_as_names() {
    let ram = space(2);
    let function = |first| {
        let mut result = entry(&ram, first, 1, 0, "f", true, RangeList::new());
        result.is_function = true;
        result
    };
    let mut ctx = super::ArchContext::new(kuna_base::space::AddrSpaceManager::new());
    ctx.global_query = Some(Rc::new(query(vec![function(0x1000), function(0x1300)])));
    ctx.lazy_entry_starts = Rc::new(vec![0x1100, 0x1200]);
    let owner = ctx.function_owner(&addr(&ram, 0x1000)).expect("a global snapshot");
    assert_eq!(owner(0x0800), None);
    assert_eq!(owner(0x1010), Some(0x1000));
    assert_eq!(owner(0x1110), Some(0x1100));
    assert_eq!(owner(0x1210), Some(0x1200));
    assert_eq!(owner(0x1310), Some(0x1300));
}

struct Sections {
    space: Rc<AddrSpace>,
    sections: Vec<(u64, u64)>,
    at: std::cell::Cell<usize>,
}

impl kuna_sleigh::loadimage::LoadImage for Sections {
    fn get_file_name(&self) -> &str {
        "sections"
    }
    fn load_fill(&mut self, _ptr: &mut [u8], _addr: &Address) -> kuna_base::error::KunaResult<()> {
        Ok(())
    }
    fn get_arch_type(&self) -> Vec<u8> {
        Vec::new()
    }
    fn adjust_vma(&mut self, _adjust: i64) {}
    fn open_section_info(&self) {
        self.at.set(0);
    }
    fn get_next_section(&self, record: &mut kuna_sleigh::loadimage::LoadImageSection) -> bool {
        let Some(&(start, size)) = self.sections.get(self.at.get()) else { return false };
        record.address = addr(&self.space, start);
        record.size = size;
        self.at.set(self.at.get() + 1);
        self.at.get() < self.sections.len()
    }
}

#[test]
fn in_section_of_reads_the_section_that_holds_the_first_address() {
    let ram = space(2);
    let mut ctx = super::ArchContext::new(kuna_base::space::AddrSpaceManager::new());
    assert!(ctx.in_section_of(&addr(&ram, 0x1010), &addr(&ram, 0x9000)), "no image, no evidence");
    let image = Sections {
        space: Rc::clone(&ram),
        sections: vec![(0x1000, 0x1000), (0x8000, 0x2000)],
        at: std::cell::Cell::new(0),
    };
    ctx.loader = Some(Rc::new(std::cell::RefCell::new(Box::new(image))));
    assert!(ctx.in_section_of(&addr(&ram, 0x1010), &addr(&ram, 0x1ff0)));
    assert!(!ctx.in_section_of(&addr(&ram, 0x1010), &addr(&ram, 0x9000)));
    assert!(!ctx.in_section_of(&addr(&ram, 0x9000), &addr(&ram, 0x1010)));
    assert!(ctx.in_section_of(&addr(&ram, 0x4000), &addr(&ram, 0x9000)), "no section holds it");
    let data = space(3);
    assert!(!ctx.in_section_of(&addr(&ram, 0x1010), &addr(&data, 0x1010)));
    assert!(ctx.in_section_of(&addr(&data, 0x1010), &addr(&data, 0x9000)), "no DATA sections");
}

/// Memory below 0x10, from a loader that reports no coverage.
struct Uncharted;

impl kuna_sleigh::loadimage::LoadImage for Uncharted {
    fn get_file_name(&self) -> &str {
        "uncharted"
    }
    fn load_fill(&mut self, _ptr: &mut [u8], addr: &Address) -> kuna_base::error::KunaResult<()> {
        if addr.get_offset() < 0x10 { Ok(()) } else { Err(kuna_base::error::KunaError::data_unavail("hole")) }
    }
    fn get_arch_type(&self) -> Vec<u8> {
        Vec::new()
    }
    fn adjust_vma(&mut self, _adjust: i64) {}
}

#[test]
fn a_jump_target_needs_memory_where_a_value_needs_every_byte() {
    use kuna_sleigh::kuna_mappedimage::{MappedBytes, MappedLoadImage, MappedRegion};
    let (code, bank) = (space(2), space(3));
    let mut ctx = super::ArchContext::new(kuna_base::space::AddrSpaceManager::new());
    assert!(!ctx.is_mapped_target(&addr(&code, 0)), "no image");

    let map = MappedBytes::new(vec![
        MappedRegion::bytes(0x1000, [1, 2, 3]),
        MappedRegion::zero_filled(0x2000, 4).executable(true),
    ]);
    let mut image = MappedLoadImage::new("banks", map.unwrap());
    image.attach_to_space(Rc::clone(&code));
    let other = MappedBytes::new(vec![MappedRegion::bytes(0x3000, [4])]).unwrap();
    image.add_space(Rc::clone(&bank), std::sync::Arc::new(other)).unwrap();
    ctx.loader = Some(Rc::new(std::cell::RefCell::new(Box::new(image))));
    for (space, offset, mapped) in [
        (&code, 0x0fff, false),
        (&code, 0x1000, true),
        (&code, 0x1002, true), // an instruction can be one byte long
        (&code, 0x1003, false),
        (&code, 0x2000, true), // code can be copied here
        (&code, 0x2003, true),
        (&code, 0x2004, false),
        (&code, 0x3000, false), // the other bank's memory
        (&bank, 0x3000, true),
        (&bank, 0x1000, false),
    ] {
        assert_eq!(ctx.is_mapped_target(&addr(space, offset)), mapped, "{} {offset:#x}", space.get_index());
    }
    assert_eq!(ctx.get_load_image_value(&addr(&code, 0x1000), 3).unwrap(), 0x030201);
    for (offset, size) in [(0x1000, 4), (0x1002, 2), (0x2000, 1), (0x2000, 4), (0x3000, 1)] {
        assert!(ctx.get_load_image_value(&addr(&code, offset), size).is_err(), "{offset:#x}+{size}");
    }

    ctx.loader = Some(Rc::new(std::cell::RefCell::new(Box::new(Uncharted))));
    assert!(ctx.is_mapped_target(&addr(&code, 0xf)));
    assert!(!ctx.is_mapped_target(&addr(&code, 0x10)));
}

#[test]
fn exact_start_lookup_keeps_snapshot_order() {
    let space9 = space(9);
    let query = query(vec![
        entry(&space9, 0x200, 4, 0x1, "late-a", true, RangeList::new()),
        entry(&space9, 0x100, 8, 0x2, "early-a", true, RangeList::new()),
        entry(&space9, 0x200, 8, 0x3, "late-b", true, RangeList::new()),
        entry(&space9, 0x100, 4, 0x4, "early-b", true, RangeList::new()),
        entry(&space9, 0x200, 2, 0x5, "late-c", true, RangeList::new()),
    ]);
    let names = |start| -> Vec<&str> {
        query
            .entries_starting_at(9, start)
            .map(|entry| entry.symbol_name.as_str())
            .collect()
    };
    assert_eq!(names(0x200), ["late-a", "late-b", "late-c"]);
    assert_eq!(names(0x100), ["early-a", "early-b"]);
    assert!(names(0x180).is_empty());
    assert!(query.entries_starting_at(5, 0x100).next().is_none());
    let linear: Vec<&str> = query
        .entries_for_space(9)
        .iter()
        .filter(|entry| entry.first == 0x200)
        .map(|entry| entry.symbol_name.as_str())
        .collect();
    assert_eq!(names(0x200), linear);
}

//! Independent Carmel programs for the execution tests.
use std::{cell::RefCell, path::Path, rc::Rc};

use kuna_sleigh::{
    globalcontext::ContextInternal,
    kuna_contextscope::ContextSnapshot,
    kuna_mappedimage::{MappedBytes, MappedLoadImage, MappedRegion},
    loadimage::RawLoadImage,
    memstate::{MemoryPageOverlay, MemoryState},
    sleigh::Sleigh,
};

fn decoder() -> (Rc<Sleigh>, ContextSnapshot) {
    let mut sleigh = Sleigh::new(Box::new(RawLoadImage::new("data")), Box::new(ContextInternal::new()));
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../specs/Ghidra/Processors/Carmel/data/languages/carmel.sla");
    sleigh.initialize_from_sla(&std::fs::read(path).unwrap()).unwrap();
    let initial = sleigh.kuna_context_snapshot();
    (Rc::new(sleigh), initial)
}

pub(super) fn program(bytes: Vec<u8>, definitions: &[(u8, u128)]) -> Rc<Sleigh> {
    // Decode the language once per thread. Never retarget a live machine
    // or carry a repeat block's end into the next program.
    thread_local! {
        static DECODER: RefCell<(Rc<Sleigh>, ContextSnapshot)> = RefCell::new(decoder());
    }
    DECODER.with_borrow_mut(|(owner, initial)| {
        if Rc::get_mut(owner).is_none() {
            (*owner, *initial) = decoder();
        }
        let sleigh = Rc::get_mut(owner).unwrap();
        sleigh.kuna_restore_context(initial);
        let manager = sleigh.base().manager_rc();
        let code = Rc::clone(manager.get_space_by_name("CODE").unwrap());
        if definitions.is_empty() {
            let mut image = RawLoadImage::from_bytes("data", bytes);
            image.attach_to_space(code);
            sleigh.set_loader(Box::new(image));
        } else {
            let mut regions = Vec::with_capacity(1 + definitions.len());
            regions.push(MappedRegion::bytes(0, bytes));
            for &(index, definition) in definitions {
                let address = (0xe80000 + u64::from(index) * 4) * 3;
                regions.push(MappedRegion::bytes(address, definition.to_le_bytes()[..12].to_vec()));
            }
            let mut image = MappedLoadImage::new("issues", MappedBytes::new(regions).unwrap());
            image.attach_to_space(code);
            sleigh.set_loader(Box::new(image));
        }
        Rc::clone(owner)
    })
}

pub(super) fn memory(sleigh: &Rc<Sleigh>, spaces: &[&str]) -> MemoryState {
    let manager = sleigh.base().manager_rc();
    let mut memory = MemoryState::new(sleigh.clone());
    // Delay slots and nested blocks can fill a fixed-size table of temporaries.
    for name in spaces {
        let space = Rc::clone(manager.get_space_by_name(name).unwrap());
        memory.set_memory_bank(Rc::new(RefCell::new(MemoryPageOverlay::new(space, 8, 256, None))));
    }
    memory
}

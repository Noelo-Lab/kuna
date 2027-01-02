use std::hash::{Hash, Hasher};

use kuna_num::opcodes::OpCode::CPUI_SUBPIECE;

use super::extend::low_part_of_a_shift;
use super::stage::{Method, Rewrite};
use super::{frame_address, frame_distances_are_exact, is_tested_for_its_sign, is_vector_lane};
use super::{unmovable, Tree};
use crate::context::VarnodeId;
use crate::funcdata::Funcdata;
use crate::kuna_fasthash::FxHashMap;

const FEWEST_OPS: usize = 16;
const MAX_READERS: usize = 64;
const MAX_KEPT: usize = 1 << 20;

#[derive(Default)]
struct Folded(u64);

impl Hasher for Folded {
    fn write(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(8) {
            let mut word = [0; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            self.write_u64(u64::from_le_bytes(word));
        }
    }

    fn write_u64(&mut self, word: u64) {
        let mixed = u128::from(self.0 ^ word ^ 0x9e37_79b9_7f4a_7c15) * 0xd6e8_feb8_6659_fd93;
        self.0 = mixed as u64 ^ (mixed >> 64) as u64;
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

fn hash_value(data: &Funcdata, vn: VarnodeId, state: &mut Folded) -> Option<()> {
    let v = data.vbank().get(vn)?;
    if v.num_descend() > MAX_READERS {
        return None;
    }
    vn.hash(state);
    state.write_u64(v.get_nz_mask());
    let flags = [
        v.is_auto_live(),
        unmovable(data, vn),
        frame_address(data, vn),
        is_vector_lane(data, vn),
    ];
    let flags = flags
        .into_iter()
        .fold(0, |all, flag| all << 1 | u64::from(flag));
    state.write_u64(flags << 32 | v.get_size() as u64);
    if let Some(op) = v.get_def().and_then(|op| data.obank().get(op)) {
        state.write_u64((op.code() as u64) << 32 | op.num_input() as u64);
        if op.code() == CPUI_SUBPIECE {
            low_part_of_a_shift(data, vn, i32::MAX)
                .is_some()
                .hash(state);
        }
        for i in 0..op.num_input() {
            let read = op.get_in(i);
            read.hash(state);
            let read = read.and_then(|input| data.vbank().get(input));
            let code = read
                .and_then(|input| data.obank().get(input.get_def()?))
                .map(|op| op.code() as u64);
            state.write_u64(read.map_or(0, |input| input.get_nz_mask()));
            state.write_u64(code.unwrap_or(u64::MAX));
        }
    }
    for op in v.descend_iter() {
        let reader = data.obank().get(op)?;
        state.write_u64(reader.code() as u64);
        reader.get_out().hash(state);
        let written = reader.get_out().and_then(|out| data.vbank().get(out));
        state.write_u64(written.map_or(0, |out| out.get_size() as u64));
    }
    Some(())
}

fn state_of(data: &Funcdata, out: VarnodeId, read: &[VarnodeId]) -> Option<u64> {
    let mut state = Folded::default();
    let flags = [
        data.kuna_mba_rewrote,
        frame_distances_are_exact(data),
        is_tested_for_its_sign(data, out),
    ];
    flags.hash(&mut state);
    for &vn in read {
        hash_value(data, vn, &mut state)?;
    }
    Some(state.finish())
}

struct Rejected {
    read: Box<[VarnodeId]>,
    state: u64,
    work: usize,
}

#[derive(Default)]
pub(super) struct Unchanged {
    trees: FxHashMap<(VarnodeId, Method), Rejected>,
    kept: usize,
}

impl Unchanged {
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(super) fn work_of_a_rejected_tree(
        &self,
        data: &Funcdata,
        out: VarnodeId,
        method: Method,
    ) -> Option<usize> {
        let known = self.trees.get(&(out, method))?;
        (state_of(data, out, &known.read)? == known.state).then_some(known.work)
    }

    pub(super) fn reject(
        &mut self,
        data: &Funcdata,
        out: VarnodeId,
        tree: &Tree,
    ) -> Option<Rewrite> {
        if tree.expanded.len() < FEWEST_OPS || tree.reads_an_amount() {
            return None;
        }
        let read = tree.values_read();
        if let Some(state) = state_of(data, out, &read) {
            if self.kept + read.len() > MAX_KEPT {
                self.clear();
            }
            self.kept += read.len();
            let rejected = Rejected {
                read,
                state,
                work: tree.expanded.len() + 1,
            };
            let replaced = self.trees.insert((out, tree.algebra.method), rejected);
            self.kept -= replaced.map_or(0, |old| old.read.len());
        }
        None
    }
}

impl Tree {
    fn values_read(&self) -> Box<[VarnodeId]> {
        let mut read: Vec<VarnodeId> = self
            .exprs
            .keys()
            .copied()
            .chain(self.expanded.iter().copied())
            .chain(self.extensions.values_read())
            .chain(self.classes.values_read())
            .collect();
        read.sort_unstable();
        read.dedup();
        read.into_boxed_slice()
    }
}

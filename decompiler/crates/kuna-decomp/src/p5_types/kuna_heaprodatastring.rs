//! Heap-destination read-only block-copy recovery (kuna `heaprodatastring`).
//!
//! Recovers a read-only string literal copied into a heap buffer by a run of
//! wide, sometimes overlapping STOREs whose values are PIECE/SUBPIECE trees of
//! unaligned image bytes and compile-time immediates.  Byte-level provenance
//! proves which image/constant byte lands at each destination offset; the
//! rewrite reuses the constseq heap STORE machinery.  Normative prose:
//! `docs/spec/05-types.md` §5.6.
//!
//! Shipped default on (`option heaprodatastring on|off`); the 2026-12 sweep
//! evidence (675/675 datatests, +<3% timeit after the block-store cache,
//! GED-neutral over 12,838 decbench functions) supports the default flip.

use std::collections::BTreeMap;
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::error::{KunaError, KunaResult};
use kuna_base::space::spacetype;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::action::{ActionGroupList, Rule};
use crate::constseq::{recover_heap_rodata, ArraySequence, WriteNode};
use crate::context::{BlockId, OpId, VarnodeId};
use crate::dtype::TypeFactory;
use crate::funcdata::Funcdata;
use crate::varnode::varnode_flags;

const MAX_LEN: usize = ArraySequence::MAXIMUM_SEQUENCE_LENGTH as usize;
/// Max expression-tree depth for provenance recursion.
const PROV_DEPTH: u32 = 64;

pub struct RuleHeapRodataString {
    pub enabled: bool,
    group: String,
    /// Cached STORE-op set for the block currently being swept. The op *set*
    /// only changes on insert/destroy (tracked by `optree_epoch`); values are
    /// still re-read on every use, so in-place input edits stay visible.
    block_stores: Option<BlockStoreList>,
}

struct BlockStoreList {
    epoch: u64,
    block: BlockId,
    stores: Vec<OpId>,
}

impl RuleHeapRodataString {
    pub fn new(enabled: bool) -> Self {
        Self { enabled, group: "constsequence".to_string(), block_stores: None }
    }
}

impl Rule for RuleHeapRodataString {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_STORE]
    }

    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains(&self.group) {
            return None;
        }
        Some(Box::new(RuleHeapRodataString::new(self.enabled)))
    }

    fn reset(&mut self, _data: &mut Funcdata) {
        self.block_stores = None;
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        if !self.enabled && !data.get_arch().heap_rodata_string {
            return 0;
        }
        if attempt_recover(data, op, &mut self.block_stores).is_ok() {
            // The rewrite inserts/destroys ops; drop the cached op set.
            self.block_stores = None;
            1
        } else {
            0
        }
    }
}

// ---------------------------------------------------------------------------
// Destination address evaluation: anchor base pointer + constant byte offset.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct AddrEval {
    /// Terminal non-constant pointer varnode (the allocation CALL result etc.).
    base: Option<VarnodeId>,
    /// Accumulated constant byte offset from `base`.
    off: i128,
    /// The address is exactly `base + off` with no runtime-variable index.
    /// The rewrite builds `PTRADD(base, off)`, so a length/register index that
    /// was folded into `base` would otherwise be silently dropped and the copy
    /// relocated to the wrong slot.
    strict: bool,
}

fn const_vn(data: &Funcdata, vn: VarnodeId) -> Option<u64> {
    let v = data.vbank().get(vn)?;
    if v.is_constant() {
        Some(v.get_offset())
    } else {
        None
    }
}

/// Evaluate a pointer expression to `(base anchor, byte offset)`.  Handles the
/// AArch64 codegen forms PTRSUB (base + off), PTRADD (base + idx*scale),
/// INT_ADD/INT_SUB, COPY/CAST.  Anything else becomes the anchor itself.
///
/// `strict` is false whenever an additive/index operand is not a compile-time
/// constant: the caller must not rebuild the destination as `base + off`.
fn eval_addr(data: &Funcdata, vn: VarnodeId, depth: u32) -> AddrEval {
    let anchor = AddrEval { base: Some(vn), off: 0, strict: true };
    if depth == 0 {
        // Cannot prove the remaining chain is constant; refuse to claim strict.
        return AddrEval { strict: false, ..anchor };
    }
    let Some(v) = data.vbank().get(vn) else { return anchor };
    if v.is_constant() {
        return AddrEval { base: None, off: v.get_offset() as i128, strict: true };
    }
    if !v.is_written() {
        return anchor;
    }
    let Some(def) = v.get_def() else { return anchor };
    let Some(op) = data.obank().get(def) else { return anchor };
    let code = op.code();
    let in0 = op.get_in(0);
    match code {
        OpCode::CPUI_COPY | OpCode::CPUI_CAST => match in0 {
            Some(i) => eval_addr(data, i, depth - 1),
            None => anchor,
        },
        OpCode::CPUI_PTRSUB => {
            // PTRSUB is pointer-to-subobject: base + in1 (byte offset).
            let mut e = in0.map(|i| eval_addr(data, i, depth - 1)).unwrap_or(anchor);
            match op.get_in(1).and_then(|i| const_vn(data, i)) {
                Some(c) => e.off += c as i128,
                None => e.strict = false,
            }
            e
        }
        OpCode::CPUI_INT_ADD => {
            let mut e = in0.map(|i| eval_addr(data, i, depth - 1)).unwrap_or(anchor);
            match op.get_in(1).and_then(|i| const_vn(data, i)) {
                Some(c) => e.off += c as i128,
                None => {
                    // A runtime index cannot be represented as one base+const.
                    if let Some(i1) = op.get_in(1) {
                        let e1 = eval_addr(data, i1, depth - 1);
                        e.off += e1.off;
                        if e.base.is_none() {
                            e.base = e1.base;
                        }
                    }
                    e.strict = false;
                }
            }
            e
        }
        OpCode::CPUI_INT_SUB => {
            let mut e = in0.map(|i| eval_addr(data, i, depth - 1)).unwrap_or(anchor);
            match op.get_in(1).and_then(|i| const_vn(data, i)) {
                Some(c) => e.off -= c as i128,
                None => e.strict = false,
            }
            e
        }
        OpCode::CPUI_PTRADD => {
            let mut e = in0.map(|i| eval_addr(data, i, depth - 1)).unwrap_or(anchor);
            let idx = match op.get_in(1).and_then(|i| const_vn(data, i)) {
                Some(c) => c as i128,
                None => {
                    e.strict = false;
                    0
                }
            };
            let scale = op.get_in(2).and_then(|i| const_vn(data, i)).unwrap_or(1) as i128;
            e.off += idx * scale;
            e
        }
        _ => anchor,
    }
}

/// Resolve an address expression built from constants to an absolute offset.
/// An unwritten varnode does not resolve: a memory varnode used as an address
/// holds the pointer, so its own location is not the pointee.
fn resolve_addr_abs(data: &Funcdata, vn: VarnodeId, depth: u32) -> Option<u64> {
    let v = data.vbank().get(vn)?;
    if v.is_constant() {
        return Some(v.get_offset());
    }
    if !v.is_written() {
        return None;
    }
    if depth == 0 {
        return None;
    }
    let def = v.get_def()?;
    let op = data.obank().get(def)?;
    let in0 = op.get_in(0)?;
    match op.code() {
        OpCode::CPUI_COPY | OpCode::CPUI_CAST => resolve_addr_abs(data, in0, depth - 1),
        OpCode::CPUI_PTRSUB => {
            let a = resolve_addr_abs(data, in0, depth - 1)?;
            let c = op.get_in(1).and_then(|i| const_vn(data, i))?;
            Some(a.wrapping_add(c))
        }
        OpCode::CPUI_INT_ADD => {
            let a = resolve_addr_abs(data, in0, depth - 1)?;
            let c = op.get_in(1).and_then(|i| const_vn(data, i))?;
            Some(a.wrapping_add(c))
        }
        OpCode::CPUI_INT_SUB => {
            let a = resolve_addr_abs(data, in0, depth - 1)?;
            let c = op.get_in(1).and_then(|i| const_vn(data, i))?;
            Some(a.wrapping_sub(c))
        }
        OpCode::CPUI_PTRADD => {
            let a = resolve_addr_abs(data, in0, depth - 1)?;
            let idx = op.get_in(1).and_then(|i| const_vn(data, i)).unwrap_or(0);
            let scale = op.get_in(2).and_then(|i| const_vn(data, i)).unwrap_or(1);
            Some(a.wrapping_add(idx.wrapping_mul(scale)))
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Value provenance: flatten a stored value into one tag per byte, least
// significant byte first.  A STORE lays these out in memory order with
// [`mem_order`].
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Prov {
    /// Byte comes from image offset `u64` (read-only).
    Img(u64),
    /// Byte is a known immediate.
    Const(u8),
    /// Cannot trace this byte.
    Unknown,
}

/// The space the run is stored to: image bytes count only when read from it,
/// and its byte order maps value significance to addresses.
struct ImageSpace {
    index: int4,
    big_endian: bool,
}

impl ImageSpace {
    /// Image byte of significance `k` in a `size`-byte value read at `base`.
    fn img(&self, base: u64, size: usize, k: usize) -> Prov {
        Prov::Img(base + if self.big_endian { (size - 1 - k) as u64 } else { k as u64 })
    }
}

/// A STORE's value bytes (least significant first) in address order.
fn mem_order(mut prov: Vec<Prov>, sp: &ImageSpace) -> Vec<Prov> {
    if sp.big_endian {
        prov.reverse();
    }
    prov
}

fn is_processor_ro_vn(data: &Funcdata, vn: VarnodeId, sp: &ImageSpace) -> bool {
    let Some(v) = data.vbank().get(vn) else { return false };
    if !v.is_read_only() {
        return false;
    }
    v.get_addr()
        .get_space()
        .map(|s| s.get_type() == spacetype::IPTR_PROCESSOR && s.get_index() == sp.index)
        .unwrap_or(false)
}

fn const_bytes(data: &Funcdata, vn: VarnodeId, size: usize) -> Option<Vec<Prov>> {
    let v = data.vbank().get(vn)?;
    if !v.is_constant() || size > 8 {
        return None;
    }
    let val = v.get_offset();
    Some((0..size).map(|k| Prov::Const(((val >> (8 * k)) & 0xff) as u8)).collect())
}

fn flatten(data: &Funcdata, vn: VarnodeId, depth: u32, sp: &ImageSpace) -> Option<Vec<Prov>> {
    let v = data.vbank().get(vn)?;
    let size = v.get_size() as usize;
    if size == 0 || size > 64 {
        return None;
    }
    if v.is_constant() {
        return const_bytes(data, vn, size);
    }
    // A processor-space read-only varnode names the concrete image source even
    // when an INDIRECT heritage chain defines it (that chain can be dozens of
    // wrappers sharing one address); stop here instead of chasing it.
    if is_processor_ro_vn(data, vn, sp) {
        let base = v.get_offset();
        return Some((0..size).map(|k| sp.img(base, size, k)).collect());
    }
    if !v.is_written() {
        return Some(vec![Prov::Unknown; size]);
    }
    if depth == 0 {
        return Some(vec![Prov::Unknown; size]);
    }
    let def = v.get_def()?;
    let op = data.obank().get(def)?;
    let code = op.code();
    let ins: Vec<VarnodeId> = (0..op.num_input()).filter_map(|i| op.get_in(i)).collect();

    match code {
        OpCode::CPUI_COPY | OpCode::CPUI_CAST => {
            let i0 = *ins.first()?;
            let mut b = flatten(data, i0, depth - 1, sp)?;
            if b.len() >= size {
                b.truncate(size);
            } else {
                b.resize(size, Prov::Const(0));
            }
            Some(b)
        }
        // An INDIRECT's IOP (a call, or a STORE through a pointer) may have
        // changed the location, so its value before the IOP proves nothing; a
        // read-only source is already caught above.
        OpCode::CPUI_PIECE => {
            // in0 = high part, in1 = low part; least significant first = low ++ high.
            let hi = flatten(data, ins[0], depth - 1, sp)?;
            let lo = flatten(data, ins[1], depth - 1, sp)?;
            let mut out = lo;
            out.extend(hi);
            if out.len() != size {
                return None;
            }
            Some(out)
        }
        OpCode::CPUI_SUBPIECE => {
            let base = flatten(data, ins[0], depth - 1, sp)?;
            let byte_off = const_vn(data, ins[1]).unwrap_or(0) as usize;
            if byte_off + size > base.len() {
                return None;
            }
            Some(base[byte_off..byte_off + size].to_vec())
        }
        OpCode::CPUI_LOAD => {
            let same_space = op.get_in(0).and_then(|i| const_vn(data, i)) == Some(sp.index as u64);
            let addr = op.get_in(1).and_then(|a| resolve_addr_abs(data, a, 32));
            match addr {
                Some(addr) if same_space => Some((0..size).map(|k| sp.img(addr, size, k)).collect()),
                _ => Some(vec![Prov::Unknown; size]),
            }
        }
        OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT => {
            let i0 = *ins.first()?;
            let mut b = flatten(data, i0, depth - 1, sp)?;
            if b.len() >= size {
                b.truncate(size);
            } else {
                // Sign extension repeats the top bit, which only a known byte gives.
                let pad = match (code, b.last()) {
                    (OpCode::CPUI_INT_SEXT, Some(Prov::Const(c))) => Prov::Const(if c & 0x80 != 0 { 0xff } else { 0 }),
                    (OpCode::CPUI_INT_SEXT, _) => Prov::Unknown,
                    _ => Prov::Const(0),
                };
                b.resize(size, pad);
            }
            Some(b)
        }
        _ => Some(vec![Prov::Unknown; size]),
    }
}

// ---------------------------------------------------------------------------
// Per-run collection and rewrite.
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct StoreFact {
    op: OpId,
    order: u32,
    dst_off: i128,
    width: usize,
    prov: Vec<Prov>,
}

/// Validate `root` as a member of a heap STORE run copying one read-only
/// string, and replace the whole run with a `builtin_strncpy` CALLOTHER.
fn attempt_recover(
    data: &mut Funcdata,
    root: OpId,
    block_stores: &mut Option<BlockStoreList>,
) -> Result<(), &'static str> {
    let root_op = data.obank().get(root).ok_or("no-root-op")?;
    let block = root_op.get_parent().ok_or("no-block")?;
    let op_addr = root_op.get_addr().clone();
    let root_val = root_op.get_in(2).ok_or("no-value")?;
    let root_space_in = root_op.get_in(0).ok_or("no-space")?;
    let root_addr_in = root_op.get_in(1).ok_or("no-addr")?;

    // The STORE's destination address space (input 0 is the space id).
    let space_idx = const_vn(data, root_space_in).ok_or("no-space")?;
    let store_space = data
        .get_arch()
        .manage()
        .get_space(space_idx as int4)
        .cloned()
        .ok_or("no-space-obj")?;
    if store_space.get_type() != spacetype::IPTR_PROCESSOR {
        return Err("not-processor-space");
    }
    let sp = ImageSpace { index: store_space.get_index(), big_endian: store_space.is_big_endian() };
    let root_bytes = mem_order(flatten(data, root_val, PROV_DEPTH, &sp).ok_or("flatten-root")?, &sp);

    let (first_k, first_img) = root_bytes
        .iter()
        .enumerate()
        .find_map(|(k, p)| match p {
            Prov::Img(a) => Some((k, *a)),
            _ => None,
        })
        .ok_or("no-image-source")?;

    let root_eval = eval_addr(data, root_addr_in, 8);
    if !root_eval.strict {
        return Err("runtime-indexed-root-address");
    }
    let base = root_eval.base.ok_or("no-heap-base")?;
    let root_off = root_eval.off;
    let first_dst = root_off + first_k as i128;

    // A covering char-array symbol is the preferred anchor.  It is optional: a
    // split literal whose image prefix is not NUL-terminated (the tail is fused
    // into an immediate) has no typed container and is recovered from provenance.
    let src_addr = Address::new(Rc::clone(&store_space), first_img);
    let mut symbol: Option<(u64, usize)> = None;
    if let Some(container) = data.get_arch().query_container_global(&src_addr, 1, &op_addr) {
        if let Some(sym_type) = container.symbol_type.clone() {
            let char_arr = sym_type.get_metatype() == crate::dtype::type_metatype::TYPE_ARRAY
                && !sym_type.is_opaque_string()
                && sym_type
                    .get_array_base()
                    .map(|e| e.get_size() == 1 && e.is_char_print() && !e.is_opaque_string())
                    .unwrap_or(false);
            if char_arr {
                let str_addr = container.entry_addr.clone();
                if let (Some(ss), Some(srcs)) = (str_addr.get_space(), src_addr.get_space()) {
                    if Rc::ptr_eq(ss, srcs) {
                        symbol = Some((str_addr.get_offset(), sym_type.get_size() as usize));
                    }
                }
            }
        }
    }

    // Gather every same-block STORE anchored to the same heap base. The block's
    // STORE-op set is cached per optree epoch so the large block is scanned
    // once instead of once per image-bearing root (the witness has hundreds
    // of candidate stores in one ~23k-op block).
    let epoch = data.obank().optree_epoch();
    let stores: &[OpId] = match block_stores {
        Some(c) if c.block == block && c.epoch == epoch => c.stores.as_slice(),
        _ => {
            let mut list = Vec::new();
            for op in data.bb_ops(block) {
                if let Some(o) = data.obank().get(op) {
                    if o.code() == OpCode::CPUI_STORE {
                        list.push(op);
                    }
                }
            }
            *block_stores = Some(BlockStoreList { epoch, block, stores: list });
            block_stores.as_ref().unwrap().stores.as_slice()
        }
    };
    let mut facts: Vec<StoreFact> = Vec::new();
    for &op in stores {
        let Some(o) = data.obank().get(op) else { continue };
        if o.code() != OpCode::CPUI_STORE {
            continue;
        }
        // A STORE to another space cannot touch the run.
        if o.get_in(0).and_then(|i| const_vn(data, i)) != Some(space_idx) {
            continue;
        }
        let Some(addr_in) = o.get_in(1) else { continue };
        let e = eval_addr(data, addr_in, 8);
        if e.base != Some(base) {
            continue;
        }
        // A same-base write with a runtime index may alias the span at an
        // address the constant-offset rebuild cannot represent; decline.
        if !e.strict {
            return Err("runtime-indexed-store-address");
        }
        let Some(val_in) = o.get_in(2) else { continue };
        let width = data.vbank().get(val_in).map(|v| v.get_size() as usize).unwrap_or(0);
        let prov = flatten(data, val_in, PROV_DEPTH, &sp)
            .map(|p| mem_order(p, &sp))
            .unwrap_or_else(|| vec![Prov::Unknown; width]);
        let order = o.get_seq_num().get_order();
        facts.push(StoreFact { op, order, dst_off: e.off, width, prov });
    }

    // Destination-byte provenance map; a position may have several overlapping
    // writes, agreed later by actual byte value.
    let mut map: BTreeMap<i128, Vec<Prov>> = BTreeMap::new();
    for f in &facts {
        for (k, p) in f.prov.iter().enumerate() {
            map.entry(f.dst_off + k as i128).or_default().push(*p);
        }
    }

    // Resolve (image offset of string byte 0, destination offset of byte 0).
    let (str_off, dst_start): (u64, i128) = match symbol {
        Some((so, slen)) => {
            if first_img < so || first_img > so + slen as u64 {
                return Err("src-outside-symbol");
            }
            let ds = first_dst - (first_img - so) as i128;
            if ds < 0 {
                return Err("negative-dst-start");
            }
            (so, ds)
        }
        None => {
            let mut c: Option<i128> = None;
            let mut amin = u64::MAX;
            let mut p_at_min: i128 = 0;
            for f in &facts {
                for (k, p) in f.prov.iter().enumerate() {
                    if let Prov::Img(a) = p {
                        let ppos = f.dst_off + k as i128;
                        let cc = *a as i128 - ppos;
                        match c {
                            Some(x) if x != cc => return Err("inconsistent-lockstep"),
                            _ => c = Some(cc),
                        }
                        if *a < amin {
                            amin = *a;
                            p_at_min = ppos;
                        }
                    }
                }
            }
            c.ok_or("no-image-lockstep")?;
            (amin, p_at_min)
        }
    };

    // The source must be a data backing, not an executable/metadata segment.
    // A mis-traced heritage can land on the ELF header (the first R-X LOAD),
    // whose fields can read as a printable byte plus NUL (e.g. e_shentsize
    // 64 = '@'); a real string reference points at a non-executable section.
    if let Some(loader) = data.get_arch().loader.as_ref() {
        if let Some(flags) = loader.borrow().backing_segment_flags(str_off) {
            if flags & 1 != 0 {
                return Err("image-source-in-exec-segment");
            }
        }
    }

    // Walk the contiguous run to its NUL; mixed image/immediate bytes allowed.
    let mut out_bytes: Vec<u8> = Vec::new();
    let mut img_end: u64 = str_off;
    let mut pos = dst_start;
    let run_end: i128 = loop {
        if out_bytes.len() > MAX_LEN {
            return Err("run-too-long");
        }
        let entries = map.get(&pos).ok_or("gap-or-unknown-byte")?;
        if entries.is_empty() {
            return Err("gap-or-unknown-byte");
        }
        let j = (pos - dst_start) as u64;
        let mut byte: Option<u8> = None;
        for prov in entries {
            let b = match *prov {
                Prov::Img(a) => {
                    if a != str_off + j {
                        return Err("lockstep-mismatch");
                    }
                    img_end = img_end.max(a + 1);
                    let addr = Address::new(Rc::clone(&store_space), a);
                    let mut one = [0u8; 1];
                    data.get_arch()
                        .loader_fill(&mut one, &addr)
                        .map_err(|_| "read-image-byte")?;
                    one[0]
                }
                Prov::Const(c) => c,
                Prov::Unknown => return Err("unknown-byte"),
            };
            if let Some(prev) = byte {
                if prev != b {
                    return Err("overlap-byte-conflict");
                }
            }
            byte = Some(b);
        }
        let byte = byte.ok_or("gap-or-unknown-byte")?;
        if byte == 0 {
            out_bytes.push(0);
            break pos + 1;
        }
        if !(0x20..=0x7e).contains(&byte) {
            return Err("non-printable-byte");
        }
        out_bytes.push(byte);
        pos += 1;
    };
    // A one-character printable run is indistinguishable from scalar field
    // initialization (e.g. a control byte copied between termios fields); the
    // feature targets block-copied strings of at least two characters.
    if out_bytes.len() < 3 {
        return Err("run-too-short");
    }
    // Every image byte of the literal must be read-only: a writable array's
    // initial bytes are not what the copy reads at run time.
    let img_len = (img_end - str_off) as int4;
    if img_len > 0 {
        let img_addr = Address::new(Rc::clone(&store_space), str_off);
        if data.get_arch().query_global_properties(&img_addr, img_len, &op_addr) & varnode_flags::readonly == 0 {
            return Err("image-source-not-read-only");
        }
    }

    // Select the STOREs to tear down: every overlapping store must lie wholly
    // inside the span (a wider write crossing the boundary declines).
    let mut included: Vec<&StoreFact> = Vec::new();
    for f in &facts {
        let s = f.dst_off;
        let e = f.dst_off + f.width as i128;
        if s < run_end && e > dst_start {
            if s < dst_start || e > run_end {
                return Err("partial-store-overlap");
            }
            included.push(f);
        }
    }
    if included.len() < 2 {
        return Err("too-few-stores");
    }

    let mut ordered = included;
    ordered.sort_by_key(|f| f.order);
    for w in ordered.windows(2) {
        if !ArraySequence::interfere_between(data, w[0].op, w[1].op) {
            return Err("interference-between-stores");
        }
    }

    let types = data.get_arch().types_rc().ok_or("no-type-factory")?;
    let char_type = types.get_type_char(types.get_size_of_char()).ok().ok_or("no-char-type")?;
    let word_size = store_space.get_word_size();
    let ptr_size = types.get_size_of_pointer();
    let char_ptr_type = types
        .get_type_pointer(ptr_size, Rc::clone(&char_type), word_size)
        .ok()
        .ok_or("no-char-ptr-type")?;

    let move_ops: Vec<WriteNode> = ordered
        .iter()
        .map(|f| WriteNode::new((f.dst_off - dst_start) as u64, f.op, -1, f.order))
        .collect();
    let base_offset = dst_start as u64;

    if !recover_heap_rodata(
        data,
        char_type,
        char_ptr_type,
        root,
        block,
        store_space,
        base,
        base_offset,
        move_ops,
        out_bytes,
    ) {
        return Err("transform-rejected");
    }
    Ok(())
}

/// (kuna `heaprodatastring`) Toggle form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeapRodataStringForm {
    On,
    Off,
}

impl HeapRodataStringForm {
    pub fn heap_rodata_string(self) -> bool {
        matches!(self, HeapRodataStringForm::On)
    }
}

/// Parse `option heaprodatastring on|off`.
pub fn parse_heap_rodata_string_form(p1: &str) -> KunaResult<(HeapRodataStringForm, String)> {
    let val = crate::options::on_or_off(p1)
        .map_err(|_: KunaError| KunaError::parse("Must specify toggle value, on/off"))?;
    let form = if val { HeapRodataStringForm::On } else { HeapRodataStringForm::Off };
    let prop = if val { "on" } else { "off" };
    Ok((form, format!("Heap read-only string recovery turned {prop}")))
}

#[cfg(test)]
#[path = "kuna_heaprodatastring/tests.rs"]
mod tests;

//! (kuna `crtnames`) Decode each distinct x86 instruction of an image once.
//!
//! Fingerprinting a whole image needs every instruction's flow and operand mask.
//! Both follow from its bytes and, for a branch, its address, so a decode SLEIGH
//! certifies as reading nothing else answers for the same bytes anywhere. A
//! trailing 32-bit displacement or immediate is left out of the key where the
//! mask shows it is one operand's whole value, because almost every call, branch
//! and global access has its own.

use std::collections::HashMap;
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::AddrSpace;
use kuna_sleigh::loadimage::ImageBytes;
use kuna_sleigh::sleigh::Sleigh;

use crate::listing::classify::Classified;
use crate::listing::decode::decode_ops_certified;

use super::extent::{ExtentInsn, Step};
use super::hash::{InsnFingerprint, OpObject, OperandFingerprint};

/// The longest x86 instruction.
const LONGEST: usize = 15;
/// `fwait`, which is also the first byte of the waiting x87 instructions: the only
/// instruction whose bytes begin another's.
const FWAIT: u8 = 0x9b;

pub(super) struct InsnMemo<'a> {
    translate: &'a Sleigh,
    space: &'a Rc<AddrSpace>,
    image: &'a dyn ImageBytes,
    known: HashMap<u128, Known>,
    /// The key lengths in use, as bits, by first byte.
    lengths: [u16; 256],
    /// The one decode context the known instructions were read in.
    context: Option<Vec<u32>>,
}

struct Known {
    len: usize,
    flow: Classified,
    targets: Vec<Target>,
    dispatches: bool,
    computed: bool,
    stores: bool,
    tail: Tail,
    /// Without its addresses marked where the tail is a value of it.
    fingerprint: Rc<InsnFingerprint>,
}

/// Where a direct target lies.
#[derive(Clone, Copy)]
enum Target {
    /// Past the instruction by its last one or four bytes.
    Near(usize),
    Next,
    This,
}

/// What the last four bytes of an instruction are to its key and fingerprint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tail {
    /// Part of the key.
    Keyed,
    /// An address, which the fingerprint leaves out.
    Address,
    /// The value of this object of this operand.
    Scalar(usize, usize),
    /// That value less the address after the instruction (`lea` of a RIP-relative
    /// address).
    Relative(usize, usize),
}

impl<'a> InsnMemo<'a> {
    pub(super) fn new(translate: &'a Sleigh, space: &'a Rc<AddrSpace>, image: &'a dyn ImageBytes) -> Self {
        Self { translate, space, image, known: HashMap::new(), lengths: [0; 256], context: None }
    }

    /// Decode the instruction at `vma` for the extent walk.
    pub(super) fn step(&mut self, vma: u64) -> Option<Step> {
        let code = self.code(vma);
        if let Some(known) = self.find(vma, &code) {
            let mut flow = known.flow.clone();
            let next = vma.wrapping_add(known.len as u64);
            flow.fall_through = flow.fall_through.map(|_| next);
            flow.flows.extend(known.targets.iter().map(|target| self.locate(*target, vma, known.len, &code)));
            let (dispatches, computed, stores) = (known.dispatches, known.computed, known.stores);
            return Some(Step { len: known.len as u32, flow, dispatches, computed, stores });
        }
        let mut context = None;
        let (len, ops) = decode_ops_certified(self.translate, vma, self.space, self.image, &mut context).ok()?;
        let step = Step::new(&ops, vma, len, self.space);
        if let Some(context) = context {
            self.learn(vma, &code, &step, context);
        }
        Some(step)
    }

    /// The fingerprint of an instruction [`Self::step`] decoded.
    pub(super) fn fingerprint(&self, insn: &ExtentInsn) -> Option<Rc<InsnFingerprint>> {
        let code = self.code(insn.addr);
        let known = self.find(insn.addr, &code);
        let mut fingerprint = match known {
            Some(known) => {
                let value = i64::from(tail(&code, known.len));
                let (operand, object, value) = match known.tail {
                    Tail::Scalar(operand, object) => (operand, object, value),
                    Tail::Relative(operand, object) => {
                        (operand, object, value.wrapping_add_unsigned(insn.addr + known.len as u64))
                    }
                    _ if known.fingerprint.is_call == insn.is_call => return Some(Rc::clone(&known.fingerprint)),
                    _ => return Some(Rc::new(InsnFingerprint { is_call: insn.is_call, ..(*known.fingerprint).clone() })),
                };
                let mut fingerprint = InsnFingerprint::clone(&known.fingerprint);
                let at = known.len - 4;
                fingerprint.bytes[at..].copy_from_slice(&code[at..known.len]);
                if let OpObject::Scalar { signed, .. } = &mut fingerprint.operands[operand].objects[object] {
                    *signed = value;
                }
                self.mark(&mut fingerprint);
                fingerprint
            }
            None => {
                let mut fingerprint = self.decode(insn.addr, insn.len, insn.is_call)?;
                self.mark(&mut fingerprint);
                fingerprint
            }
        };
        fingerprint.is_call = insn.is_call;
        Some(Rc::new(fingerprint))
    }

    fn decode(&self, vma: u64, len: u32, is_call: bool) -> Option<InsnFingerprint> {
        let mask = self.translate.instruction_mask(&Address::new(Rc::clone(self.space), vma)).ok()?;
        Some(super::build::fingerprint_from_mask(vma, len, is_call, mask))
    }

    fn mark(&self, fingerprint: &mut InsnFingerprint) {
        super::mark_addresses(fingerprint, Some(self.image), self.space.get_addr_size());
    }

    /// The mapped bytes at `vma`, then zeros.
    fn code(&self, vma: u64) -> [u8; LONGEST] {
        let mut code = [0; LONGEST];
        self.image.fill_span(&mut code, vma);
        code
    }

    fn find(&self, vma: u64, code: &[u8; LONGEST]) -> Option<&Known> {
        let mut lengths = self.lengths[usize::from(code[0])];
        while lengths != 0 {
            let len = lengths.trailing_zeros() as usize;
            lengths &= lengths - 1;
            let known = self.known.get(&key(code, len)).filter(|known| match known.tail {
                Tail::Keyed => true,
                Tail::Address | Tail::Relative(..) => known.len <= LONGEST && tail(code, known.len) != 0,
                Tail::Scalar(..) => known.len <= LONGEST && tail(code, known.len) > 0,
            });
            if let Some(known) = known {
                let end = vma.checked_add(known.len as u64)?;
                let context = self.context.as_deref()?;
                let at = Address::new(Rc::clone(self.space), vma);
                let same = self.image.mapped_covers(vma, end)
                    && kuna_sleigh::translate::Translate::matches_decode_context(self.translate, &at, context);
                return same.then_some(known);
            }
        }
        None
    }

    fn learn(&mut self, vma: u64, code: &[u8; LONGEST], step: &Step, context: Vec<u32>) {
        let len = step.len as usize;
        if !(1..=LONGEST).contains(&len) || code[0] == FWAIT || code[1] == FWAIT {
            return;
        }
        if self.context.get_or_insert_with(|| context.clone()) != &context {
            return;
        }
        let next = vma.wrapping_add(len as u64);
        if step.flow.fall_through.is_some_and(|to| to != next) {
            return;
        }
        let targets = [Target::Near(4), Target::Near(1), Target::Next, Target::This];
        let targets = step.flow.flows.iter().map(|&to| {
            targets.into_iter().find(|&target| match target {
                Target::Near(width) if width >= len => false,
                _ => self.locate(target, vma, len, code) == to,
            })
        });
        let Some(targets) = targets.collect::<Option<Vec<_>>>() else { return };
        let Some(mut fingerprint) = self.decode(vma, step.len, step.flow.flow.is_call) else { return };
        let Some(tail) = tail_role(&fingerprint, code, len, next) else { return };
        if matches!(tail, Tail::Keyed | Tail::Address) {
            self.mark(&mut fingerprint);
        }
        let keyed = if tail == Tail::Keyed { len } else { len - 4 };
        self.lengths[usize::from(code[0])] |= 1 << keyed;
        let flow = Classified { flows: Vec::new(), ..step.flow.clone() };
        let fingerprint = Rc::new(fingerprint);
        let (dispatches, computed, stores) = (step.dispatches, step.computed, step.stores);
        let known = Known { len, flow, targets, dispatches, computed, stores, tail, fingerprint };
        self.known.insert(key(code, keyed), known);
    }

    fn locate(&self, target: Target, vma: u64, len: usize, code: &[u8; LONGEST]) -> u64 {
        let next = vma.wrapping_add(len as u64);
        let to = match target {
            Target::Near(1) => next.wrapping_add_signed(i64::from(code[len - 1] as i8)),
            Target::Near(_) => next.wrapping_add_signed(i64::from(tail(code, len))),
            Target::Next => next,
            Target::This => vma,
        };
        if self.space.get_addr_size() == 4 { to & 0xffff_ffff } else { to }
    }
}

/// The first `len` bytes of `code`, and `len`.
fn key(code: &[u8; LONGEST], len: usize) -> u128 {
    let mut bytes = [0; 16];
    bytes[..len].copy_from_slice(&code[..len]);
    bytes[LONGEST] = len as u8;
    u128::from_le_bytes(bytes)
}

/// The last four bytes of an instruction of `len` bytes; 0 if it is shorter.
fn tail(code: &[u8; LONGEST], len: usize) -> i32 {
    let Some(at) = len.checked_sub(4) else { return 0 };
    i32::from_le_bytes(std::array::from_fn(|i| code[at + i]))
}

/// What the last four bytes of the instruction before `next` are, or `None` for one
/// whose fingerprint depends on its address in another way. A zero is not told from
/// a form of its own (`call` to the next instruction is none), and a negative scalar
/// is not told from a zero-extended one, so those stay in the key.
fn tail_role(fingerprint: &InsnFingerprint, code: &[u8; LONGEST], len: usize, next: u64) -> Option<Tail> {
    let value = i64::from(tail(code, len));
    let moved = value.wrapping_add_unsigned(next);
    let holding = |operand: &OperandFingerprint, value: i64| -> Vec<usize> {
        let holds = |object: &OpObject| matches!(object, OpObject::Scalar { signed, .. } if *signed == value);
        (0..operand.objects.len()).filter(|&object| holds(&operand.objects[object])).collect()
    };
    let relative = len > 4 && fingerprint.operands.iter().any(|operand| !holding(operand, moved).is_empty());
    let keyed = (!relative).then_some(Tail::Keyed);
    if len < 5 || value == 0 || fingerprint.fixed_mask.iter().skip(len - 4).any(|&fixed| fixed != 0) {
        return keyed;
    }
    let claims = |mask: &[u8]| mask.iter().skip(len - 4).any(|&bits| bits != 0);
    let mut owners = fingerprint.operands.iter().enumerate().filter(|(_, operand)| claims(&operand.value_mask));
    let (Some((at, owner)), None) = (owners.next(), owners.next()) else { return keyed };
    if owner.value_mask.len() != len || owner.value_mask[len - 4..] != [0xff; 4] {
        return keyed;
    }
    let is_scalar = |object: &OpObject| matches!(object, OpObject::Scalar { .. });
    match (&holding(owner, value)[..], &holding(owner, moved)[..], owner.objects.contains(&OpObject::Address)) {
        ([], [object], false) => Some(Tail::Relative(at, *object)),
        ([object], [], false) if value > 0 && !relative => Some(Tail::Scalar(at, *object)),
        ([], [], true) if !relative && !owner.objects.iter().any(is_scalar) => Some(Tail::Address),
        _ => keyed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NEXT: u64 = 0x1_4000_1000;

    /// `bytes` ending in an operand of four bytes that resolves to `objects`.
    fn role(bytes: &[u8], objects: &[OpObject]) -> Option<Tail> {
        let mut code = [0; LONGEST];
        code[..bytes.len()].copy_from_slice(bytes);
        let mask = |on: u8, off: u8| (0..bytes.len()).map(|i| if i + 4 < bytes.len() { off } else { on }).collect();
        let fingerprint = InsnFingerprint {
            min_addr: 0,
            max_addr: 0,
            bytes: bytes.to_vec(),
            fixed_mask: mask(0, 0xff),
            is_call: false,
            operands: vec![OperandFingerprint { value_mask: mask(0xff, 0), objects: objects.to_vec() }],
        };
        tail_role(&fingerprint, &code, bytes.len(), NEXT)
    }

    fn scalar(signed: i64) -> OpObject {
        OpObject::Scalar { signed, whole_operand: true, is_address: false }
    }

    #[test]
    fn a_tail_leaves_the_key_only_as_one_whole_value() {
        let call = [0xe8, 0x10, 0, 0, 0xff];
        assert_eq!(role(&call, &[OpObject::Address]), Some(Tail::Address));
        let push = [0x68, 0x10, 0x20, 0x40, 0];
        assert_eq!(role(&push, &[scalar(0x40_2010)]), Some(Tail::Scalar(0, 0)));
        assert_eq!(role(&push, &[scalar(4), scalar(0x40_2010)]), Some(Tail::Scalar(0, 1)));
        assert_eq!(role(&push, &[scalar(0x40_2010), scalar(0x40_2010)]), Some(Tail::Keyed));
        assert_eq!(role(&push, &[scalar(7)]), Some(Tail::Keyed));
        assert_eq!(role(&[0xe8, 0, 0, 0, 0], &[OpObject::Address]), Some(Tail::Keyed));
        assert_eq!(role(&[0x68, 0, 0, 0, 0x80], &[scalar(-0x8000_0000)]), Some(Tail::Keyed));
        assert_eq!(role(&[0x50], &[OpObject::Register { offset: 0 }]), Some(Tail::Keyed));
    }

    #[test]
    fn an_address_dependent_value_is_rebuilt_or_not_kept() {
        let lea = [0x48, 0x8d, 0x05, 0x10, 0, 0, 0];
        assert_eq!(role(&lea, &[scalar(NEXT as i64 + 0x10)]), Some(Tail::Relative(0, 0)));
        assert_eq!(role(&[0x48, 0x8d, 0x05, 0, 0, 0, 0], &[scalar(NEXT as i64)]), None);
    }
}

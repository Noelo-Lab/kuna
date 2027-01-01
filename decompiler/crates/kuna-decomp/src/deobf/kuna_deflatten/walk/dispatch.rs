//! Skip proven misses in a forward run of stack comparisons. Keep the
//! selected CMP/JNZ (also the last one on a miss) to reproduce all flags.
use super::*;

const MIN_COMPARISONS: usize = 8;

#[derive(Default)]
pub(super) struct Chains(BTreeMap<u64, Chain>);

#[derive(PartialEq)]
struct Shape {
    base: Loc,
    offset: i64,
    width: u32,
    flags: BTreeSet<Loc>,
}

struct Comparison {
    shape: Shape,
    label: u64,
    branch: u64,
    miss: u64,
}

struct Chain {
    shape: Shape,
    first: BTreeMap<u64, u64>,
    last: u64,
    instructions: Vec<u64>,
}

impl Chains {
    pub(super) fn find(walk: &Walker<'_>) -> Self {
        let mut chains = Self::default();
        if walk.tests.len() < MIN_COMPARISONS
            || walk.states.is_empty()
            || walk.tracked.iter().any(|&loc| walk.is_flag(loc))
        {
            return chains;
        }
        let mut candidates = BTreeMap::new();
        for &(at, i) in &walk.tests {
            let Ok(insn) = walk.target.lift(at) else {
                continue;
            };
            let Some(op) = insn.ops.get(i) else { continue };
            if op.opc != CPUI_CBRANCH || op.ins.first().map(space_of) != Some(Space::Ram) {
                continue;
            }
            let start = op.ins[0].offset;
            if let Some(test) = comparison(walk, start) {
                candidates.insert(start, test);
            }
        }
        while let Some((start, test)) = candidates.pop_first() {
            let mut next = test.miss;
            let mut chain = Chain {
                shape: test.shape,
                first: BTreeMap::from([(test.label, start)]),
                last: start,
                instructions: vec![start, test.branch],
            };
            while candidates
                .get(&next)
                .is_some_and(|t| t.shape == chain.shape)
            {
                let t = candidates.remove(&next).unwrap();
                chain.first.entry(t.label).or_insert(next);
                chain.instructions.extend([next, t.branch]);
                chain.last = next;
                next = t.miss;
            }
            if chain.instructions.len() >= 2 * MIN_COMPARISONS {
                chains.0.insert(start, chain);
            }
        }
        chains
    }

    pub(super) fn prefix(&self, start: u64, to: u64) -> &[u64] {
        let sites = &self.0[&start].instructions;
        &sites[..sites.partition_point(|&at| at < to)]
    }

    pub(super) fn select(&self, walk: &Walker<'_>, start: u64, facts: &mut Facts) -> Option<u64> {
        let chain = self.0.get(&start)?;
        let Val::FrameAddress(base) = facts.read(chain.shape.base) else {
            return None;
        };
        let addr = walk.displaced(base, chain.shape.offset);
        let slot = walk.slot(facts, addr, chain.shape.width)?;
        if !walk.states.contains(&slot) {
            return None;
        }
        let Val::Const(label) = facts.read(slot) else {
            return None;
        };
        let to = chain.first.get(&label).copied().unwrap_or(chain.last);
        if to != start {
            facts.forget_atoms_in(self.prefix(start, to));
        }
        Some(to)
    }
}

fn comparison(walk: &Walker<'_>, start: u64) -> Option<Comparison> {
    let cmp = walk.target.lift(start).ok()?;
    let branch = start.checked_add(u64::from(cmp.len))?;
    if cmp.ops.len() > 32
        || branch <= start
        || !walk.tests.contains(&(branch, 1))
        || walk.target.is_function_entry(start)
        || walk.target.is_function_entry(branch)
    {
        return None;
    }
    let jnz = walk.target.lift(branch).ok()?;
    let [neg, jump] = jnz.ops.as_slice() else {
        return None;
    };
    let [zero] = neg.ins.as_slice() else {
        return None;
    };
    let [target, condition] = jump.ins.as_slice() else {
        return None;
    };
    if neg.opc != CPUI_BOOL_NEGATE
        || neg.out.as_ref()? != condition
        || zero.size != 1
        || condition.size != 1
        || space_of(condition) != Space::Unique
        || jump.opc != CPUI_CBRANCH
        || jump.out.is_some()
        || space_of(target) != Space::Ram
        || target.offset <= branch
    {
        return None;
    }

    let [add, load, copy, ..] = cmp.ops.as_slice() else {
        return None;
    };
    let [base, offset] = add.ins.as_slice() else {
        return None;
    };
    let [space, ptr] = load.ins.as_slice() else {
        return None;
    };
    let [loaded] = copy.ins.as_slice() else {
        return None;
    };
    let value = copy.out.as_ref()?;
    let width = value.size;
    if add.opc != CPUI_INT_ADD
        || space_of(base) != Space::Register
        || base.size != u32::from(walk.abi.ptr_size)
        || base.size != ptr.size
        || offset.size != ptr.size
        || space_of(offset) != Space::Const
        || load.opc != CPUI_LOAD
        || space_of(space) != Space::Const
        || add.out.as_ref()? != ptr
        || copy.opc != CPUI_COPY
        || load.out.as_ref()? != loaded
        || loaded.size != width
        || !(1..=8).contains(&width)
        || [ptr, loaded, value]
            .iter()
            .any(|vn| space_of(vn) != Space::Unique)
    {
        return None;
    }
    let base = walk.location(base)?;
    let mut flags = BTreeSet::new();
    let mut temps = Vec::<Loc>::new();
    let mut diff = None;
    let mut label = None;
    // Every input after the address calculation is local to this CMP.
    // Reject partial writes, other memory operations and live register effects.
    for (i, op) in cmp.ops.iter().enumerate() {
        let at = (start, i);
        if walk.counters.contains(&at) || walk.forks.contains(&at) {
            return None;
        }
        let out = op.out.as_ref()?;
        let loc = walk.location(out)?;
        if i >= 3 {
            if !matches!(
                op.opc,
                CPUI_INT_LESS
                    | CPUI_INT_SBORROW
                    | CPUI_INT_SUB
                    | CPUI_INT_SLESS
                    | CPUI_INT_EQUAL
                    | CPUI_INT_AND
                    | CPUI_POPCOUNT
            ) {
                return None;
            }
            for vn in &op.ins {
                if space_of(vn) != Space::Const && !temps.contains(&walk.location(vn)?) {
                    return None;
                }
            }
            if op.opc == CPUI_INT_SUB && loc.place == Place::Temporary {
                let [lhs, rhs] = op.ins.as_slice() else {
                    return None;
                };
                if lhs != value
                    || space_of(rhs) != Space::Const
                    || rhs.size != width
                    || out.size != width
                    || diff.is_some()
                {
                    return None;
                }
                diff = Some((out, rhs.offset & calc_mask(width as i32)));
            }
            if out == zero {
                let [lhs, rhs] = op.ins.as_slice() else {
                    return None;
                };
                let (sub, c) = diff?;
                if op.opc != CPUI_INT_EQUAL
                    || lhs != sub
                    || space_of(rhs) != Space::Const
                    || rhs.size != width
                    || rhs.offset != 0
                {
                    return None;
                }
                label = Some(c);
            }
        }
        match loc.place {
            Place::Temporary if !temps.iter().any(|t| t.overlaps(loc)) => temps.push(loc),
            Place::Register
                if walk.is_flag(loc)
                    && loc.size == 1
                    && !loc.overlaps(base)
                    && !walk.is_second_return(out)
                    && !loc.overlaps(walk.first_return())
                    && flags.insert(loc) => {}
            _ => return None,
        }
    }
    if !flags.contains(&walk.location(zero)?)
        || walk.counters.contains(&(branch, 0))
        || walk.forks.contains(&(branch, 0))
    {
        return None;
    }
    Some(Comparison {
        shape: Shape {
            base,
            offset: offset.offset as i64,
            width,
            flags,
        },
        label: label?,
        branch,
        miss: target.offset,
    })
}

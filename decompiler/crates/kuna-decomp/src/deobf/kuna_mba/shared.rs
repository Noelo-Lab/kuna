use std::collections::{BTreeMap, BTreeSet, VecDeque};

use super::expr::{ExprId, Node};
use super::normal::MAX_ATOMS;
use super::Algebra;

impl Algebra {
    fn uncomplemented(&self, e: ExprId) -> ExprId {
        match self.arena.node(e) {
            Node::Not(a) => a,
            _ => e,
        }
    }

    pub(super) fn shared_values(&self, root: ExprId, horizon: u32) -> Vec<ExprId> {
        let mut depths = BTreeMap::from([(root, 0)]);
        let mut reads: BTreeMap<ExprId, u32> = BTreeMap::new();
        let mut queue = VecDeque::from([(root, 0)]);
        while let Some((e, depth)) = queue.pop_front() {
            if depth == horizon {
                continue;
            }
            let complements = matches!(self.arena.node(e), Node::Not(_));
            for child in self.arena.children(e) {
                if !complements {
                    *reads.entry(self.uncomplemented(child)).or_default() += 1;
                }
                depths.entry(child).or_insert_with(|| {
                    queue.push_back((child, depth + 1));
                    depth + 1
                });
            }
        }
        let mut shared = Vec::new();
        let mut seen = BTreeSet::new();
        let mut pending = vec![root];
        while let Some(e) = pending.pop() {
            if !seen.insert(e) || depths[&e] >= horizon {
                continue;
            }
            match self.arena.node(e) {
                Node::Bin(..) if reads.get(&e).is_some_and(|&n| n > 1) => shared.push(e),
                _ => pending.extend(self.arena.children(e)),
            }
        }
        if shared.len() > MAX_ATOMS {
            shared.clear();
        }
        shared
    }
}

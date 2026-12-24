//! Bounded control-flow evaluation and byte proofs at uncertain joins.

use super::*;
use crate::kuna_regiongraph::{
    kuna_immediate_dominators, KunaNodeId, KunaNodePool, KunaRegionGraph, NodeKind,
};

const MAX_FORK_DEPTH: usize = 16;

struct EvalBlock {
    ops: Vec<OpId>,
    successors: Vec<usize>,
}

struct EvalFlow {
    blocks: Vec<EvalBlock>,
    postdominators: Option<Vec<Option<usize>>>,
}

impl EvalFlow {
    fn new(fd: &Funcdata) -> Self {
        let ids: Vec<_> = (0..fd.bblocks_get_size())
            .map(|i| fd.bblocks_get_block(i))
            .collect();
        let indices: BTreeMap<_, _> = ids.iter().enumerate().map(|(i, &id)| (id, i)).collect();
        let blocks = ids.iter().map(|&id| {
            let mut ops = Vec::with_capacity(fd.bb_op_len(id));
            let mut next = fd.bb_op_head(id);
            while let Some(op) = next {
                ops.push(op);
                next = fd.bb_op_next(op);
            }
            let block = fd.bblocks_ref().block(id);
            let successors = (0..block.size_out())
                .map(|i| indices[&block.get_out(i)])
                .collect();
            EvalBlock { ops, successors }
        }).collect();
        Self { blocks, postdominators: None }
    }

    fn convergence(&mut self, block: usize) -> KunaResult<Option<usize>> {
        if self.postdominators.is_none() {
            let mut pool = KunaNodePool::new();
            let nodes: Vec<_> = (0..=self.blocks.len())
                .map(|i| pool.make(NodeKind::Dummy, i as u64, i as u32))
                .collect();
            let exit = nodes[self.blocks.len()];
            let mut reversed = KunaRegionGraph::new();
            for &node in &nodes {
                reversed.add_node(&pool, node);
            }
            for (i, block) in self.blocks.iter().enumerate() {
                if block.successors.is_empty() {
                    reversed.add_edge(&pool, exit, nodes[i]);
                }
                for &successor in &block.successors {
                    reversed.add_edge(&pool, nodes[successor], nodes[i]);
                }
            }
            let mut idoms = BTreeMap::new();
            kuna_immediate_dominators(&pool, &reversed, exit, &mut idoms)?;
            self.postdominators = Some(nodes.iter().map(|node| {
                idoms.get(node).filter(|parent| *parent != node)
                    .map(|KunaNodeId(i)| *i as usize)
            }).collect());
        }
        Ok(self.postdominators.as_ref().unwrap()[block])
    }
}

struct FlowBudget {
    steps: u64,
    limit: u64,
}

impl ConcreteEval<'_> {
    pub(super) fn image_ground(&self, space: u32) -> BindingTime {
        if self.uncertain_spaces.contains(&space) {
            BindingTime::Dynamic
        } else {
            BindingTime::Static
        }
    }

    pub(super) fn invalidate_space(&mut self, space: u32) {
        self.uncertain_spaces.insert(space);
        for ((s, _), byte) in &mut self.state {
            if *s == space {
                byte.ground = BindingTime::Dynamic;
            }
        }
    }

    fn withdraw_proofs(&mut self) {
        if let Ok(ram) = self.ram_space() {
            self.invalidate_space(ram.get_index() as u32);
        }
        for byte in self.state.values_mut() {
            byte.ground = BindingTime::Dynamic;
        }
    }

    pub(super) fn merge_stats(&mut self, stats: EvalStats) {
        self.stats.ops_executed += stats.ops_executed;
        self.stats.loads += stats.loads;
        self.stats.stores += stats.stores;
        self.stats.calls += stats.calls;
        self.stats.zero_inputs += stats.zero_inputs;
        self.stats.unproven_stores += stats.unproven_stores;
        self.stats.unknown_sites.extend(stats.unknown_sites.into_iter()
            .take(UNKNOWN_SITE_CAP.saturating_sub(self.stats.unknown_sites.len())));
        self.stats.unsupported.extend(stats.unsupported.into_iter().take(16));
    }

    fn fork(&self) -> Self {
        Self {
            fd: self.fd,
            cfg: self.cfg.clone(),
            state: self.state.clone(),
            uncertain_spaces: self.uncertain_spaces.clone(),
            control_complete: true,
            stats: EvalStats::default(),
        }
    }

    fn join_byte(&self, key: (u32, u64)) -> TrackedByte {
        if let Some(byte) = self.state.get(&key) {
            return *byte;
        }
        let Some(space) = self.fd.get_arch().manage().get_space(key.0 as i32) else {
            return TrackedByte::new_dynamic(0);
        };
        if space.get_name() != "ram" {
            return TrackedByte::new_dynamic(0);
        }
        let addr = Address::new(Rc::clone(space), key.1);
        match self.fd.get_arch().get_load_image_value(&addr, 1) {
            Ok(value) => TrackedByte { value: value as u8, ground: self.image_ground(key.0) },
            Err(_) => TrackedByte::new_dynamic(0),
        }
    }

    fn merge_paths(&mut self, left: Self, right: Self) {
        let keys: BTreeSet<_> = left.state.keys().chain(right.state.keys()).copied().collect();
        self.state = keys.into_iter().map(|key| {
            let a = left.join_byte(key);
            let b = right.join_byte(key);
            let ground = if a.value == b.value {
                a.ground.join(b.ground)
            } else {
                BindingTime::Dynamic
            };
            (key, TrackedByte { value: a.value, ground })
        }).collect();
        self.uncertain_spaces.extend(left.uncertain_spaces.iter().copied());
        self.uncertain_spaces.extend(right.uncertain_spaces.iter().copied());
        self.merge_stats(left.stats);
        self.merge_stats(right.stats);
    }

    pub(super) fn run_grounded_flow(
        &mut self,
        policy: &mut dyn CallPolicy,
        max_steps: u64,
    ) -> KunaResult<u64> {
        let mut flow = EvalFlow::new(self.fd);
        let exit = flow.blocks.len();
        let mut budget = FlowBudget { steps: 0, limit: max_steps };
        self.control_complete = self.run_region(&mut flow, policy, 0, exit, &mut budget, 0)?;
        if !self.control_complete {
            self.withdraw_proofs();
        }
        Ok(budget.steps)
    }

    fn run_region(
        &mut self,
        flow: &mut EvalFlow,
        policy: &mut dyn CallPolicy,
        mut block: usize,
        stop: usize,
        budget: &mut FlowBudget,
        depth: usize,
    ) -> KunaResult<bool> {
        let exit = flow.blocks.len();
        while block != stop {
            if block == exit {
                return Ok(false);
            }
            let mut next = flow.blocks[block].successors.first().copied().unwrap_or(exit);
            // Empty blocks still consume budget, so empty cycles are bounded.
            budget.steps += 1;
            if budget.steps > budget.limit {
                self.stats.unsupported.push(format!("control-flow budget {} exhausted", budget.limit));
                return Ok(false);
            }
            for index in 0..flow.blocks[block].ops.len() {
                budget.steps += 1;
                if budget.steps > budget.limit {
                    self.stats.unsupported.push(format!("control-flow budget {} exhausted", budget.limit));
                    return Ok(false);
                }
                let id = flow.blocks[block].ops[index];
                let Some(op) = self.fd.obank().get(id) else { continue };
                let code = op.code();
                let addr = op.get_addr().get_offset();
                match code {
                    OpCode::CPUI_RETURN => {
                        next = exit;
                        break;
                    }
                    OpCode::CPUI_BRANCH => break,
                    OpCode::CPUI_BRANCHIND => {
                        self.stats.unsupported.push(format!("@{addr:#x} indirect branch"));
                        return Ok(false);
                    }
                    OpCode::CPUI_CBRANCH => {
                        let Some(condition) = op.get_in(1) else { return Ok(false) };
                        let (value, ground) = self.input_value_tracked(condition)
                            .unwrap_or((0, BindingTime::Dynamic));
                        if flow.blocks[block].successors.len() != 2 {
                            self.stats.unsupported.push(format!("@{addr:#x} conditional branch without two CFG edges"));
                            return Ok(false);
                        }
                        let [left_start, right_start] = [
                            flow.blocks[block].successors[0],
                            flow.blocks[block].successors[1],
                        ];
                        if ground.is_static() {
                            next = if value == 0 { left_start } else { right_start };
                        } else {
                            if depth >= MAX_FORK_DEPTH {
                                self.stats.unsupported.push(format!("@{addr:#x} control-flow fork depth exhausted"));
                                return Ok(false);
                            }
                            let Some(join) = flow.convergence(block)? else {
                                self.stats.unsupported.push(format!("@{addr:#x} no control-flow convergence"));
                                return Ok(false);
                            };
                            let mut left = self.fork();
                            let mut right = self.fork();
                            let left_complete = left.run_region(flow, policy, left_start, join, budget, depth + 1)?;
                            let right_complete = left_complete &&
                                right.run_region(flow, policy, right_start, join, budget, depth + 1)?;
                            self.merge_paths(left, right);
                            if !right_complete {
                                return Ok(false);
                            }
                            next = join;
                        }
                        break;
                    }
                    _ => {
                        if let Err(e) = self.exec_op(id, policy) {
                            self.stats.unsupported.push(format!("@{addr:#x} {code:?}: {e}"));
                            if matches!(code, OpCode::CPUI_STORE | OpCode::CPUI_CALL | OpCode::CPUI_CALLIND) {
                                return Ok(false);
                            }
                            if let Some(output) = self.fd.obank().get(id).and_then(|op| op.get_out()) {
                                self.put_value(output, 0, BindingTime::Dynamic);
                            }
                        } else {
                            self.stats.ops_executed += 1;
                        }
                    }
                }
            }
            block = next;
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::{ArchContext, BlockId, TypeOp};
    use kuna_base::space::{addrspace_flags, spacetype, AddrSpaceManager, ConstantSpace, UniqueSpace};
    use kuna_sleigh::loadimage::LoadImage;

    struct Image;

    impl LoadImage for Image {
        fn get_file_name(&self) -> &str { "eval" }
        fn load_fill(&mut self, bytes: &mut [u8], _: &Address) -> KunaResult<()> {
            bytes.fill(1);
            Ok(())
        }
        fn get_arch_type(&self) -> Vec<u8> { Vec::new() }
        fn adjust_vma(&mut self, _: i64) {}
    }

    fn fixture(count: usize, edges: &[(usize, usize)]) -> (Funcdata, Vec<BlockId>) {
        let mut manager = AddrSpaceManager::new();
        manager.insert_space(Rc::new(ConstantSpace::new())).unwrap();
        manager.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
        let ram = Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR, "ram", false, 8, 1, 2,
            addrspace_flags::hasphysical, 1, 1,
        ));
        manager.insert_space(Rc::clone(&ram)).unwrap();
        let mut arch = ArchContext::new(manager);
        arch.loader = Some(Rc::new(std::cell::RefCell::new(Box::new(Image))));
        let arch = Rc::new(arch);
        let mut fd = Funcdata::new("eval", "eval", arch, Address::new(ram, 0x1000), 0, 0x100).unwrap();
        let root = fd.bblocks_ref().root.unwrap();
        let blocks: Vec<_> = (0..count).map(|_| fd.bblocks_mut().new_block_basic(root)).collect();
        for &(a, b) in edges {
            fd.bblocks_mut().add_edge(blocks[a], blocks[b]);
        }
        (fd, blocks)
    }

    fn op(fd: &mut Funcdata, block: BlockId, code: OpCode, inputs: &[VarnodeId]) -> OpId {
        let ram = fd.get_arch().manage().get_space_by_name("ram").unwrap().clone();
        let address = 0x1000 + fd.obank().iter_alive().count() as u64 * 4;
        let id = fd.new_op(inputs.len() as i32, Address::new(ram, address));
        fd.op_set_opcode(id, TypeOp::new(code, 0, "eval"));
        fd.op_set_all_input(id, inputs).unwrap();
        fd.bb_insert_op(id, block, None);
        id
    }

    fn store(fd: &mut Funcdata, block: BlockId, offset: u64, value: u64) {
        let space = fd.new_constant(8, 2);
        let address = fd.new_constant(8, offset);
        let value = fd.new_constant(1, value);
        op(fd, block, OpCode::CPUI_STORE, &[space, address, value]);
    }

    fn branch(fd: &mut Funcdata, block: BlockId) -> VarnodeId {
        let unique = fd.get_arch().manage().get_space_by_name("unique").unwrap().clone();
        let condition = fd.new_varnode_space_off(1, unique, 0x80);
        let target = fd.new_constant(8, 0xffff);
        op(fd, block, OpCode::CPUI_CBRANCH, &[target, condition]);
        condition
    }

    fn run(fd: &Funcdata) -> ConcreteEval<'_> {
        let mut ev = ConcreteEval::new(fd, EvalConfig { zero_unknown_inputs: true });
        ev.run_control_flow(&mut NoopPolicy, 100).unwrap();
        ev
    }

    #[test]
    fn skipped_overwrite_is_unknown_but_join_overwrite_recovers() {
        let (mut fd, b) = fixture(4, &[(0, 1), (0, 2), (1, 3), (2, 3)]);
        store(&mut fd, b[0], 0x2000, 1);
        branch(&mut fd, b[0]);
        store(&mut fd, b[2], 0x2000, 2);
        store(&mut fd, b[3], 0x2001, 7);
        let ev = run(&fd);
        assert_eq!(ev.ram_patches_grounded().unwrap()[&0x2000].ground, BindingTime::Dynamic);
        assert_eq!(ev.proven_ram_patches().unwrap(), BTreeMap::from([(0x2001, 7)]));
        assert!(ev.stats.unsupported.is_empty());
        assert_eq!(ev.stats.stores, 3);
    }

    #[test]
    fn static_condition_selects_the_cfg_edge_and_axiom_forks() {
        let (mut fd, b) = fixture(3, &[(0, 1), (0, 2)]);
        let condition = branch(&mut fd, b[0]);
        store(&mut fd, b[1], 0x2000, 1);
        store(&mut fd, b[2], 0x2000, 2);
        for (byte, expected) in [
            (TrackedByte::new_static(0), Some(1)),
            (TrackedByte::new_static(1), Some(2)),
            (TrackedByte::new_axiom(0), None),
            (TrackedByte::new_dynamic(1), None),
        ] {
            let mut ev = ConcreteEval::new(&fd, EvalConfig { zero_unknown_inputs: true });
            ev.put_tracked(condition, vec![byte]);
            ev.run_control_flow(&mut NoopPolicy, 100).unwrap();
            assert_eq!(ev.proven_ram_patches().unwrap().get(&0x2000).copied(), expected);
        }
    }

    #[test]
    fn nested_unknown_branches_preserve_common_bytes() {
        let (mut fd, b) = fixture(6, &[(0, 1), (0, 2), (1, 3), (1, 4), (3, 5), (4, 5), (2, 5)]);
        branch(&mut fd, b[0]);
        branch(&mut fd, b[1]);
        for &block in &[b[2], b[3], b[4]] {
            store(&mut fd, block, 0x2000, 9);
        }
        store(&mut fd, b[4], 0x2001, 8);
        let ev = run(&fd);
        assert_eq!(ev.proven_ram_patches().unwrap(), BTreeMap::from([(0x2000, 9)]));
        assert_eq!(ev.ram_patches_grounded().unwrap()[&0x2001].ground, BindingTime::Dynamic);
    }

    #[test]
    fn untouched_arm_uses_image_bytes_at_the_join() {
        let (mut fd, b) = fixture(4, &[(0, 1), (0, 2), (1, 3), (2, 3)]);
        branch(&mut fd, b[0]);
        store(&mut fd, b[2], 0x2000, 1);
        store(&mut fd, b[2], 0x2001, 2);
        let ev = run(&fd);
        assert_eq!(ev.proven_ram_patches().unwrap(), BTreeMap::from([(0x2000, 1)]));
        assert_eq!(ev.ram_patches_grounded().unwrap()[&0x2001].ground, BindingTime::Dynamic);
    }

    #[test]
    fn uncertain_store_can_alias_a_preexisting_static_byte() {
        let (mut fd, b) = fixture(4, &[(0, 1), (0, 2), (1, 3), (2, 3)]);
        store(&mut fd, b[0], 0x2000, 1);
        branch(&mut fd, b[0]);
        let unique = fd.get_arch().manage().get_space_by_name("unique").unwrap().clone();
        let address = fd.new_varnode_space_off(8, unique, 0x80);
        let space = fd.new_constant(8, 2);
        let value = fd.new_constant(1, 7);
        op(&mut fd, b[2], OpCode::CPUI_STORE, &[space, address, value]);
        store(&mut fd, b[3], 0x2001, 9);
        let ram = fd.get_arch().manage().get_space_by_name("ram").unwrap().clone();
        let image_input = fd.new_varnode_space_off(1, ram, 0x3000);
        let mut ev = run(&fd);
        assert_eq!(ev.ram_patches_grounded().unwrap()[&0x2000].ground, BindingTime::Dynamic);
        assert_eq!(ev.proven_ram_patches().unwrap(), BTreeMap::from([(0x2001, 9)]));
        assert_eq!(ev.image_ground(2), BindingTime::Dynamic);
        let ram = ev.ram_space().unwrap();
        assert_eq!(ev.read_bytes_tracked(&ram, 0x3000, 1).unwrap()[0].ground, BindingTime::Dynamic);
        assert_eq!(ev.input_tracked(image_input, 1).unwrap()[0].ground, BindingTime::Dynamic);
    }

    #[test]
    fn incomplete_path_withdraws_prefix_proofs_including_in_a_callee() {
        let (mut fd, b) = fixture(3, &[(0, 1), (0, 2), (2, 2)]);
        store(&mut fd, b[0], 0x2000, 1);
        branch(&mut fd, b[0]);
        store(&mut fd, b[1], 0x2001, 9);
        let child = run(&fd);
        assert!(child.proven_ram_patches().unwrap().is_empty());
        assert!(!child.stats.unsupported.is_empty());
        let (caller, _) = fixture(1, &[]);
        let mut ev = ConcreteEval::new(&caller, EvalConfig { zero_unknown_inputs: true });
        let ram = ev.ram_space().unwrap();
        ev.write_tracked(&ram, 0x2002, TrackedByte::new_static(7));
        assert!(ev.run_callee(&fd, 100).is_err());
        assert!(ev.proven_ram_patches().unwrap().is_empty());
        assert_eq!(ev.image_ground(2), BindingTime::Dynamic);
    }

    #[test]
    fn callee_join_cannot_return_false_static_memory() {
        let (mut fd, b) = fixture(4, &[(0, 1), (0, 2), (1, 3), (2, 3)]);
        branch(&mut fd, b[0]);
        store(&mut fd, b[2], 0x2000, 2);
        store(&mut fd, b[3], 0x2001, 9);
        let (caller, _) = fixture(1, &[]);
        let mut ev = ConcreteEval::new(&caller, EvalConfig { zero_unknown_inputs: true });
        let ram = ev.ram_space().unwrap();
        ev.write_tracked(&ram, 0x2000, TrackedByte::new_static(1));
        ev.run_callee(&fd, 100).unwrap();
        assert_eq!(ev.proven_ram_patches().unwrap(), BTreeMap::from([(0x2001, 9)]));
    }

    #[test]
    fn incomplete_callee_cannot_prove_the_callers_later_writes() {
        let (mut child, b) = fixture(3, &[(0, 1), (0, 2), (2, 2)]);
        branch(&mut child, b[0]);
        let (mut caller, b) = fixture(1, &[]);
        store(&mut caller, b[0], 0x2000, 1);
        let target = caller.new_constant(8, 0x1000);
        op(&mut caller, b[0], OpCode::CPUI_CALL, &[target]);
        store(&mut caller, b[0], 0x2001, 7);
        struct CalleePolicy(Funcdata);
        impl CallPolicy for CalleePolicy {
            fn handle(&mut self, ev: &mut ConcreteEval<'_>, _: u64, _: &[u64]) -> KunaResult<bool> {
                ev.run_callee(&self.0, 100)?;
                Ok(true)
            }
        }
        let mut ev = ConcreteEval::new(&caller, EvalConfig { zero_unknown_inputs: true });
        ev.run_control_flow(&mut CalleePolicy(child), 100).unwrap();
        assert!(ev.proven_ram_patches().unwrap().is_empty());
        assert!(!ev.ram_patches().unwrap().contains_key(&0x2001));
        assert!(!ev.control_complete);
    }

    #[test]
    fn fork_depth_is_bounded_and_does_not_publish_partial_writes() {
        let count = MAX_FORK_DEPTH + 3;
        let exit = count - 1;
        let edges: Vec<_> = (0..exit - 1).flat_map(|i| [(i, exit), (i, i + 1)]).collect();
        let (mut fd, b) = fixture(count, &edges);
        store(&mut fd, b[0], 0x2000, 1);
        for &block in &b[..exit - 1] {
            branch(&mut fd, block);
        }
        let ev = run(&fd);
        assert!(ev.proven_ram_patches().unwrap().is_empty());
        assert!(ev.stats.unsupported.iter().any(|s| s.contains("fork depth")));
    }
}

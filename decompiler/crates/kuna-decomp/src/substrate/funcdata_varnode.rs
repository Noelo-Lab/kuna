//! Varnode creation, input registration and read replacement for [`Funcdata`].
//!
//! Ported from Ghidra's funcdata_varnode.cc. Bank mutations that replace reads
//! borrow the varnode and op banks together through `Funcdata::banks_mut`.

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::error::{KunaError, KunaResult};
use kuna_base::space::{spacetype, AddrSpace};
use kuna_base::types::{int4, uint1, uint4, uintb, uintm, Wrap};

use kuna_num::opcodes::OpCode;

use crate::dtype::{type_metatype, Datatype};
use crate::fspec::effect_type;
use crate::funcdata::Funcdata;
use crate::context::{OpId, VarnodeId};
use crate::varnode::{varnode_flags, DefOpInfo};


impl Funcdata {
    // -----------------------------------------------------------------------
    // Datatype helpers (the `glb->types->getBase` calls — W6 TypeFactory boundary)
    // -----------------------------------------------------------------------

    /// Stand-in for `glb->types->getBase(s, TYPE_UNKNOWN)` (C++ `TypeFactory`).
    ///
    /// STUB(W6): the `TypeFactory` (`glb->types`, `type.{hh,cc}`) is W6; the W3
    /// data-model has no factory, so the varnode factories construct the
    /// unknown-base [`Datatype`] skeleton directly (size `s`, metatype
    /// `TYPE_UNKNOWN`), exactly as the merged `funcdata.rs`/`varnode.rs` tests do.
    /// W6 replaces this with the interned-factory lookup; call sites stay put.
    ///
    /// The skeleton is allocated by the Varnode when its type is first read
    /// ([`crate::varnode::unknown_skeleton`]); `s` is always the new Varnode's size.
    fn type_base_unknown(_s: int4) -> Rc<Datatype> {
        crate::varnode::unknown_skeleton()
    }

    /// Materialize the function's recovered/locked input parameters as Symbols in
    /// the local scope, the symbol-creation `ProtoStoreSymbol::setInput` performs
    /// (`fspec.cc:3174`) that the kuna `ProtoStoreInternal` skips.
    ///
    /// In C++ the `FuncProto`'s scope IS the `ScopeLocal` (`funcdata.cc:69`
    /// `funcp.setScope(localmap,...)`), so each `setInput` adds a parameter Symbol
    /// at the parameter's storage address with category `function_parameter`.
    /// `ActionNameVars::linkSymbols` then binds the body Varnodes to those Symbols
    /// (`Funcdata::linkSymbol` -> `Scope::queryProperties`).  The kuna port stores
    /// parameters in a symbol-less `ProtoStoreInternal`, so those Symbols never
    /// exist and the body renders the raw registers; this method creates them from
    /// the proto store (`get_param(i)`'s name/type/address), so the existing
    /// `name_for_varnode`/`linkSymbol` resolution binds `ptr`/`a`/`b` uniformly
    /// with mapped and promoted locals.  Idempotent (see
    /// [`crate::varmap::ScopeLocal::add_param_symbol`]).
    pub fn link_proto_params(&mut self) {
        if self.get_scope_local().is_none() {
            return;
        }
        let num = self.get_func_proto().num_params();
        // Gather (slot, name, type, addr) first; `get_param` borrows the proto and
        // `add_param_symbol` borrows the scope (both on &mut self).
        let mut specs: Vec<(int4, String, Rc<Datatype>, Address)> = Vec::new();
        for i in 0..num {
            let param = match self.get_func_proto().get_param(i) {
                Some(p) => p,
                None => continue,
            };
            let ty = match param.get_type() {
                Some(t) => Rc::clone(t),
                None => continue,
            };
            let addr = param.get_address();
            if addr.is_invalid() {
                continue;
            }
            // C++ `ProtoStoreSymbol::setInput` passes the parameter's name; an
            // unnamed (recovered, unlocked) parameter is an `addSymbol("",...)` with
            // an undefined name that `ActionNameVars`/`buildDefaultName` then routes
            // through the active local parameter style. The kuna proto store and
            // the scope symbol are separate objects, so the default is materialized
            // here instead of being deferred to `assignDefaultNames`, avoiding the
            // `$$undef` placeholder that `addSymbol("",...)` would otherwise leak
            // into the body. The standalone Ghidra convention uses `param_<i+1>`;
            // the angr default and GUI Ghidra mode both keep `a<i>` because both
            // leave `name_style_angr` on. A locked, named proto (`parse line
            // extern`) carries the explicit `ptr`/`a`/`b`.
            let name = crate::database::kuna_materialized_param_name(
                self.get_arch().name_style_angr,
                i,
                param.get_name(),
            );
            specs.push((i, name, ty, addr));
        }
        // C++ `funcp.setScope(localmap, baseaddr + -1)` (funcdata.cc:69): the
        // function's `restricted_usepoint` is the entry address minus one, used by
        // `ProtoStoreSymbol::setInput` when a parameter's storage is not owned by
        // any scope (e.g. a register).
        let restricted_usepoint = &self.get_address().clone() + -1;
        let stack_views = crate::kuna_stackviews::enabled(self);
        for (i, name, ty, addr) in specs {
            let rup = restricted_usepoint.clone();
            if let Some(lm) = self.get_scope_local_mut() {
                if stack_views {
                    let _ = lm.add_param_symbol_for_stack_reuse(i, &name, ty, &addr, &rup);
                } else {
                    let _ = lm.add_param_symbol(i, &name, ty, &addr, &rup);
                }
            }
        }
    }

    /// If HighVariables are enabled, make sure the given Varnode has one assigned
    /// (C++ `Funcdata::assignHigh`, `funcdata_varnode.cc:48`).
    ///
    /// Before `setHighLevel` (`is_high_on()` false) this is a no-op, exactly as
    /// C++ (the W3 IR construction path).  Once HighVariables are on — e.g. a
    /// Varnode created by the Merge trim COPY after `ActionAssignHigh` — the new
    /// Varnode gets its singleton HighVariable here via [`assign_high_var`],
    /// matching the C++ `new HighVariable(vn)` in `assignHigh` so the merge's
    /// `getHigh()` reads never hit a null high.
    fn assign_high(&mut self, vn: VarnodeId) {
        if self.is_high_on() {
            self.assign_high_var(vn);
        }
    }

    /// Check if the given storage range is a potential laned register; if so,
    /// record the storage with the matching laned-register record (C++
    /// `Funcdata::checkForLanedRegister`, `funcdata_varnode.cc:300`).
    ///
    /// Ported faithfully: `glb->getLanedRegister(addr,sz)` looks up the
    /// architecture's lane table by size; on a hit, the `(space,offset,size)`
    /// storage is recorded in the laned-access map keyed by the C++ `VarnodeData`
    /// ordering.  The architecture's records are immutable, so the cloned
    /// [`LanedRegister`](crate::transform::LanedRegister) stands in for the C++
    /// `const LanedRegister *`.  The `s >= minLanedSize` guard at the call sites
    /// gates this exactly as in the C++.
    fn check_for_laned_register(&mut self, sz: int4, addr: &Address) {
        let laned_register = match self.get_arch().get_laned_register(addr, sz) {
            Some(lr) => lr.clone(),
            None => return,
        };
        let key = crate::funcdata::LanedKey::new(addr, sz);
        self.laned_map_insert(key, addr.clone(), sz, laned_register);
    }

    // -----------------------------------------------------------------------
    // Free-varnode creation factories (C++ new* — the plain `vbank.create`
    // path; no `xref` read-repointing, so fully portable here)
    // -----------------------------------------------------------------------

    /// Calculate the non-zero mask (`nzm`) property on every live Varnode (C++
    /// `Funcdata::calcNZMask`, `funcdata_varnode.cc:874`).
    ///
    /// A DFS over the def-use graph seeds each leaf Varnode's `nzm`
    /// (constant -> its value; type-locked bool -> 1; otherwise the full
    /// size-mask, with a spacebase input's low bits cleared to the alignment the
    /// target guarantees at entry, or its low byte where the frame is
    /// realigned) and computes each op
    /// output's `nzm` from [`get_nz_mask_local`](crate::op::get_nz_mask_local) in
    /// post-order.  A second fixed-point pass re-propagates through `MULTIEQUAL`
    /// loop edges (which the DFS clipped) until the masks settle.
    pub fn calc_nz_mask(&mut self) {
        use kuna_base::address::calc_mask;
        // PcodeOpNode stack: (op, next-slot).
        let alive: Vec<OpId> = self.obank().iter_alive().collect();
        let mut opstack: Vec<(OpId, int4)> = Vec::new();
        for root in &alive {
            let root = *root;
            if self.obank().get(root).map(|o| o.is_mark()).unwrap_or(true) {
                continue;
            }
            opstack.push((root, 0));
            self.obank_mut().get_mut(root).expect("calc_nz_mask: stale root").set_mark();

            while let Some(&(op, slot)) = opstack.last() {
                let num_input = self.obank().get(op).map(|o| o.num_input()).unwrap_or(0);
                if slot >= num_input {
                    // No edge left: compute the output mask in post-order.
                    if let Some(outvn) = self.obank().get(op).and_then(|o| o.get_out()) {
                        let parent = self.obank().get(op).and_then(|o| o.get_parent());
                        let nz = {
                            let bblocks = self.bblocks_ref();
                            let is_loop_in = |s: int4| -> bool {
                                parent
                                    .map(|bid| bblocks.arena[bid].is_loop_in(s))
                                    .unwrap_or(false)
                            };
                            let o = self.obank().get(op).expect("calc_nz_mask: stale op");
                            crate::op::get_nz_mask_local(o, self.vbank(), true, &is_loop_in)
                        };
                        self.vbank_mut().get_mut(outvn).expect("calc_nz_mask: stale out").set_nz_mask(nz);
                    }
                    opstack.pop();
                    continue;
                }
                // Advance to next input.
                if let Some(top) = opstack.last_mut() {
                    top.1 += 1;
                }
                let oldslot = slot;
                // MULTIEQUAL: clip looping edges.
                if self.obank().get(op).map(|o| o.code()) == Some(OpCode::CPUI_MULTIEQUAL) {
                    let parent = self.obank().get(op).and_then(|o| o.get_parent());
                    let is_loop = parent
                        .map(|bid| self.bblocks_ref().arena[bid].is_loop_in(oldslot))
                        .unwrap_or(false);
                    if is_loop {
                        continue;
                    }
                }
                let vn = match self.obank().get(op).and_then(|o| o.get_in(oldslot)) {
                    Some(v) => v,
                    None => continue,
                };
                let (is_written, is_const, off, is_type_lock, is_sb, sz, meta_bool, def) = {
                    let v = self.vbank().get(vn).expect("calc_nz_mask: stale in");
                    (
                        v.is_written(),
                        v.is_constant(),
                        v.get_offset(),
                        v.is_type_lock(),
                        v.is_spacebase(),
                        v.get_size(),
                        v.is_type_lock() && v.get_type().get_metatype() == type_metatype::TYPE_BOOL,
                        v.get_def(),
                    )
                };
                if !is_written {
                    let nz = if is_const {
                        off
                    } else if is_type_lock && meta_bool {
                        1
                    } else if is_sb && crate::kuna_framealign::frame_realigned(self) {
                        calc_mask(sz) & !0xffu64 // Treat spacebase input as aligned.
                    } else if is_sb {
                        calc_mask(sz) & !(crate::kuna_framealign::input_alignment(self, sz) - 1)
                    } else {
                        calc_mask(sz)
                    };
                    self.vbank_mut().get_mut(vn).expect("calc_nz_mask: stale in").set_nz_mask(nz);
                } else if let Some(def) = def {
                    if !self.obank().get(def).map(|o| o.is_mark()).unwrap_or(true) {
                        opstack.push((def, 0));
                        self.obank_mut().get_mut(def).expect("calc_nz_mask: stale def").set_mark();
                    }
                }
            }
        }

        // Clear marks; collect MULTIEQUALs for the loop-edge fixpoint.
        let mut worklist: Vec<OpId> = Vec::new();
        for &op in &alive {
            self.obank_mut().get_mut(op).expect("calc_nz_mask: stale alive").clear_mark();
            if self.obank().get(op).map(|o| o.code()) == Some(OpCode::CPUI_MULTIEQUAL) {
                worklist.push(op);
            }
        }
        // Propagate changes along all edges until settled.
        while let Some(op) = worklist.pop() {
            let outvn = match self.obank().get(op).and_then(|o| o.get_out()) {
                Some(v) => v,
                None => continue,
            };
            let nzmask = {
                let o = self.obank().get(op).expect("calc_nz_mask: stale op");
                let no_loop = |_s: int4| -> bool { false };
                crate::op::get_nz_mask_local(o, self.vbank(), false, &no_loop)
            };
            let cur = self.vbank().get(outvn).map(|v| v.get_nz_mask()).unwrap_or(0);
            if nzmask != cur {
                self.vbank_mut().get_mut(outvn).expect("calc_nz_mask: stale out").set_nz_mask(nzmask);
                if let Some(v) = self.vbank().get(outvn) {
                    worklist.extend(v.descend_iter());
                }
            }
        }
        self.forget_new_nz_masks();
    }

    /// Allocate a Varnode representing the indicated constant value
    /// (C++ `Funcdata::newConstant`, `funcdata_varnode.cc:68`).
    ///
    /// Its storage address is in the constant space (`glb->getConstant`).  There
    /// is no chance of matching `localmap`, so no property look-up is performed.
    pub fn new_constant(&mut self, s: int4, constant_val: uintb) -> VarnodeId {
        let ct = Self::type_base_unknown(s);
        let caddr = self.get_arch().get_constant(constant_val);
        let vn = self.vbank_mut().create(s, caddr, ct);
        if self.get_arch().nullable_literal_values.contains(&constant_val) {
            self.vbank_mut().get_mut(vn).unwrap().set_synthetic_literal(true);
        }
        self.assign_high(vn);
        vn
    }

    /// Allocate a new \e temporary register Varnode in the unique space
    /// (C++ `Funcdata::newUnique`, `funcdata_varnode.cc:85`).
    ///
    /// `ct == None` means "use the unknown base of size `s`".  No chance of
    /// matching `localmap`.
    pub fn new_unique(&mut self, s: int4, ct: Option<Rc<Datatype>>) -> VarnodeId {
        let ct = ct.unwrap_or_else(|| Self::type_base_unknown(s));
        let vn = self.vbank_mut().create_unique(s, ct);
        self.assign_high(vn);
        if s >= self.get_min_laned_size() {
            let addr = self.vbank().get(vn).expect("new_unique: stale vn").get_addr().clone();
            self.check_for_laned_register(s, &addr);
        }
        vn
    }

    /// Create a new unattached (free) Varnode object
    /// (C++ `Funcdata::newVarnode(int4,const Address&,Datatype*)`,
    /// `funcdata_varnode.cc:150`).
    ///
    /// `ct == None` means "use the unknown base of size `s`".
    ///
    /// STUB(W4): the C++ then runs `localmap->queryProperties` to seed boolean
    /// flags/type from a symbol entry; the W3 `localmap` placeholder reports no
    /// entry, so [`Funcdata::set_varnode_properties`] (the merged `funcdata.rs`
    /// W4 no-op) is called instead, preserving the call cadence.
    pub fn new_varnode(&mut self, s: int4, m: &Address, ct: Option<Rc<Datatype>>) -> VarnodeId {
        let index = self.vbank_mut().reserve_create_index(1);
        self.new_varnode_at(s, m, ct, index)
    }

    /// [`Funcdata::new_varnode`] of the unknown type with a creation index taken
    /// earlier by [`VarnodeBank::reserve_create_index`].
    pub fn new_varnode_reserved(&mut self, s: int4, m: &Address, index: uint4) -> VarnodeId {
        self.new_varnode_at(s, m, None, index)
    }

    fn new_varnode_at(&mut self, s: int4, m: &Address, ct: Option<Rc<Datatype>>, index: uint4) -> VarnodeId {
        let ct = ct.unwrap_or_else(|| Self::type_base_unknown(s));
        let vn = self.vbank_mut().create_reserved(s, m.clone(), ct, index);
        self.assign_high(vn);
        if s >= self.get_min_laned_size() {
            self.check_for_laned_register(s, m);
        }
        // uint4 vflags=0; entry = localmap->queryProperties(...); ...  -- STUB(W4)
        self.set_varnode_properties(vn);
        if m.is_constant() && self.get_arch().nullable_literal_values.contains(&m.get_offset()) {
            self.vbank_mut().get_mut(vn).unwrap().set_synthetic_literal(true);
        }
        vn
    }

    /// Create a new free Varnode from a base space and offset
    /// (C++ `Funcdata::newVarnode(int4,AddrSpace*,uintb)`,
    /// `funcdata_varnode.cc:241`).
    ///
    /// A thin wrapper over [`Funcdata::new_varnode`] that builds the Address.
    pub fn new_varnode_space_off(&mut self, s: int4, base: Rc<AddrSpace>, off: uintb) -> VarnodeId {
        let m = Address::new(base, off);
        self.new_varnode(s, &m, None)
    }

    /// Create an \e annotation Varnode holding a reference to a PcodeOp
    /// (C++ `Funcdata::newVarnodeIop`, `funcdata_varnode.cc:178`).
    ///
    /// Used so a `CPUI_INDIRECT` can refer to the op it holds an indirect effect
    /// for.  The C++ encodes the raw `PcodeOp *` pointer as the offset of an
    /// address in the \e iop space; the Rust IR has no stable pointer, so the
    /// [`OpId`]'s slotmap key bit-pattern is encoded (`op_iop_encode`) as a
    /// stable, round-trippable identity (the iop-space value is opaque to the IR
    /// and is only ever decoded back to the same op).
    pub fn new_varnode_iop(&mut self, op: OpId) -> VarnodeId {
        // sizeof(PcodeOp*) is the pointer width; the W3 model uses 8 (uintb).
        let ct = Self::type_base_unknown(8);
        let cspc = Rc::clone(
            self.get_arch().manage().get_iop_space().expect("newVarnodeIop: no iop space"),
        );
        let encoded = op_iop_encode(op);
        let vn = self.vbank_mut().create(8, Address::new(cspc, encoded), ct);
        self.assign_high(vn);
        vn
    }

    /// Create a Varnode (and associated PcodeOp) that will display as a string
    /// constant (C++ `Funcdata::getInternalString`, `funcdata_varnode.cc:1434`).
    ///
    /// The raw `buf`/`size` encode a candidate string.  If they form a legal
    /// string, the bytes are registered in the architecture's `StringManager`
    /// (keyed on a hash off `readOp`'s address) and a `BUILTIN_STRINGDATA`
    /// CALLOTHER is constructed whose unique output displays as the quoted string.
    /// `ptr_type` is the pointer-to-character data-type assigned to the output
    /// (and indicates the character encoding).  Returns the new output Varnode, or
    /// `None` when the bytes are not a legal string.
    pub fn get_internal_string(
        &mut self,
        buf: &[uint1],
        size: int4,
        ptr_type: Rc<Datatype>,
        read_op: OpId,
    ) -> Option<VarnodeId> {
        use crate::userop::BUILTIN_STRINGDATA;
        if ptr_type.get_metatype() != type_metatype::TYPE_PTR {
            return None;
        }
        let char_type = ptr_type.get_ptr_to()?;
        let addr = self.obank().get(read_op).expect("get_internal_string: stale readOp").get_addr().clone();
        let manager_rc = self
            .get_arch()
            .internal_strings
            .clone()
            .expect("get_internal_string: no string manager on glb seam");
        let manage = self.get_arch().manage();
        let hash = manager_rc.borrow_mut().base.register_internal_string_data(
            &addr,
            buf,
            size,
            &char_type,
            manage,
        );
        if hash == 0 {
            return None;
        }
        // BUILTIN_STRINGDATA is pre-registered on the real Architecture at boot
        // (see Architecture::register_string_builtins).
        let string_op = self.new_op(2, addr.clone());
        self.op_set_opcode_code(string_op, OpCode::CPUI_CALLOTHER);
        self.obank_mut()
            .get_mut(string_op)
            .expect("get_internal_string: stale stringOp")
            .clear_flag(crate::op::pcodeop_flags::call);
        let idcon = self.new_constant(4, BUILTIN_STRINGDATA as uintb);
        self.op_set_input(string_op, idcon, 0).expect("get_internal_string: setInput0");
        let hashcon = self.new_constant(8, hash);
        self.op_set_input(string_op, hashcon, 1).expect("get_internal_string: setInput1");
        let res_vn = self
            .new_unique_out(ptr_type.get_size(), string_op)
            .expect("get_internal_string: newUniqueOut");
        self.vbank_mut()
            .get_mut(res_vn)
            .expect("get_internal_string: stale resVn")
            .update_type_locked(ptr_type, true, false);
        self.op_insert_before(string_op, read_op);
        Some(res_vn)
    }

    /// If it doesn't exist, create an input Varnode of the base register
    /// corresponding to the given address space (C++
    /// `Funcdata::constructSpacebaseInput`, `funcdata.cc:307`).
    ///
    /// The address space must have a base register (`numSpacebase() != 0`) or a
    /// `LowlevelError` is returned.  If the incoming base-register input already
    /// exists it is returned; otherwise a fresh input with the `TypeSpacebase`
    /// pointer data-type and the `spacebase` flag is created.  Backs
    /// `StringSequence::constructTypedPointer` for an `IPTR_SPACEBASE` (stack)
    /// destination array.
    pub fn construct_spacebase_input(&mut self, id: &Rc<AddrSpace>) -> KunaResult<VarnodeId> {
        use crate::dtype::TypeFactory;
        if let Some(space_ptr) = self.find_spacebase_input(id) {
            return Ok(space_ptr);
        }
        if id.num_spacebase() == 0 {
            return Err(KunaError::lowlevel(format!(
                "Unable to construct pointer into space: {}",
                id.get_name()
            )));
        }
        let point = id.get_spacebase(0)?;
        let point_space =
            point.space.as_ref().ok_or_else(|| KunaError::lowlevel("constructSpacebaseInput: spacebase has no space"))?;
        let point_addr = Address::new(Rc::clone(point_space), point.offset);
        let types = self
            .get_arch()
            .types_rc()
            .ok_or_else(|| KunaError::lowlevel("constructSpacebaseInput: no type factory"))?;
        let func_addr = self.get_address().clone();
        let ct = types.get_type_spacebase(Rc::clone(id), &func_addr)?;
        let ptr = types.get_type_pointer(point.size as int4, ct, id.get_word_size())?;
        let space_ptr = self.new_varnode(point.size as int4, &point_addr, Some(Rc::clone(&ptr)));
        let space_ptr = self.set_input_varnode(space_ptr)?;
        {
            let v = self
                .vbank_mut()
                .get_mut(space_ptr)
                .expect("constructSpacebaseInput: stale spacePtr");
            v.set_flags_pub(varnode_flags::spacebase);
            v.update_type_locked(ptr, true, true);
        }
        Ok(space_ptr)
    }

    /// Create a constant representing the \e base of the given global address
    /// space (C++ `Funcdata::constructConstSpacebase`, `funcdata.cc:330`).
    ///
    /// The returned constant `0` carries the `TypeSpacebase` pointer data-type
    /// and the `spacebase` flag.  Backs `StringSequence::constructTypedPointer`
    /// for a non-`IPTR_SPACEBASE` (e.g. `ram`/global) destination array.
    pub fn construct_const_spacebase(&mut self, id: &Rc<AddrSpace>) -> KunaResult<VarnodeId> {
        use crate::dtype::TypeFactory;
        let types = self
            .get_arch()
            .types_rc()
            .ok_or_else(|| KunaError::lowlevel("constructConstSpacebase: no type factory"))?;
        let invalid = Address::new_invalid();
        let ct = types.get_type_spacebase(Rc::clone(id), &invalid)?;
        let ptr = types.get_type_pointer(id.get_addr_size() as int4, ct, id.get_word_size())?;
        let space_ptr = self.new_constant(id.get_addr_size() as int4, 0);
        {
            let v = self
                .vbank_mut()
                .get_mut(space_ptr)
                .expect("constructConstSpacebase: stale spacePtr");
            v.update_type_locked(ptr, true, true);
            v.set_flags_pub(varnode_flags::spacebase);
        }
        Ok(space_ptr)
    }

    /// Create a constant Varnode encoding a reference to an address space
    /// (C++ `Funcdata::newVarnodeSpace`, `funcdata_varnode.cc:192`).
    ///
    /// Used for the space operand of LOAD/STORE ops.
    pub fn new_varnode_space(&mut self, spc: &Rc<AddrSpace>) -> VarnodeId {
        let ct = Self::type_base_unknown(8); // sizeof(AddrSpace*) → pointer width
        let caddr = self.get_arch().manage().create_const_from_space(spc);
        let vn = self.vbank_mut().create(8, caddr, ct);
        self.assign_high(vn);
        vn
    }

    /// Create a call-specification \e annotation Varnode
    /// (C++ `Funcdata::newVarnodeCallSpecs`, `funcdata_varnode.cc:207`).
    ///
    /// Used as an input to `CPUI_CALL` ops to speed up access to the call
    /// specification.  The C++ encodes the raw `FuncCallSpecs *` as the offset of
    /// an address in the \e fspec space; the W3 model has no `FuncCallSpecs`
    /// (W4), so the encoded handle is supplied by the caller as a `uintb`.
    ///
    /// STUB(W4): when the `FuncCallSpecs` type lands, the caller passes the call
    /// spec and this encodes it; the body (`vbank.create` in the fspec space) is
    /// unchanged.
    pub fn new_varnode_call_specs(&mut self, fc_encoded: uintb) -> VarnodeId {
        let ct = Self::type_base_unknown(8);
        let cspc = Rc::clone(
            self.get_arch().manage().get_fspec_space().expect("newVarnodeCallSpecs: no fspec space"),
        );
        let vn = self.vbank_mut().create(8, Address::new(cspc, fc_encoded), ct);
        self.assign_high(vn);
        self.kuna_fspec_handles.push(fc_encoded);
        vn
    }

    /// Build the `DefOpInfo` carrier (op id + its `SeqNum`) the `vbank.setDef`/
    /// `createDef` paths take.  Mirrors the funcdata_op helper of the same name
    /// (module-private there); replicated here so the codeRef-out factories below
    /// (`newVarnodeOut`/`newUniqueOut`) can build their def carrier without a boundary
    /// edit (both are inherent `Funcdata` methods; the carrier is trivial).
    fn def_op_info_v(&self, op: OpId) -> DefOpInfo {
        let seqnum =
            self.obank().get(op).expect("def_op_info_v: stale op").get_seq_num().clone();
        DefOpInfo { id: op, seqnum }
    }

    /// Create a Varnode already defined as the output of a given PcodeOp
    /// (C++ `Funcdata::newVarnodeOut`, `funcdata_varnode.cc:106`).
    ///
    /// More efficient than `newVarnode`+`opSetOutput`: it avoids inserting the free
    /// form into the tree, and only queries `localmap` once.  The central
    /// `vbank.createDef(s,m,ct,op)` drives the `xref` read-repointing callback, so
    /// it split-borrows both banks ([`Funcdata::banks_mut`]) and runs
    /// [`replace_reads_thunk`](Funcdata::replace_reads_thunk) over `obank`.
    ///
    /// The attached output receives its high variable and lane-storage record
    /// when those analyses are active, followed by scope-derived properties.
    pub fn new_varnode_out(&mut self, s: int4, m: &Address, op: OpId) -> KunaResult<VarnodeId> {
        self.varnode_out(s, m, op, true)
    }

    /// [`new_varnode_out`](Funcdata::new_varnode_out) for a simplification rule: the
    /// output is not recorded as lane-divisible storage.
    pub fn new_varnode_out_unlaned(
        &mut self,
        s: int4,
        m: &Address,
        op: OpId,
    ) -> KunaResult<VarnodeId> {
        self.varnode_out(s, m, op, false)
    }

    /// (kuna) Constant zero is where a slice of an ABI join's padding piece
    /// renormalizes: it has no storage, so the output gets a temporary instead.
    /// Any other constant address keeps upstream's "Assignment to constant".
    fn varnode_out(&mut self, s: int4, m: &Address, op: OpId, laned: bool) -> KunaResult<VarnodeId> {
        if m.is_constant() && m.get_offset() == 0 {
            return self.unique_out(s, op, laned);
        }
        let ct = Self::type_base_unknown(s);
        // Split-borrow: the thunk (holds &mut obank) drops before later &mut self calls.
        let def = self.def_op_info_v(op);
        let vn = {
            let (vbank, obank) = self.banks_mut();
            let mut replace = Funcdata::replace_reads_thunk(obank);
            vbank.create_def(s, m.clone(), ct, def, &mut replace)?
        };
        self.obank_mut().get_mut(op).expect("new_varnode_out: stale op").set_output(Some(vn));
        self.bump_cse_root(op);
        self.assign_high(vn);
        if laned && s >= self.get_min_laned_size() {
            self.check_for_laned_register(s, m);
        }
        self.set_varnode_properties(vn);
        Ok(vn)
    }

    /// Allocate a unique-space Varnode created as the output of a given PcodeOp
    /// (C++ `Funcdata::newUniqueOut`, `funcdata_varnode.cc:131`).
    ///
    /// The `vbank.createDefUnique(s,ct,op)` drives `xref`; same split-borrow as
    /// [`new_varnode_out`](Funcdata::new_varnode_out).  No `localmap` match (the
    /// unique space never carries symbols), matching the C++.
    pub fn new_unique_out(&mut self, s: int4, op: OpId) -> KunaResult<VarnodeId> {
        self.unique_out(s, op, true)
    }

    /// [`new_unique_out`](Funcdata::new_unique_out) for a simplification rule: the
    /// output is not recorded as lane-divisible storage.
    pub fn new_unique_out_unlaned(&mut self, s: int4, op: OpId) -> KunaResult<VarnodeId> {
        self.unique_out(s, op, false)
    }

    fn unique_out(&mut self, s: int4, op: OpId, laned: bool) -> KunaResult<VarnodeId> {
        let ct = Self::type_base_unknown(s);
        let def = self.def_op_info_v(op);
        let vn = {
            let (vbank, obank) = self.banks_mut();
            let mut replace = Funcdata::replace_reads_thunk(obank);
            vbank.create_def_unique(s, ct, def, &mut replace)?
        };
        self.obank_mut().get_mut(op).expect("new_unique_out: stale op").set_output(Some(vn));
        self.bump_cse_root(op);
        self.assign_high(vn);
        if laned && s >= self.get_min_laned_size() {
            let addr =
                self.vbank().get(vn).expect("new_unique_out: stale vn").get_addr().clone();
            self.check_for_laned_register(s, &addr);
        }
        Ok(vn)
    }

    /// Create an \e annotation Varnode holding a reference to a specific Address
    /// (C++ `Funcdata::newCodeRef`, `funcdata_varnode.cc:224`).
    ///
    /// Used by the branch p-code ops to hold a destination address: a size-1
    /// Varnode at `m` that holds no value in the data-flow.  The C++ then sets
    /// `Varnode::annotation` on it.
    ///
    /// STUB(W6): `glb->types->getTypeCode()` (the W6 `TypeFactory`'s code type) is
    /// replaced with the unknown base (size 1), as the rest of this wave does.
    ///
    /// `vn->setFlags(Varnode::annotation)` is now expressed: LOSS-077 added a
    /// `pub(crate)` [`Varnode::set_annotation`] sliver routed through the module's
    /// private `set_flags`, so the `annotation` property bit (the previously
    /// carried LOSS-036/LOSS-037 loss) is set faithfully.
    pub fn new_code_ref(&mut self, m: &Address) -> VarnodeId {
        // ct = glb->types->getTypeCode();  -- STUB(W6): unknown base of size 1.
        let ct = Self::type_base_unknown(1);
        let vn = self.vbank_mut().create(1, m.clone(), ct);
        self.vbank_mut().get_mut(vn).expect("new_code_ref: stale vn").set_annotation();
        if self.get_arch().nullable_literal_values.contains(&m.get_offset()) {
            self.vbank_mut().get_mut(vn).unwrap().set_synthetic_literal(true);
        }
        self.assign_high(vn);
        vn
    }

    /// Copy properties from an existing Varnode to a new (overlapping) Varnode
    /// (C++ `Funcdata::transferVarnodeProperties`, `funcdata_varnode.cc:632`).
    ///
    /// The new Varnode is assumed to overlap the storage of the existing Varnode.
    /// Boolean flags (`directwrite`/`addrforce`) and the \e consume bit-mask
    /// (shifted by `lsbOffset` bytes of significance) are copied.  Used by
    /// [`TransformVar::create_replacement`](crate::transform) when it materializes a
    /// `piece` placeholder.
    pub fn transfer_varnode_properties(
        &mut self,
        vn: VarnodeId,
        new_vn: VarnodeId,
        lsb_offset: int4,
    ) {
        use kuna_base::address::calc_mask;
        // Bits shifted in above precision stay set.
        let mut new_consume: uintb = !0u64;
        // sizeof(uintb) == 8.
        if (lsb_offset as usize) < std::mem::size_of::<uintb>() {
            let vn_consume = self.vbank().get(vn).expect("transfer_varnode_properties: stale vn").get_consume();
            let new_size = self.vbank().get(new_vn).expect("transfer_varnode_properties: stale newVn").get_size();
            let mut fill_bits: uintb = 0;
            if lsb_offset != 0 {
                fill_bits = new_consume.wshl(8u32 * (std::mem::size_of::<uintb>() as u32 - lsb_offset as u32));
            }
            new_consume = (vn_consume.wshr(8u32 * lsb_offset as u32) | fill_bits) & calc_mask(new_size);
        }

        let vn_flags = self.vbank().get(vn).expect("transfer_varnode_properties: stale vn").get_flags()
            & (varnode_flags::directwrite | varnode_flags::addrforce);

        // Preserve addrforce setting.
        self.vbank_mut()
            .get_mut(new_vn)
            .expect("transfer_varnode_properties: stale newVn")
            .set_flags_pub(vn_flags);
        self.vbank_mut()
            .get_mut(new_vn)
            .expect("transfer_varnode_properties: stale newVn")
            .set_consume(new_consume);
    }

    // -----------------------------------------------------------------------
    // Input-varnode formalization (the xref-driving tail of setInputVarnode)
    // -----------------------------------------------------------------------

    /// Formally define a Varnode as a function input (C++
    /// `Funcdata::setInputVarnode`, `funcdata_varnode.cc:342`).
    ///
    /// The overlap pre-check ([`find_input_overlap`](Funcdata::find_input_overlap))
    /// is the pure `vbank` read; this drives the mutating tail:
    /// `vbank.setInput(vn)` (which runs the `xref` read-repointing callback, hence
    /// the [`banks_mut`](Funcdata::banks_mut) split-borrow), `setVarnodeProperties`,
    /// and the `funcp.hasEffect` unaffected/return-address marking.
    ///
    /// STUB(W10 spacebase-typing render): the C++ `funcp.hasEffect` tail marks
    /// saved-register / return-address *inputs* `unaffected`/`return_address` (the
    /// effect list is now populated by the RSP keystone, so `has_effect` returns the
    /// right class — see the transcribed ladder below).  Activating it on its own is
    /// *net-negative today*: marking the stack-pointer input `unaffected` removes the
    /// `v//rsp` placeholder local that currently binds a raw stack-pointer call
    /// argument, and the downstream chain that should re-render it as a typed
    /// `&v1`/`PTRSUB(v1,..)` stack reference (`ScopeLocal::restructureVarnode`'s
    /// stack-frame typing into `mystruct v1` + `annotateRawStackPtr` for additive
    /// uses) is not yet complete, so the arg falls back to the bare `RSP` register
    /// (regressing the `switchhide` call-arg render — `verify_w10_callarg_piece_
    /// switchhide_guard`).  The marking is therefore held until that render chain
    /// lands (LOSS recorded); `ActionRestrictLocal`'s loop over unaffected inputs
    /// (`restrict_local` loop 2) is inert in the meantime, which is faithful for the
    /// current (no-input-unaffected) IR.
    pub fn set_input_varnode(&mut self, vn: VarnodeId) -> KunaResult<VarnodeId> {
        // Already an input.
        if self.vbank().get(vn).expect("set_input_varnode: stale vn").is_input() {
            return Ok(vn);
        }
        // First check if it overlaps any other varnode (the pure vbank read).
        if let Some(invn) = self.find_input_overlap(vn)? {
            // Identical pre-existing input: discard the candidate, return invn.
            self.kuna_inherit_storage(invn, vn);
            return Ok(invn);
        }
        // Split-borrow both banks for the xref callback.
        let original_vn = vn;
        let vn = {
            let (vbank, obank) = self.banks_mut();
            let mut replace = Funcdata::replace_reads_thunk(obank);
            vbank.set_input(vn, &mut replace)?
        };
        self.kuna_rekey_storage_sources(original_vn, vn);
        self.set_varnode_properties(vn);
        self.apply_input_effect_marking(vn);
        Ok(vn)
    }

    /// Mark saved-register and return-address inputs using prototype effects.
    fn apply_input_effect_marking(&mut self, vn: VarnodeId) {
        let (vaddr, vsize) = {
            let v = self.vbank().get(vn).expect("apply_input_effect_marking: stale vn");
            (v.get_addr().clone(), v.get_size())
        };
        let effecttype = self.get_func_proto().has_effect(&vaddr, vsize);
        if effecttype == effect_type::UNAFFECTED {
            if let Some(v) = self.vbank_mut().get_mut(vn) {
                v.set_unaffected();
            }
        } else if effecttype == effect_type::RETURN_ADDRESS {
            if let Some(v) = self.vbank_mut().get_mut(vn) {
                // Should be unaffected over the course of the function.
                v.set_unaffected();
                v.set_return_address();
            }
        }
    }

    // -----------------------------------------------------------------------
    // Varnode deletion / teardown
    // -----------------------------------------------------------------------

    /// Delete the given Varnode (C++ `Funcdata::deleteVarnode`, inline in
    /// `funcdata.hh:302` — `vbank.destroy(vn)`).
    ///
    /// The bank refuses to destroy an integrated varnode (one with a def or
    /// descendants); that condition is the C++ `LowlevelError`. Check it before
    /// detaching the high, which still needs the live varnode's location.
    pub fn delete_varnode(&mut self, vn: VarnodeId) -> KunaResult<()> {
        self.vbank().check_destroy(vn)?;
        self.purge_high_on_free(vn);
        self.vbank_mut().destroy(vn)?;
        self.kuna_forget_storage_sources(vn);
        Ok(())
    }

    /// C++ `~Varnode()` (varnode.cc:629): detach the varnode from its HighVariable and
    /// drop the high if it is left unattached.
    ///
    /// `vbank.destroy()` runs `delete vn`, which fires this purge in C++; the Rust bank
    /// has no destructor, so every path that models `delete vn` runs it explicitly here
    /// before the varnode is freed.  Without it a destroyed varnode lingers in its
    /// HighVariable's `inst` list and a later naming pass (`get_name_representative`)
    /// derefs the freed vn.
    fn purge_high_on_free(&mut self, vn: VarnodeId) {
        if let Some(high) = self.vbank().get(vn).and_then(|v| v.get_high()) {
            self.high_remove_member(high, vn);
            if self.high_bank().is_unattached(high) {
                self.high_bank_mut().erase(high);
            }
        }
    }

    /// Create a new Varnode which is a \e clone of the given Varnode
    /// (C++ `Funcdata::cloneVarnode`, `funcdata_varnode.cc:254`).
    ///
    /// The new Varnode reuses the original's size/address/type, and copies only
    /// the small set of \e clonable property flags (annotation, externref,
    /// readonly, persist, addrtied, addrforce, indirect_creation, incidental_copy,
    /// volatil, mapped).  Used by [`Funcdata::clone_op`] when building the partial
    /// jump-table-recovery clone.
    pub fn clone_varnode(&mut self, vn: VarnodeId) -> VarnodeId {
        let (size, addr, ct, flags) = {
            let v = self.vbank().get(vn).expect("clone_varnode: stale vn");
            (v.get_size(), v.get_addr().clone(), Rc::clone(v.get_type()), v.get_flags())
        };
        let cloned = self.clone_varnode_fields(size, addr, ct, flags);
        if self.vbank().get(vn).unwrap().is_synthetic_literal() { self.vbank_mut().get_mut(cloned).unwrap().set_synthetic_literal(true); }
        let transport = self.kuna_is_call_transport(vn);
        self.kuna_inherit_storage(cloned, vn);
        if transport {
            self.kuna_mark_call_transport(cloned);
        }
        if let Some(size) = self.kuna_call_transport_projection_size(vn) {
            self.kuna_mark_call_transport_projection(cloned, size);
        }
        cloned
    }

    /// Clone a Varnode from a \e different function's bank into \b this one (the
    /// cross-function variant of [`clone_varnode`] used by `truncatedFlow`).
    pub fn clone_varnode_from(&mut self, src: &Funcdata, vn: VarnodeId) -> VarnodeId {
        let (size, addr, ct, flags) = {
            let v = src.vbank().get(vn).expect("clone_varnode_from: stale src vn");
            (v.get_size(), v.get_addr().clone(), Rc::clone(v.get_type()), v.get_flags())
        };
        let cloned = self.clone_varnode_fields(size, addr, ct, flags);
        if src.vbank().get(vn).unwrap().is_synthetic_literal() { self.vbank_mut().get_mut(cloned).unwrap().set_synthetic_literal(true); }
        self.kuna_extend_storage_sources(cloned, src.kuna_storage_sources(vn).iter().cloned());
        if src.kuna_is_call_transport(vn) {
            self.kuna_mark_call_transport(cloned);
        }
        if let Some(size) = src.kuna_call_transport_projection_size(vn) {
            self.kuna_mark_call_transport_projection(cloned, size);
        }
        cloned
    }

    /// Shared body of [`clone_varnode`]/[`clone_varnode_from`]: create the new
    /// Varnode and copy the small clonable flag set (C++ `cloneVarnode`).
    fn clone_varnode_fields(
        &mut self,
        size: int4,
        addr: Address,
        ct: Rc<Datatype>,
        flags: uint4,
    ) -> VarnodeId {
        use varnode_flags as vf;
        let newvn = self.vbank_mut().create(size, addr, ct);
        // These are the flags we allow to be cloned (funcdata_varnode.cc:259-265)
        let vflags = flags
            & (vf::annotation
                | vf::externref
                | vf::readonly
                | vf::persist
                | vf::addrtied
                | vf::addrforce
                | vf::indirect_creation
                | vf::incidental_copy
                | vf::volatil
                | vf::mapped);
        self.vbank_mut()
            .get_mut(newvn)
            .expect("clone_varnode: fresh vn")
            .set_flags_pub(vflags);
        newvn
    }

    /// Remove the given Varnode, replacing references with null and freeing it
    /// (C++ `Funcdata::destroyVarnode`, `funcdata_varnode.cc:274`).
    ///
    /// Ported faithfully: for every op reading `vn`, `op->clearInput(slot)`;
    /// if `vn` is written, `vn->def->setOutput(0)` and `vn->def = 0`; then
    /// `vn->destroyDescend()` and `vbank.destroy(vn)`.  Each step is a single,
    /// sequential single-arena borrow, so no `(vbank,obank)` split is needed.
    pub fn destroy_varnode(&mut self, vn: VarnodeId) -> KunaResult<()> {
        let readers: Vec<OpId> = self.descend_snapshot(vn);
        for op in readers {
            let slot = self.obank().get(op).map(|o| o.get_slot(vn)).unwrap_or(-1);
            if slot >= 0 {
                if let Some(o) = self.obank_mut().get_mut(op) {
                    o.clear_input(slot);
                }
                self.bump_cse_root(op);
            }
        }
        let def = self.vbank().get(vn).and_then(|v| v.get_def());
        if let Some(defop) = def {
            if let Some(o) = self.obank_mut().get_mut(defop) {
                o.set_output(None);
            }
            self.bump_cse_root(defop);
            self.vbank_mut().make_free_for_destroy(vn);
        }
        // ~Varnode(): if (high != 0) { high->remove(this); if (high->isUnattached())
        //   delete high; }  (varnode.cc:629).  See `purge_high_on_free`.
        self.purge_high_on_free(vn);
        self.vbank_mut().destroy_descend(vn);
        self.delete_varnode(vn)
    }

    /// Destroy the given Varnode and recursively any op (and its inputs) that
    /// produced it, provided nothing still reads it (C++
    /// `Funcdata::destroyVarnodeRecursive`, `funcdata_varnode.cc:545`).
    ///
    /// Ported faithfully: bail if the Varnode is auto-live or still has
    /// descendants; if it is not written, just free it; otherwise recurse into
    /// its defining op via `op_destroy_recursive`.
    pub fn destroy_varnode_recursive(&mut self, vn: VarnodeId) -> KunaResult<()> {
        let (auto_live, no_descend, written, def) = match self.vbank().get(vn) {
            Some(v) => (
                v.is_auto_live(),
                v.has_no_descend(),
                v.is_written(),
                v.get_def(),
            ),
            None => return Ok(()),
        };
        if auto_live || !no_descend {
            return Ok(());
        }
        if !written {
            return self.delete_varnode(vn);
        }
        if let Some(defop) = def {
            let mut scratch: Vec<OpId> = Vec::new();
            self.op_destroy_recursive(defop, &mut scratch);
        }
        Ok(())
    }

    /// Free / destroy Varnodes that no longer have any descendant reads (C++
    /// `Funcdata::clearDeadVarnodes`, `funcdata_varnode.cc:850`).
    ///
    /// Walks the location set; a no-descend input that is not locked is made
    /// free (and its cover cleared), and any now-free no-descend Varnode is
    /// removed from the bank.  Called at the tail of `ActionDeadCode::apply`
    /// after the op graph has been pruned.
    pub fn clear_dead_varnodes(&mut self) -> KunaResult<()> {
        // Collect first (the loop destroys Varnodes, invalidating the BTree
        // iterator); the C++ advances the iterator before any mutation.
        let candidates: Vec<VarnodeId> = self.vbank().iter_loc().collect();
        for vn in candidates {
            let v = match self.vbank().get(vn) {
                Some(v) => v,
                None => continue, // already destroyed this pass
            };
            if !v.has_no_descend() {
                continue;
            }
            if v.is_input() && !v.is_locked_input() {
                self.vbank_mut().make_free(vn);
                if let Some(vm) = self.vbank_mut().get_mut(vn) {
                    vm.clear_cover();
                }
            }
            if self.vbank().get(vn).map(|v| v.is_free()).unwrap_or(false) {
                self.delete_varnode(vn)?;
            }
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Input-overlap pre-check (the portable half of setInputVarnode)
    // -----------------------------------------------------------------------

    /// The overlap pre-check of `setInputVarnode` (C++
    /// `funcdata_varnode.cc:347-363`): does an existing input Varnode overlap the
    /// candidate `vn`?
    ///
    /// Returns:
    ///   - `Ok(Some(invn))` if a pre-existing input Varnode has the same size and
    ///     storage address (the candidate should be discarded for `invn`);
    ///   - `Ok(None)` if there is no overlapping input (the candidate may become
    ///     the input);
    ///   - `Err(..)` if an input Varnode overlaps but is *not* identical (the C++
    ///     `LowlevelError("Overlapping input varnodes")`).
    ///
    /// This is the portion of `setInputVarnode` that needs only a `vbank` read.
    /// The subsequent `vbank.setInput(vn)` mutation drives the `xref` callback and
    /// requires the `(vbank,obank)` split accessor (see the module doc); that
    /// mutating tail (plus the `funcp.hasEffect` unaffected/return-address marking,
    /// a W4 boundary) is the owner's / `funcdata_op`'s.
    pub fn find_input_overlap(&self, vn: VarnodeId) -> KunaResult<Option<VarnodeId>> {
        let v = self.vbank().get(vn).expect("find_input_overlap: stale vn");
        let vaddr = v.get_addr().clone();
        let vsize = v.get_size();
        // iter = vbank.beginDef(Varnode::input, vn->getAddr()+vn->getSize());
        // --iter -> previous input (comes before vn or intersects).  In def-tree
        // order inputs sort first, by Address then size; the element before the
        // lower_bound at `probe_addr` is the input with the greatest Address
        // strictly less than `probe_addr`.
        let probe_addr = &vaddr + (vsize as i64);
        let invn = match self.last_input_before(&probe_addr) {
            Some(id) => id,
            None => return Ok(None), // iter == beginDef(): nothing before
        };
        let other = self.vbank().get(invn).expect("find_input_overlap: stale invn");
        // Always true here by construction.
        if !other.is_input() {
            return Ok(None);
        }
        let ov1 = self.overlap_vn(vn, invn);
        let ov2 = self.overlap_vn(invn, vn);
        if ov1 != -1 || ov2 != -1 {
            if vsize == other.get_size() && &vaddr == other.get_addr() {
                return Ok(Some(invn));
            }
            return Err(KunaError::lowlevel("Overlapping input varnodes"));
        }
        Ok(None)
    }

    /// The input Varnode with the greatest Address strictly less than `addr`, in
    /// def-tree order — the `--iter` step-back of `beginDef(input, addr)`.
    fn last_input_before(&self, addr: &Address) -> Option<VarnodeId> {
        let mut last = None;
        // Inputs come out of the def tree in Address-then-size order.
        for id in self.vbank().iter_def_flag(varnode_flags::input) {
            let v = self.vbank().get(id).expect("last_input_before: stale vn");
            if v.get_addr().cmp(addr) == std::cmp::Ordering::Less {
                last = Some(id);
            } else {
                // Once we reach addresses >= addr we are past the lower_bound.
                break;
            }
        }
        last
    }

    /// `a->overlap(*b)` for two varnodes by id (C++ `Varnode::overlap`).
    fn overlap_vn(&self, a: VarnodeId, b: VarnodeId) -> int4 {
        let va = self.vbank().get(a).expect("overlap_vn: stale a");
        let vb = self.vbank().get(b).expect("overlap_vn: stale b");
        va.overlap(vb)
    }

    // -----------------------------------------------------------------------
    // Storage-range finders (C++ inline funcdata.hh delegates to vbank)
    // -----------------------------------------------------------------------

    /// Find the first input Varnode covered by the given range
    /// (C++ `Funcdata::findCoveredInput` → `vbank.findCoveredInput`,
    /// `funcdata.hh:312`).
    pub fn find_covered_input(&self, s: int4, loc: &Address) -> KunaResult<Option<VarnodeId>> {
        self.vbank().find_covered_input(s, loc)
    }

    /// Find the input Varnode that contains the given range
    /// (C++ `Funcdata::findCoveringInput` → `vbank.findCoveringInput`,
    /// `funcdata.hh:319`).
    pub fn find_covering_input(&self, s: int4, loc: &Address) -> KunaResult<Option<VarnodeId>> {
        self.vbank().find_covering_input(s, loc)
    }

    /// Check if an input Varnode exists that overlaps the given range
    /// (C++ `Funcdata::hasInputIntersection` → `vbank.hasInputIntersection`,
    /// `funcdata.hh:326`).
    pub fn has_input_intersection(&self, s: int4, loc: &Address) -> KunaResult<bool> {
        self.vbank().has_input_intersection(s, loc)
    }

    /// Find the input Varnode with the given size and storage address
    /// (C++ `Funcdata::findVarnodeInput` → `vbank.findInput`, `funcdata.hh:333`).
    pub fn find_varnode_input(&self, s: int4, loc: &Address) -> Option<VarnodeId> {
        self.vbank().find_input(s, loc)
    }

    /// Find a defined Varnode via its storage address and definition address
    /// (C++ `Funcdata::findVarnodeWritten` → `vbank.find`, `funcdata.hh:342`).
    ///
    /// `uniq == None` is the C++ `~0` "don't care" sentinel.  The def-op
    /// address/time confirmation is supplied by [`Funcdata::def_addr_time`].
    pub fn find_varnode_written(
        &self,
        s: int4,
        loc: &Address,
        pc: &Address,
        uniq: Option<uintm>,
    ) -> Option<VarnodeId> {
        self.vbank().find(s, loc, pc, uniq, &|op| self.def_addr_time(op))
    }

    // -----------------------------------------------------------------------
    // descend iteration helpers
    // -----------------------------------------------------------------------

    /// Iterate (a snapshot of) the ops reading `vn` as input, in `descend` order
    /// (C++ `vn->beginDescend()`..`endDescend()`).
    ///
    /// Returns a `Vec` because most callers mutate the graph while iterating (the
    /// C++ `op = *iter++` cursor-before-mutate idiom), and a borrowed iterator
    /// would alias the bank.  Order is the C++ `list` order exactly.
    pub fn descend_snapshot(&self, vn: VarnodeId) -> Vec<OpId> {
        self.vbank().get(vn).map(|v| v.descend_iter().collect()).unwrap_or_default()
    }

    /// Return the single op reading `vn`, or `None` if there are zero or more
    /// than one (C++ `Varnode::loneDescend`, `varnode.cc:301`).
    pub fn lone_descend(&self, vn: VarnodeId) -> Option<OpId> {
        let v = self.vbank().get(vn)?;
        let mut it = v.descend_iter();
        let first = it.next()?;
        if it.next().is_some() {
            return None; // more than one descendant
        }
        Some(first)
    }

    // -----------------------------------------------------------------------
    // linkSpacebaseSymbol / linkSymbolReference (the `&name` render payoff)
    // -----------------------------------------------------------------------

    /// C++ `Funcdata::linkSymbolReference` (`funcdata_varnode.cc:1214`), realized
    /// against the merged tree's HighVariable `kuna_*` symbol-reference fields.
    ///
    /// `offVn` is the constant **second input** to a `PTRSUB(spacebase, offset)`.
    /// The C++ recovers the Symbol the constant address refers to and stores it on
    /// the constant's HighVariable as a *reference* (`Varnode::setSymbolReference`
    /// -> `HighVariable::setSymbolReference(sym, off)` sets `symbol`/`symboloffset`,
    /// `variable.cc:283-289`).  The W4 `Symbol`/`SymbolEntry` layer is absent here,
    /// so the reference is parked as the same `kuna_name`/`symbol_offset`/
    /// `kuna_symbol_type` triple `ActionNameVars` uses for value reads; the printer
    /// reads it back in the `PrintC::opPtrsub` SPACEBASE arm (`printc.cc:1081`).
    ///
    /// Returns `true` when a Symbol reference was attached (the C++ non-null return,
    /// used by `linkSpacebaseSymbol` to decide whether to record the offVn for later
    /// default-naming).
    /// Resolve a `PTRSUB(spacebase, off)` offset constant `off_vn` to the stack-frame
    /// address it references (C++ `linkSymbolReference`'s
    /// `sb->getAddress(vn->getOffset(), in0->getSize(), op->getAddr())` prefix).
    /// Returns `None` when `off_vn` does not feed a spacebase `PTRSUB` (its lone
    /// descendant's `in(0)` is not a pointer-to-`TYPE_SPACEBASE`) or the address
    /// cannot be generated — the same early-`return 0` arms `link_symbol_reference`
    /// takes.  Shared by [`link_symbol_reference`] (the attach) and
    /// [`name_undefined_spacebase_symbols`] (the namerec rename pre-pass) so the two
    /// passes resolve the identical address.
    pub(crate) fn resolve_spacebase_ref_addr(&self, off_vn: VarnodeId) -> Option<Address> {
        // The PTRSUB this constant feeds.
        let op = self.lone_descend(off_vn)?;
        // The spacebase varnode.
        let in0 = self.obank().get(op).and_then(|o| o.get_in(0))?;
        // The kuna render reads the varnode
        // type for the same spacebase input (`op_ptrsub_ir` line in0 = get_type),
        // which after the W10 spacebase-input typing IS the pointer-to-spacebase;
        // use the same source so the action and the render agree.
        let (ptype, in0_size) = match self.vbank().get(in0) {
            Some(v) => (Rc::clone(v.get_type()), v.get_size()),
            None => return None,
        };
        if ptype.get_metatype() != type_metatype::TYPE_PTR {
            return None;
        }
        let sb = ptype.get_ptr_to()?;
        if sb.get_metatype() != type_metatype::TYPE_SPACEBASE {
            return None;
        }
        let off_const = self.vbank().get(off_vn)?.get_offset();
        let op_addr = self.obank().get(op)?.get_addr().clone();
        let manager = self.get_arch().manage();
        // C++ throws "Unable to generate proper address from spacebase"; a
        // failure to resolve simply means no reference is attached here.
        sb.spacebase_get_address(off_const, in0_size, &op_addr, manager)
    }

    fn link_symbol_reference(&mut self, off_vn: VarnodeId) -> bool {
        // Resolve the referenced stack-frame address
        // (the spacebase-PTRSUB prefix shared with the rename pre-pass).
        let addr = match self.resolve_spacebase_ref_addr(off_vn) {
            Some(a) => a,
            None => return false,
        };
        // off = (addr - entry.addr) + entry.offset.  `query_container_for_link`
        // performs exactly this lookup and offset arithmetic and returns the
        // display name + in-symbol byte offset + symbol type, or None when no
        // entry contains `addr` (the C++ `entry == 0 -> return 0`).
        //
        // C++ `sb->getMap()` returns the scope tied to the spacebase's space: the
        // LOCAL scope for a stack spacebase, the GLOBAL scope for a `ram`/global
        // spacebase (the `PTRSUB(spacebaseConstant, off)` `ActionConstantPtr`
        // builds, W10 type-seed).  Query the local scope first; on a miss fall back
        // to `glb`'s frozen global-scope snapshot (`name_for_global_varnode`, the
        // same `findContainer` + `(addr-entryAddr)+entryOffset` geometry restricted
        // to the global scope) so a mapped global array (`map addr r0x601060 int4
        // myarray[3][5]`) binds its name onto the offset constant's HighVariable.
        // `(display_name, sym_off, sym_type, is_name_undefined)` from whichever
        // scope contains `addr` (local stack frame first, then the global scope).
        // `info_is_global` is `true` when the `&symbol` reference resolved through the
        // GLOBAL scope (`sb->getMap()` returns `glb->getGlobalScope()` for a ram
        // spacebase) rather than the local frame.  A global Symbol is rendered by name
        // in the body but never declared as a local (C++
        // `emitScopeVarDecls(fd->getScopeLocal())`, printc.cc:2667); the flag is
        // carried onto the high so the printer's local decl loop skips it.  Resolve
        // the local frame first; on a miss fall back to the global scope.
        // The `&symbol` target address is a mapped (addr-tied) stack/global Symbol,
        // for which `SymbolEntry::inUse` is usepoint-independent — an invalid usepoint
        // resolves the same container the prior call did.
        let sb_usepoint = Address::new_invalid();
        let local_hit = crate::kuna_stackparamviews::backing_for_address(self, &addr, 1)
            .or_else(|| self.get_scope_local()
                .and_then(|lm| lm.query_container_for_link(&addr, &sb_usepoint)));
        let info_is_global = local_hit.is_none();
        let local_sid = local_hit.as_ref().map(|i| i.symbol);
        let resolved: Option<(String, int4, Option<Rc<Datatype>>, bool)> = match local_hit {
            Some(i) => Some((i.display_name, i.sym_off, i.sym_type, i.is_name_undefined)),
            None => {
                // Global-scope fallback: glb->getGlobalScope()->queryContainer.  A
                // global `map addr` symbol always has a defined name.  A data symbol
                // in a namespace is qualified as a read of it is (`pushSymbol` ->
                // `pushSymbolScope`), so `&ns::counter` keeps its path; a function's
                // path is the printer's (`kuna_funcptrnames`).
                let invalid = Address::new_invalid();
                self.get_arch()
                    .name_for_global_varnode_scoped(&addr, 1, &invalid)
                    .map(|(display_name, sym_off, sym_type, scope_path)| {
                        let code = sym_type
                            .as_ref()
                            .is_some_and(|t| t.get_metatype() == crate::dtype::type_metatype::TYPE_CODE);
                        let name = if scope_path.is_empty() || code {
                            display_name
                        } else {
                            crate::coreaction_cleanup::kuna_global_print_name(self, &display_name, &scope_path)
                        };
                        (name, sym_off, sym_type, false)
                    })
            }
        };
        let (info_display_name, info_sym_off, info_sym_type, info_is_name_undefined) =
            match resolved {
                Some(i) => i,
                None => return false,
            };
        // C++ `linkSpacebaseSymbol` (coreaction.cc:3015) attaches the reference even
        // for an undefined-named Symbol, then records the offVn in `namerec` so
        // `ActionNameVars::apply` renames the shared Symbol to `vN` (the render then
        // reads that final name).  The kuna namerec rename only reaches
        // whole-symbol-cover locals (`resolve_default_name` renames in the
        // database), so an undefined-named composite — an unmapped array auto-local
        // — is never given a `vN` here.  Binding its raw `$$undefNN` placeholder
        // onto the offset-constant high would leak it into the render
        // (`&$$undef00000001`); instead leave the reference unattached so the
        // printer's SPACEBASE arm falls back to the functional `PTRSUB(...)` form —
        // observably identical to the pre-render-finish state for an unmapped local.
        // A *mapped* Symbol (`map addr ... a[1]`) always has a defined name, so this
        // never suppresses the `&a` / `&myval.b` payoff.
        if info_is_name_undefined {
            return false;
        }
        // Parked on the constant's HighVariable.
        let high = match self.vbank().get(off_vn).and_then(|v| v.get_high()) {
            Some(h) => h,
            None => return false,
        };
        if let Some(h) = self.high_bank_mut().get_mut(high) {
            h.set_kuna_name(info_display_name);
            h.set_symbol_offset(info_sym_off);
            if let Some(t) = info_sym_type {
                h.set_symbol_type(t);
            }
            // A reference resolved through the global scope is not a local symbol;
            // mark it so the printer's local decl loop renders it by name only.
            h.set_kuna_global(info_is_global);
            // C++ `Varnode::setSymbolReference` (varnode.cc:465) →
            // `HighVariable::setSymbolReference(entry->getSymbol(), off)`: the
            // SYMBOL IDENTITY travels with the name/offset/type this bind just
            // copied.  kuna dropped it, which left the `<vardecl symref>` of a
            // stack aggregate materialized only through `&sym` — its whole high
            // is the constant PTRSUB operand, so no addr-tied instance exists to
            // re-derive a container from — with no resolvable id.  Local scope
            // only: a global reference's Symbol is not in the `LocalSymbolMap`
            // the wire id must key into.
            if let Some(sid) = local_sid {
                h.set_kuna_ref_symbol(sid);
            }
        }
        true
    }

    /// C++ `ActionNameVars::linkSpacebaseSymbol` (`coreaction.cc:3005`): look for
    /// `PTRSUB` ops off the given spacebase Varnode that encode a `&symbol`
    /// reference, and link each one's offset constant to its Symbol.
    ///
    /// The kuna mapped symbols always have a defined name (the `map addr` records),
    /// so the `isNameUndefined()` namerec arm — which would route an unnamed
    /// spacebase symbol through `buildDefaultName` — is a no-op for the corpus and
    /// is intentionally not reproduced (no symbol reaching here is name-undefined).
    pub fn link_spacebase_symbol(&mut self, vn: VarnodeId) {
        let (is_const, is_input) = match self.vbank().get(vn) {
            Some(v) => (v.is_constant(), v.is_input()),
            None => return,
        };
        if !is_const && !is_input {
            return;
        }
        // Snapshot the descend list (the body does not mutate it, but a snapshot
        // keeps the borrow short while link_symbol_reference takes &mut self).
        for op in self.descend_snapshot(vn) {
            if self.obank().get(op).map(|o| o.code()) != Some(OpCode::CPUI_PTRSUB) {
                continue;
            }
            let off_vn = match self.obank().get(op).and_then(|o| o.get_in(1)) {
                Some(v) => v,
                None => continue,
            };
            // namerec arm omitted (see doc).
            let _ = self.link_symbol_reference(off_vn);
        }
    }

    /// C++ `ActionNameVars::linkSpacebaseSymbol`'s namerec arm (coreaction.cc:3016)
    /// + the end-of-`apply` rename (coreaction.cc:3087-3094), realized as a pre-pass.
    ///
    /// In C++ `linkSpacebaseSymbol` records every `&symbol` reference whose Symbol is
    /// name-undefined into `namerec`, and `apply` later renames each such shared
    /// Symbol to its `buildDefaultName` (`v<base++>`).  Because a SINGLE Symbol object
    /// backs both the offset-constant reference high AND any body member-access high,
    /// that one rename makes both render the final `vN`.  The kuna naming model binds
    /// the name PER-HIGH off the *database* Symbol at query time, so the rename must
    /// land in the database BEFORE the body highs are queried — i.e. this runs as a
    /// pre-pass, ahead of the main `linkSymbols` per-space naming loop.  Sharing the
    /// `base` counter with that loop reproduces the C++ namerec ordering (the
    /// spacebase `&symbol` references, recorded in the const-space pass, are renamed
    /// ahead of the body-only locals), so a stack struct addressed by `&v1` is `v1`.
    ///
    /// Walks every spacebase Varnode's `PTRSUB` descendants, resolves each to its
    /// referenced stack address, and renames the undefined LOCAL whole-symbol there
    /// ([`ScopeLocal::name_undefined_spacebase_symbol`]).  Mapped symbols already
    /// carry a defined name and are untouched.  Returns nothing; `base` advances per
    /// renamed symbol.
    pub fn name_undefined_spacebase_symbols(&mut self, base: &mut int4) {
        if self.get_scope_local().is_none() {
            return;
        }
        // C++ `linkSymbols`' FIRST loop walks the CONSTANT space only
        // (coreaction.cc:3040-3047) and calls `linkSpacebaseSymbol` on each constant
        // spacebase Varnode, pushing its undefined `&symbol` references into `namerec`
        // ahead of every per-space body high.  The non-const (register/stack) spacebase
        // references are recorded LATER, interleaved with the body highs in the
        // per-space loop (coreaction.cc:3055-3074), so they must NOT be front-loaded
        // here — doing so steals a low `vN` from a body local that precedes the
        // spacebase Varnode in location order (the switchmulti `v1` regression).  The
        // per-space spacebase rename is driven from the body naming walk via
        // [`name_undefined_spacebase_symbol_for_vn`] at each spacebase Varnode's
        // location-ordered position.
        let all_locs: Vec<VarnodeId> = self.vbank().iter_loc().collect();
        for vn in all_locs {
            // C++ first loop is restricted to the CONSTANT space; a Varnode in the
            // constant space is exactly `isConstant()`.
            let (is_const, is_sb) = match self.vbank().get(vn) {
                Some(v) => (v.is_constant(), v.is_spacebase()),
                None => continue,
            };
            if !is_const || !is_sb {
                continue;
            }
            self.name_undefined_spacebase_symbol_for_vn(vn, base);
        }
    }

    /// Per-Varnode arm of C++ `ActionNameVars::linkSpacebaseSymbol`
    /// (coreaction.cc:3009-3022) restricted to the namerec rename: for the given
    /// spacebase Varnode `vn`, walk its `PTRSUB` descendants, resolve each to its
    /// referenced stack address, and rename the undefined LOCAL whole-symbol there
    /// (consuming `base`).  Invoked at `vn`'s location-ordered position — from the
    /// const-space pre-pass for constant spacebases and from the body naming walk for
    /// register/stack-space spacebases — so the `base` ordering reproduces the C++
    /// `namerec` push order (location order, spacebase ref before the same Varnode's
    /// body high).
    pub fn name_undefined_spacebase_symbol_for_vn(&mut self, vn: VarnodeId, base: &mut int4) {
        if self.get_scope_local().is_none() {
            return;
        }
        // linkSpacebaseSymbol head.
        let (is_const, is_input) = match self.vbank().get(vn) {
            Some(v) => (v.is_constant(), v.is_input()),
            None => return,
        };
        if !is_const && !is_input {
            return;
        }
        for op in self.descend_snapshot(vn) {
            if self.obank().get(op).map(|o| o.code()) != Some(OpCode::CPUI_PTRSUB) {
                continue;
            }
            let off_vn = match self.obank().get(op).and_then(|o| o.get_in(1)) {
                Some(v) => v,
                None => continue,
            };
            // The same address the attach pass uses.
            let addr = match self.resolve_spacebase_ref_addr(off_vn) {
                Some(a) => a,
                None => continue,
            };
            // Recorded in namerec, renamed in apply via buildDefaultName.
            if let Some(lm) = self.get_scope_local_mut() {
                let _ = lm.name_undefined_spacebase_symbol(&addr, base);
            }
        }
    }

    // -----------------------------------------------------------------------
    // linkProtoPartial (the struct-return field-binding render payoff)
    // -----------------------------------------------------------------------

    /// C++ `PieceNode::findRoot` (`op.cc:854`): walk up the CONCAT/PIECE tree from
    /// the given `vn` to the maximal Varnode that contains it as storage, following
    /// the backward path through `CPUI_PIECE` operations.  Every node along the path
    /// (except the root) is marked `isProtoPartial()` or `isAddrTied()`.
    ///
    /// The `compareOrder` tie-break (more than one valid PIECE descendant attaches
    /// to the earliest one) needs the block graph; it is reproduced faithfully via
    /// [`crate::block::pcodeop_compare_order`].  A faithful port of the C++.
    pub fn piece_find_root(&mut self, mut vn: VarnodeId) -> VarnodeId {
        loop {
            let (pp, at) = match self.vbank().get(vn) {
                Some(v) => (v.is_proto_partial(), v.is_addr_tied()),
                None => return vn,
            };
            if !pp && !at {
                break;
            }
            let vn_addr = self.vbank().get(vn).expect("piece_find_root: stale vn").get_addr().clone();
            let vn_size = self.vbank().get(vn).expect("piece_find_root: stale vn").get_size();
            let mut piece_op: Option<OpId> = None;
            for op in self.descend_snapshot(vn) {
                if self.obank().get(op).map(|o| o.code()) != Some(OpCode::CPUI_PIECE) {
                    continue;
                }
                let slot = self.obank().get(op).expect("piece_find_root: stale op").get_slot(vn);
                let out = match self.obank().get(op).and_then(|o| o.get_out()) {
                    Some(o) => o,
                    None => continue,
                };
                let mut addr =
                    self.vbank().get(out).expect("piece_find_root: stale out").get_addr().clone();
                let big_endian = addr.get_space().map(|s| s.is_big_endian()).unwrap_or(false);
                if big_endian == (slot == 1) {
                    let other = self
                        .obank()
                        .get(op)
                        .and_then(|o| o.get_in(1 - slot))
                        .expect("piece_find_root: null PIECE input");
                    let other_size =
                        self.vbank().get(other).expect("piece_find_root: stale other").get_size();
                    // cast: a Varnode size (int4, small non-negative) widened to the
                    // i64 the `Address + offset` operator takes; lossless and
                    // sign-preserving (C++ `addr + op->getIn(1-slot)->getSize()`).
                    addr = &addr + other_size as i64;
                }
                // Allow for possible join address.
                if addr.renormalize(vn_size, self.get_arch().manage()).is_err() {
                    continue;
                }
                if addr == vn_addr {
                    match piece_op {
                        Some(prev) => {
                            // C++ op.cc:870-871:
                            //   compareOrder(pieceOp) non-zero replaces pieceOp = op;
                            // compareOrder returns -1/+1/0 (op.cc:806); the C++
                            // `if(non-zero)` replaces the incumbent on BOTH -1 and
                            // +1 and keeps it only on 0 (incomparable).  Faithful
                            // predicate is `!= 0`, not `< 0`.
                            if self.op_compare_order(op, prev) != 0 {
                                piece_op = Some(op);
                            }
                        }
                        None => piece_op = Some(op),
                    }
                }
            }
            let pop = match piece_op {
                Some(p) => p,
                None => break,
            };
            vn = match self.obank().get(pop).and_then(|o| o.get_out()) {
                Some(o) => o,
                None => break,
            };
        }
        vn
    }

    /// C++ `PcodeOp::compareOrder` (`op.cc:808`) at the Funcdata level: returns -1
    /// if `op_a` precedes `op_b`, +1 if it follows, 0 if incomparable.
    fn op_compare_order(&mut self, op_a: OpId, op_b: OpId) -> int4 {
        let parent_a = self.obank().get(op_a).and_then(|o| o.get_parent());
        let parent_b = self.obank().get(op_b).and_then(|o| o.get_parent());
        let (pa, pb) = match (parent_a, parent_b) {
            (Some(a), Some(b)) => (a, b),
            _ => return 0,
        };
        let a = self.obank().get(op_a).expect("op_compare_order: stale op_a").clone();
        let b = self.obank().get(op_b).expect("op_compare_order: stale op_b").clone();
        crate::block::pcodeop_compare_order(self.bblocks_mut(), &a, pa, &b, pb)
    }

    // -----------------------------------------------------------------------
    // totalReplace (def-use rewiring; sequenced single-arena borrows)
    // -----------------------------------------------------------------------

    /// Replace all read references of `vn` with `newvn`
    /// (C++ `Funcdata::totalReplace`, `funcdata_varnode.cc:1495`).
    ///
    /// Detach the old reader list once and restore stale and unprocessed
    /// entries in their original order, including on a partial failure.
    pub fn total_replace(&mut self, vn: VarnodeId, newvn: VarnodeId) -> KunaResult<()> {
        self.kuna_inherit_storage(newvn, vn);
        if vn == newvn {
            return Ok(());
        }
        // Consume the old list in order. Removing its front after every read
        // would shift the remaining readers once per slot.
        let Some(mut readers) = self.vbank_mut().take_readers(vn) else { return Ok(()) };
        let mut result = Ok(());
        readers.retain(|&mut op| {
            if result.is_err() {
                return true;
            }
            let Some(reader) = self.obank().get(op) else { return true };
            let i = reader.get_slot(vn);
            if i == reader.num_input() {
                return true;
            }
            crate::kuna_varhomes::note_read(self, op, vn, newvn);
            // Even if adding the new read fails, this slot was already cleared.
            result = self.op_set_input_local(op, newvn, i);
            false
        });
        self.vbank_mut().restore_readers(vn, readers);
        result
    }

    /// Combine two contiguous input Varnodes into one logical input (C++
    /// `Funcdata::combineInputVarnodes`, `funcdata_varnode.cc:383`).
    ///
    /// A new Varnode covering both originals is created and marked as a function
    /// input.  Each `CPUI_PIECE` reading the two originals becomes a `CPUI_COPY`
    /// reading the new whole; any *other* reader of an original is repointed to a
    /// `SUBPIECE` of the new whole.  The originals are destroyed.  Drives
    /// `RuleDoubleOut::applyOp` (double-precision register-pair recombine).
    pub fn combine_input_varnodes(
        &mut self,
        vn_hi: VarnodeId,
        vn_lo: VarnodeId,
    ) -> KunaResult<()> {
        let (hi_is_input, hi_addr, hi_size) = {
            let v = self.vbank().get(vn_hi).expect("combine_input_varnodes: stale vnHi");
            (v.is_input(), v.get_addr().clone(), v.get_size())
        };
        let (lo_is_input, lo_addr, lo_size) = {
            let v = self.vbank().get(vn_lo).expect("combine_input_varnodes: stale vnLo");
            (v.is_input(), v.get_addr().clone(), v.get_size())
        };
        if !hi_is_input || !lo_is_input {
            return Err(KunaError::lowlevel("Varnodes being combined are not inputs"));
        }
        // Compute contiguity by endianness.
        let is_contiguous: bool;
        let addr: Address;
        if lo_addr.is_big_endian() {
            addr = hi_addr.clone();
            let otheraddr = &hi_addr + hi_size as i64;
            is_contiguous = otheraddr == lo_addr;
        } else {
            addr = lo_addr.clone();
            let otheraddr = &lo_addr + lo_size as i64;
            is_contiguous = otheraddr == hi_addr;
        }
        if !is_contiguous {
            return Err(KunaError::lowlevel(
                "Input varnodes being combined are not contiguous",
            ));
        }

        // Partition the readers of vnHi/vnLo: PIECE(vnHi,vnLo) ops vs. all others.
        let mut piece_list: Vec<OpId> = Vec::new();
        let mut other_ops_hi = false;
        let mut other_ops_lo = false;
        for op in self.descend_snapshot(vn_hi) {
            let o = self.obank().get(op).expect("combine_input_varnodes: stale hi reader");
            if o.code() == OpCode::CPUI_PIECE
                && o.get_in(0) == Some(vn_hi)
                && o.get_in(1) == Some(vn_lo)
            {
                piece_list.push(op);
            } else {
                other_ops_hi = true;
            }
        }
        for op in self.descend_snapshot(vn_lo) {
            let o = self.obank().get(op).expect("combine_input_varnodes: stale lo reader");
            if o.code() != OpCode::CPUI_PIECE
                || o.get_in(0) != Some(vn_hi)
                || o.get_in(1) != Some(vn_lo)
            {
                other_ops_lo = true;
            }
        }
        for &piece in &piece_list {
            self.op_remove_input(piece, 1);
            self.op_unset_input(piece, 0);
        }

        // If non-PIECE readers exist, build replacement SUBPIECEs of the new whole.
        let mut sub_hi: Option<OpId> = None;
        let mut sub_lo: Option<OpId> = None;
        if other_ops_hi {
            let bb = self.bblocks_get_block(0);
            let bbstart = self.bblocks_block_start(bb);
            let op = self.new_op(2, bbstart);
            self.op_set_opcode_code(op, OpCode::CPUI_SUBPIECE);
            let con = self.new_constant(4, lo_size as uintb);
            self.op_set_input(op, con, 1)?;
            let new_hi = self.new_varnode_out(hi_size, &hi_addr, op)?;
            self.op_insert_begin(op, bb);
            self.total_replace(vn_hi, new_hi)?;
            sub_hi = Some(op);
        }
        if other_ops_lo {
            let bb = self.bblocks_get_block(0);
            let bbstart = self.bblocks_block_start(bb);
            let op = self.new_op(2, bbstart);
            self.op_set_opcode_code(op, OpCode::CPUI_SUBPIECE);
            let con = self.new_constant(4, 0);
            self.op_set_input(op, con, 1)?;
            let new_lo = self.new_varnode_out(lo_size, &lo_addr, op)?;
            self.op_insert_begin(op, bb);
            self.total_replace(vn_lo, new_lo)?;
            sub_lo = Some(op);
        }

        let out_size = hi_size + lo_size;
        self.delete_varnode(vn_hi)?;
        self.delete_varnode(vn_lo)?;
        let in_vn = self.new_varnode(out_size, &addr, None);
        let in_vn = self.set_input_varnode(in_vn)?;
        for &piece in &piece_list {
            self.op_set_input(piece, in_vn, 0)?;
            self.op_set_opcode_code(piece, OpCode::CPUI_COPY);
        }
        if let Some(op) = sub_hi {
            self.op_set_input(op, in_vn, 0)?;
        }
        if let Some(op) = sub_lo {
            self.op_set_input(op, in_vn, 0)?;
        }
        Ok(())
    }

    /// Adjust input Varnodes contained in the given range (C++
    /// `Funcdata::adjustInputVarnodes`, `funcdata_varnode.cc:496`).
    ///
    /// After this call a single \e input Varnode fills the range; any prior input
    /// Varnodes contained in it are redefined as a `CPUI_SUBPIECE` off the new
    /// whole.  This is what recombines a register-pair that an earlier heritage
    /// `refinement` split into two contiguous sub-size input pieces (e.g. an
    /// 8-byte float register read whose low/high halves were split because a
    /// lane-COPY return write made the disjoint range's max write size 4) back
    /// into one whole input — driven by `ActionUnjustifiedParams`.
    pub fn adjust_input_varnodes(&mut self, addr: &Address, sz: int4) -> KunaResult<()> {
        // Gather inputs whose start is within [addr, endaddr].
        let end_off = addr.get_offset().wrapping_add((sz - 1) as u64);
        let space = match addr.get_space() {
            Some(s) => Rc::clone(s),
            None => return Ok(()),
        };
        let mut inlist: Vec<VarnodeId> = Vec::new();
        // beginDef(input,addr)..endDef(input,endaddr): the input def-set is
        // Address-then-size ordered; select inputs in this space whose start
        // offset is within [addr.offset, endaddr.offset].
        for id in self.vbank().iter_def_flag(varnode_flags::input) {
            let v = self.vbank().get(id).expect("adjust_input_varnodes: stale input");
            let vaddr = v.get_addr();
            if vaddr.get_space().map_or(true, |s| !Rc::ptr_eq(s, &space)) {
                continue;
            }
            let voff = vaddr.get_offset();
            if voff < addr.get_offset() || voff > end_off {
                continue;
            }
            if voff.wrapping_add((v.get_size() - 1) as u64) > end_off {
                return Err(KunaError::lowlevel("Cannot properly adjust input varnodes"));
            }
            inlist.push(id);
        }

        let bb = self.bblocks_get_block(0);
        let fdaddr = self.get_address().clone();
        // Pull each intersecting input out as a SUBPIECE placeholder of the whole.
        for i in 0..inlist.len() {
            let vn = inlist[i];
            let (is_input, vsize, vaddr) = {
                let v = self.vbank().get(vn).expect("adjust_input_varnodes: stale vn");
                (v.is_input(), v.get_size(), v.get_addr().clone())
            };
            let sa = addr.justified_contain(sz, &vaddr, vsize, false);
            if !is_input || sa < 0 || sz <= vsize {
                return Err(KunaError::lowlevel("Bad adjustment to input varnode"));
            }
            let subop = self.new_op(2, fdaddr.clone());
            self.op_set_opcode_code(subop, OpCode::CPUI_SUBPIECE);
            let con = self.new_constant(4, sa as uintb);
            self.op_set_input(subop, con, 1)?;
            let newvn = self.new_varnode_out(vsize, &vaddr, subop)?;
            // newvn must not be free in order to give all vn's descendants
            self.op_insert_begin(subop, bb);
            self.total_replace(vn, newvn)?;
            // Get rid of the old input before creating the new input.
            self.delete_varnode(vn)?;
            inlist[i] = newvn;
        }

        // Now create the new whole input.
        let invn = self.new_varnode(sz, addr, None);
        let invn = self.set_input_varnode(invn)?;
        // The new input may cause new heritage / "Heritage AFTER dead removal"
        // errors, so tell heritage to ignore it.
        self.vbank_mut()
            .get_mut(invn)
            .expect("adjust_input_varnodes: new whole input")
            .set_write_mask();
        // Now change all old inputs to be created as SUBPIECE from the new input.
        for &newvn in &inlist {
            let def = self
                .vbank()
                .get(newvn)
                .expect("adjust_input_varnodes: stale newvn")
                .get_def()
                .expect("adjust_input_varnodes: newvn has SUBPIECE def");
            self.op_set_input(def, invn, 0)?;
        }
        Ok(())
    }

    /// Set input `slot` of `op` to read `vn` (C++ `Funcdata::opSetInput`,
    /// `funcdata_op.cc:104`), replicated for the `totalReplace` rewiring.
    ///
    /// Only for `total_replace`, which has already detached the old reader list.
    /// Preserve the per-read constant clone and dirty tracking of `opSetInput`.
    fn op_set_input_local(&mut self, op: OpId, mut vn: VarnodeId, slot: int4) -> KunaResult<()> {
        if self.obank().get(op).and_then(|o| o.get_in(slot)) == Some(vn) {
            return Ok(());
        }
        // Constants get only one descendant (unless spacebase): clone on reuse.
        {
            let v = self.vbank().get(vn).expect("op_set_input: stale vn");
            if v.is_constant() && !v.has_no_descend() && !v.is_spacebase() {
                let sz = v.get_size();
                let off = v.get_offset();
                let cvn = self.new_constant(sz, off);
                // copySymbol copies the data-type; the symbol/typelock
                // markup is the W4 symbol boundary.  -- STUB(W4): mapentry/typelock.
                let ty = self.vbank().get(vn).expect("op_set_input: stale vn").get_type().clone();
                self.vbank_mut().get_mut(cvn).expect("op_set_input: stale cvn").update_type(ty);
                vn = cvn;
            }
        }
        if slot != 0 {
            self.bump_cse_root(op);
        }
        let old = self.obank().get(op).and_then(|o| o.get_in(slot));
        if let Some(oldvn) = old {
            self.vbank_mut().note_detached_read(oldvn);
            self.obank_mut().get_mut(op).expect("op_set_input: stale op").clear_input(slot);
        }
        // Descend add BEFORE setInput (ordering is load-bearing).
        self.vbank_mut().add_descend(vn, op)?;
        self.obank_mut().get_mut(op).expect("op_set_input: stale op").set_input(Some(vn), slot);
        Ok(())
    }

    /// Treat the given Varnode as read-only, look up its value in the LoadImage
    /// and replace read references with the value as a constant Varnode (C++
    /// `Funcdata::fillinReadOnly`, `funcdata_varnode.cc:653`).
    ///
    /// Returns `true` if any change was made.  Driven by `ActionVarnodeProps` when
    /// `glb->readonlypropagate` is set (the `option readonly` switch).  The float
    /// cluster's `v1 = 1.1234567812345` initializers come from folding the
    /// IEEE-754 bytes that live in read-only RAM into a constant here.
    pub fn fillin_read_only(&mut self, vn: VarnodeId) -> KunaResult<bool> {
        // Can't replace output.
        let (is_written, defop) = {
            let v = self.vbank().get(vn).expect("fillin_read_only: stale vn");
            (v.is_written(), v.get_def())
        };
        if is_written {
            let defop = defop.expect("fillin_read_only: written vn has no def");
            let is_marker = self.obank().get(defop).expect("fillin_read_only: stale def").is_marker();
            if is_marker {
                self.obank_mut()
                    .get_mut(defop)
                    .expect("fillin_read_only: stale def")
                    .set_additional_flag(crate::op::pcodeop_addlflags::warning);
            } else {
                let already_warned =
                    self.obank().get(defop).expect("fillin_read_only: stale def").is_warning();
                if !already_warned {
                    self.obank_mut()
                        .get_mut(defop)
                        .expect("fillin_read_only: stale def")
                        .set_additional_flag(crate::op::pcodeop_addlflags::warning);
                    let (addr_force, no_descend) = {
                        let v = self.vbank().get(vn).expect("fillin_read_only: stale vn");
                        (v.is_addr_force(), v.has_no_descend())
                    };
                    if !addr_force || !no_descend {
                        let (spcname, vaddr) = {
                            let v = self.vbank().get(vn).expect("fillin_read_only: stale vn");
                            (v.get_space().get_name().to_string(), v.get_addr().clone())
                        };
                        let mut s = format!("Read-only address ({},", spcname);
                        let _ = vaddr.print_raw(&mut s);
                        s.push_str(") is written");
                        let defaddr = self.obank().get(defop).expect("fillin_read_only").get_addr().clone();
                        self.warning(&s, &defaddr);
                    }
                }
            }
            return Ok(false); // No change was made
        }

        // Exceeds precision.
        let vnsize = self.vbank().get(vn).expect("fillin_read_only: stale vn").get_size();
        if (vnsize as usize) > std::mem::size_of::<uintb>() {
            return Ok(false);
        }

        let (vaddr, big_endian) = {
            let v = self.vbank().get(vn).expect("fillin_read_only: stale vn");
            (v.get_addr().clone(), v.get_space().is_big_endian())
        };
        let glb = self.get_arch().clone();
        let mut bytes = [0u8; 32];
        if glb.loader_fill(&mut bytes[..vnsize as usize], &vaddr).is_err() {
            // Could not get value from LoadImage: treat as writeable.
            self.vbank_mut()
                .get_mut(vn)
                .expect("fillin_read_only: stale vn")
                .clear_flags_pub(varnode_flags::readonly);
            return Ok(true);
        }

        // Assemble the constant, honoring the space endianness (C++ shifts the
        // accumulator left a byte per step, most-significant byte first).
        let mut res: uintb = 0;
        if big_endian {
            for b in &bytes[..vnsize as usize] {
                res = res.wshl(8) | (*b as uintb);
            }
        } else {
            for b in bytes[..vnsize as usize].iter().rev() {
                res = res.wshl(8) | (*b as uintb);
            }
        }

        // Replace all references to vn.
        let locktype: Option<Rc<Datatype>> = {
            let v = self.vbank().get(vn).expect("fillin_read_only: stale vn");
            if v.is_type_lock() {
                Some(Rc::clone(v.get_type()))
            } else {
                None
            }
        };

        let mut changemade = false;
        let readers = self.descend_snapshot(vn);
        for op in readers {
            // A stale -1 means this read was already retired
            // by a prior INDIRECT->COPY rewrite; the C++ descend entry is 1:1, so
            // re-resolve per entry and skip if vn is no longer read here.
            let i = self.obank().get(op).map(|o| o.get_slot(vn)).unwrap_or(-1);
            if i < 0 {
                continue;
            }
            let is_marker = self.obank().get(op).expect("fillin_read_only: stale op").is_marker();
            if is_marker {
                let code = self.obank().get(op).expect("fillin_read_only: stale op").code();
                if code != OpCode::CPUI_INDIRECT || i != 0 {
                    continue;
                }
                let outvn = match self.obank().get(op).expect("fillin_read_only: stale op").get_out() {
                    Some(o) => o,
                    None => continue,
                };
                // Ignore indirect to itself.
                let same_addr = {
                    let ov = self.vbank().get(outvn).expect("fillin_read_only: stale outvn");
                    ov.get_addr() == &vaddr
                };
                if same_addr {
                    continue;
                }
                // Change the indirect to a COPY.
                self.op_remove_input(op, 1);
                self.op_set_opcode_code(op, OpCode::CPUI_COPY);
            }
            let cvn = self.new_constant(vnsize, res);
            if let Some(lt) = &locktype {
                self.vbank_mut()
                    .get_mut(cvn)
                    .expect("fillin_read_only: stale cvn")
                    .update_type_locked(Rc::clone(lt), true, true);
            }
            self.op_set_input(op, cvn, i)?;
            changemade = true;
        }
        Ok(changemade)
    }

    /// Replace every read reference of the given Varnode with a constant value
    /// (C++ `Funcdata::totalReplaceConstant`, `funcdata_varnode.cc:1517`).
    ///
    /// A new constant Varnode is created for each read site.  For any marker op
    /// (MULTIEQUAL/INDIRECT) a single COPY op is inserted and the marker input is
    /// set to the COPY output (constants may not go directly into a marker).
    /// Driven by `ActionVarnodeProps` for a Varnode whose consumed bits and
    /// non-zero mask are disjoint (it can only carry the value 0).
    pub fn total_replace_constant(&mut self, vn: VarnodeId, val: uintb) -> KunaResult<()> {
        let vnsize = self.vbank().get(vn).expect("total_replace_constant: stale vn").get_size();
        // The single shared COPY for marker reads.
        let mut copyop: Option<OpId> = None;
        let readers = self.descend_snapshot(vn);
        for op in readers {
            let i = self.obank().get(op).map(|o| o.get_slot(vn)).unwrap_or(-1);
            if i < 0 {
                continue;
            }
            let is_marker = self.obank().get(op).expect("total_replace_constant: stale op").is_marker();
            let newrep: VarnodeId = if is_marker {
                // Do not put constant directly in marker.
                if let Some(existing) = copyop {
                    self.obank()
                        .get(existing)
                        .expect("total_replace_constant: stale copyop")
                        .get_out()
                        .expect("total_replace_constant: copyop has no out")
                } else {
                    let (is_written, def) = {
                        let v = self.vbank().get(vn).expect("total_replace_constant: stale vn");
                        (v.is_written(), v.get_def())
                    };
                    let cop = if is_written {
                        let defop = def.expect("total_replace_constant: written vn has no def");
                        let defaddr =
                            self.obank().get(defop).expect("total_replace_constant: stale def").get_addr().clone();
                        let cop = self.new_op(1, defaddr);
                        self.op_set_opcode_code(cop, OpCode::CPUI_COPY);
                        let newrep = self.new_unique_out(vnsize, cop)?;
                        let con = self.new_constant(vnsize, val);
                        self.op_set_input(cop, con, 0)?;
                        self.op_insert_after(cop, defop);
                        let _ = newrep;
                        cop
                    } else {
                        let bb = self.bblocks_get_block(0);
                        let bbstart = self.bblocks_block_start(bb);
                        let cop = self.new_op(1, bbstart);
                        self.op_set_opcode_code(cop, OpCode::CPUI_COPY);
                        let _newrep = self.new_unique_out(vnsize, cop)?;
                        let con = self.new_constant(vnsize, val);
                        self.op_set_input(cop, con, 0)?;
                        self.op_insert_begin(cop, bb);
                        cop
                    };
                    copyop = Some(cop);
                    self.obank()
                        .get(cop)
                        .expect("total_replace_constant: stale copyop")
                        .get_out()
                        .expect("total_replace_constant: copyop has no out")
                }
            } else {
                self.new_constant(vnsize, val)
            };
            self.op_set_input(op, newrep, i)?;
        }
        Ok(())
    }

    /// Model the given Varnode's volatile read/write as a special user op (C++
    /// `Funcdata::replaceVolatile`, `funcdata_varnode.cc:733`).
    ///
    /// The Varnode (assumed not fully linked) is replaced by a temporary within
    /// the data-flow, and its address becomes a CALLOTHER (volatile-read /
    /// volatile-write builtin) parameter, so the read/write side effect survives.
    /// Returns `true` if a change was made.  Driven by `ActionVarnodeProps` for a
    /// volatile Varnode.  The builtin user-op *index* is a fixed constant
    /// (`UserPcodeOp::BUILTIN_VOLATILE_{READ,WRITE}`); the C++ `registerBuiltin`
    /// side-effect (installing the op for the print pass) is the userop-print
    /// wave's, so the index is used directly here.
    pub fn replace_volatile(&mut self, vn: VarnodeId) -> KunaResult<bool> {
        use crate::userop::{BUILTIN_VOLATILE_READ, BUILTIN_VOLATILE_WRITE};
        let (is_written, vaddr, vnsize, is_type_lock) = {
            let v = self.vbank().get(vn).expect("replace_volatile: stale vn");
            (v.is_written(), v.get_addr().clone(), v.get_size(), v.is_type_lock())
        };
        let newop: OpId;
        if is_written {
            // A written value -> volatile write.
            let no_descend =
                self.vbank().get(vn).expect("replace_volatile: stale vn").has_no_descend();
            if !no_descend {
                return Err(KunaError::lowlevel("Volatile memory was propagated"));
            }
            let defop = self
                .vbank()
                .get(vn)
                .expect("replace_volatile: stale vn")
                .get_def()
                .expect("replace_volatile: written vn has no def");
            let defaddr =
                self.obank().get(defop).expect("replace_volatile: stale def").get_addr().clone();
            newop = self.new_op(3, defaddr);
            self.op_set_opcode_code(newop, OpCode::CPUI_CALLOTHER);
            let idx_con = self.new_constant(4, BUILTIN_VOLATILE_WRITE as uintb);
            self.op_set_input(newop, idx_con, 0)?;
            let annote = self.new_code_ref(&vaddr);
            self.vbank_mut()
                .get_mut(annote)
                .expect("replace_volatile: stale annote")
                .set_flags_pub(varnode_flags::volatil);
            self.op_set_input(newop, annote, 1)?;
            let tmp = self.new_unique(vnsize, None);
            self.op_set_output(defop, tmp)?;
            self.op_set_input(newop, tmp, 2)?;
            self.op_insert_after(newop, defop);
        } else {
            // A read value -> volatile read.
            // Dead.
            let no_descend =
                self.vbank().get(vn).expect("replace_volatile: stale vn").has_no_descend();
            if no_descend {
                return Ok(false);
            }
            let readop = self
                .lone_descend(vn)
                .ok_or_else(|| KunaError::lowlevel("Volatile memory value used more than once"))?;
            let readaddr =
                self.obank().get(readop).expect("replace_volatile: stale readop").get_addr().clone();
            newop = self.new_op(2, readaddr);
            self.op_set_opcode_code(newop, OpCode::CPUI_CALLOTHER);
            let tmp = self.new_unique_out(vnsize, newop)?;
            let idx_con = self.new_constant(4, BUILTIN_VOLATILE_READ as uintb);
            self.op_set_input(newop, idx_con, 0)?;
            let annote = self.new_code_ref(&vaddr);
            self.vbank_mut()
                .get_mut(annote)
                .expect("replace_volatile: stale annote")
                .set_flags_pub(varnode_flags::volatil);
            self.op_set_input(newop, annote, 1)?;
            let slot =
                self.obank().get(readop).expect("replace_volatile: stale readop").get_slot(vn);
            self.op_set_input(readop, tmp, slot)?;
            self.op_insert_before(newop, readop);
            if self.get_arch().volatile_read_holds_output() {
                self.obank_mut()
                    .get_mut(newop)
                    .expect("replace_volatile: stale newop")
                    .set_hold_output();
            }
        }
        if is_type_lock {
            self.obank_mut()
                .get_mut(newop)
                .expect("replace_volatile: stale newop")
                .set_additional_flag(crate::op::pcodeop_addlflags::special_prop);
        }
        Ok(true)
    }

    // -----------------------------------------------------------------------
    // Parameter-trial ancestor analysis (funcdata_varnode.cc:1802-2040) — the
    // S4 return-value recovery substrate (ActionReturnRecovery / ActionActiveParam).
    // -----------------------------------------------------------------------

    /// Test if a Varnode use at a CALL/CALLIND is a legitimate double-use of a
    /// parameter (C++ `Funcdata::checkCallDoubleUse`, funcdata_varnode.cc:1802).
    ///
    /// `opmatch` is the first CALL linked to `trial`; `op` is a second CALL whose
    /// data-flow `vn` also reaches.  Returns `true` for a legitimate double use
    /// (the trial stays a likely parameter).  Index-based call-spec lookup
    /// (`get_call_specs_index`/`get_call_specs`) is what makes the cross-call
    /// `getActiveInput()->getTrialForInputVarnode(j)` read resolve — which only
    /// works while the `qlst` stays populated (see `ActionActiveParam::apply`).
    fn check_call_double_use(
        &self,
        opmatch: OpId,
        op: OpId,
        vn: VarnodeId,
        fl: kuna_base::types::uint4,
        trial: &crate::fspec::ParamTrial,
    ) -> bool {
        use crate::expression::TraverseNode;
        let j = match self.obank().get(op) {
            Some(o) => o.get_slot(vn),
            None => return false,
        };
        // Indirect call variable, definitely not a param.
        if j <= 0 {
            return false;
        }
        let fc_idx = match self.get_call_specs_index(op) {
            Some(i) => i,
            None => return false,
        };
        let matchfc_idx = match self.get_call_specs_index(opmatch) {
            Some(i) => i,
            None => return false,
        };
        let fc = self.get_call_specs(fc_idx);
        let matchfc = self.get_call_specs(matchfc_idx);
        let op_code = self.obank().get(op).map(|o| o.code());
        let match_code = self.obank().get(opmatch).map(|o| o.code());
        if op_code.is_some() && op_code == match_code {
            let isdirect = match_code == Some(OpCode::CPUI_CALL);
            // (isdirect && matchfc->getEntryAddress()==fc->getEntryAddress()) ||
            // (!isdirect && op->getIn(0)==opmatch->getIn(0))
            //
            // (kuna divergence, LOSS-243 / Indirect prototype #2) For two indirect
            // calls the C++ accepts the double-use only when the function-pointer
            // Varnodes are identical (`op->getIn(0)==opmatch->getIn(0)`).  Two
            // *sibling* CALLINDs that take the SAME value as the SAME parameter but
            // call distinct targets (e.g. `ptr->peek(a)` / `ptr->get(a)` from one
            // struct) have distinct funcptr Varnodes, so this gate rejects them and
            // — depending on which call's input trial happens to be checked first —
            // one sibling's argument is dropped.  Upstream recovers the dropped
            // argument later via `ActionDeindirect`'s `forceSet` + the proto-override
            // restart (coreaction.cc:1274 / fspec.cc:5491); that recovery rides a
            // W4 `Override` boundary (a recovered `FuncProto` stored back into the
            // override store and re-applied on restart) not yet ported.  Here we
            // instead admit the double-use directly: the value reaching slot `j` of
            // `op` is the SAME logical parameter as `trial` (verified by the inner
            // `curtrial.getAddress()==trial.getAddress()` guard below), so it is a
            // legitimate shared parameter, not an exclusive non-parameter use.  The
            // inner same-address / different-block guards keep this as tight as the
            // upstream same-target arm; it produces output identical to upstream on
            // the full datatest + unit suites.
            let same_func = if isdirect {
                matchfc.get_entry_address() == fc.get_entry_address()
            } else {
                let op_in0 = self.obank().get(op).and_then(|o| o.get_in(0));
                let match_in0 = self.obank().get(opmatch).and_then(|o| o.get_in(0));
                if op_in0.is_some() && op_in0 == match_in0 {
                    true
                } else {
                    // Sibling CALLINDs: accept when the value is the same logical
                    // parameter to both (same trial address).  The remaining
                    // same-address + different-block guards inside the `if same_func`
                    // body decide the actual double-use verdict.
                    let curtrial = fc.active_input().get_trial_for_input_varnode(j);
                    curtrial.get_address() == trial.get_address()
                }
            };
            if same_func {
                let curtrial = fc.active_input().get_trial_for_input_varnode(j);
                if curtrial.get_address() == trial.get_address() {
                    let op_parent = self.obank().get(op).and_then(|o| o.get_parent());
                    let match_parent = self.obank().get(opmatch).and_then(|o| o.get_parent());
                    if op_parent.is_some() && op_parent == match_parent {
                        let match_order =
                            self.obank().get(opmatch).map(|o| o.get_seq_num().get_order());
                        let op_order = self.obank().get(op).map(|o| o.get_seq_num().get_order());
                        // opmatch has dibs, don't reject.
                        if let (Some(mo), Some(oo)) = (match_order, op_order) {
                            if mo < oo {
                                return true;
                            }
                        }
                        // else: use earlier than match — might still reject (fall through)
                    } else {
                        // Same function, different basic blocks: assume legit doubleuse
                        return true;
                    }
                }
            }
        }

        if fc.is_input_active() {
            let curtrial = fc.active_input().get_trial_for_input_varnode(j);
            // (kuna) The other half of the same value, for a callee that states
            // the registers of the pair apart.
            if op == opmatch && trial.is_value_half() && curtrial.is_value_half() {
                return true;
            }
            // (kuna `calleereginputs`) A register the other callee reads is that
            // call's own argument, so this use is not explained away by it.
            if crate::p4_calls::kuna_calleereginputs::reads_register(fc, curtrial.get_address(), curtrial.get_size()) {
                return true;
            }
            if curtrial.is_checked() {
                if curtrial.is_active() {
                    // (kuna) `argkeep`: the value survives this call to reach
                    // `opmatch`, whose callee reads it, so both calls take it.
                    if crate::p4_calls::kuna_argkeep::carried(
                        self,
                        op,
                        vn,
                        curtrial.get_address(),
                        curtrial.get_size(),
                        Some(opmatch),
                    )
                    .is_some()
                    {
                        return true;
                    }
                    // (kuna) `varargsharedfloat`: see
                    // [`crate::p4_calls::kuna_varargsharedfloat`].
                    return op == opmatch && self.kuna_shared_float_call() == Some(op);
                }
            } else if TraverseNode::is_alternate_path_valid(vn, fl, self.vbank(), self.obank()) {
                return false;
            }
            return true;
        }
        // (kuna) `sharedpush`: see [`crate::p4_calls::kuna_sharedpush`].
        crate::p4_calls::kuna_sharedpush::declared_arm_shares(self, opmatch, op, vn, trial)
    }

    /// Test if the given Varnode seems to only be used by `opmatch` as a
    /// parameter-passing location (C++ `Funcdata::onlyOpUse`,
    /// funcdata_varnode.cc:1851).
    ///
    /// Walks every descendant of `invn` forward, classifying each use; a
    /// branch/load/store/non-matching-call/persistent-output use means the
    /// Varnode is *not* exclusively a parameter (returns `false`).  Uses the
    /// Varnode mark bit to bound cycles (set on entry, cleared on exit).
    pub(crate) fn only_op_use(
        &mut self,
        invn: VarnodeId,
        opmatch: OpId,
        trial: &crate::fspec::ParamTrial,
        main_flags: kuna_base::types::uint4,
    ) -> bool {
        use crate::p4_calls::kuna_condexeretuse as retest;
        let mut entered = Vec::new();
        let noting = retest::applies(self, opmatch);
        if self.only_op_use_walk(invn, opmatch, trial, main_flags, noting.then_some(&mut entered), false) {
            return true;
        }
        noting
            && retest::any_retest_merge(self, &entered)
            && self.only_op_use_walk(invn, opmatch, trial, main_flags, None, true)
    }

    /// One `only_op_use` walk. `entered` collects the two-input MULTIEQUALs the
    /// walk passes through, with the Varnode it reached each by; `by_merge`
    /// skips the uses a merge block that re-tests its condition rules out, and
    /// then passes only if the walk still reached `opmatch`'s trial slot
    /// (`condexeretuse`, see [`crate::p4_calls::kuna_condexeretuse`]).
    fn only_op_use_walk(
        &mut self,
        invn: VarnodeId,
        opmatch: OpId,
        trial: &crate::fspec::ParamTrial,
        main_flags: kuna_base::types::uint4,
        mut entered: Option<&mut Vec<(OpId, VarnodeId)>>,
        by_merge: bool,
    ) -> bool {
        use crate::expression::{traverse_flags, TraverseNode};
        use crate::context::OpId as OId;
        use crate::p4_calls::kuna_condexeretuse as retest;
        let mut res = true;
        // varlist holds (vn, flags, forced); invn marked to prevent infinite loops.
        let mut varlist: Vec<(VarnodeId, kuna_base::types::uint4, Option<retest::Forced>)> =
            Vec::with_capacity(64);
        let mut reach = retest::Reach::default();
        self.vbank_mut().get_mut(invn).expect("onlyOpUse: stale invn").set_mark();
        varlist.push((invn, main_flags, None));
        let active_output = self.get_active_output().is_some();
        let forced_return = crate::p4_calls::kuna_voidret::scoring_return(self, opmatch);
        let call_return = crate::p4_calls::kuna_exclusivecallret::applies(self, opmatch, trial);
        let mut reached_match = false;
        let mut i = 0;
        while i < varlist.len() {
            if crate::decompile_drive::budget_probe() {
                res = false;
                break;
            }
            let (vn, base_flags, forced) = varlist[i];
            // Snapshot the descend list (we mutate marks while iterating).
            let descend: Vec<OId> = match self.vbank().get(vn) {
                Some(v) => v.descend_iter().collect(),
                None => Vec::new(),
            };
            for op in descend {
                if forced.is_some_and(|f| retest::cannot_arrive(self, f, op, &mut reach)) {
                    continue;
                }
                // (kuna) An `INT_XOR`/`INT_SUB` of a value with itself is `0`
                // whatever the value is, so it neither observes the
                // Varnode nor carries it onward.  See
                // [`crate::p4_calls::kuna_zeroidiomuse`].
                if crate::p4_calls::kuna_zeroidiomuse::op_discards_operand(self, op) {
                    continue;
                }
                // (kuna) `voidret` — a forced return value may also be stored
                // and branched on.  See [`crate::p4_calls::kuna_voidret::returned_use`].
                if forced_return && crate::p4_calls::kuna_voidret::returned_use(self, op, vn) {
                    continue;
                }
                let o = match self.obank().get(op) {
                    Some(o) => o,
                    None => continue,
                };
                let code = o.code();
                if op == opmatch {
                    if o.get_in(trial.get_slot()) == Some(vn) {
                        reached_match = true;
                        continue;
                    }
                }
                // (kuna) A call in front of this use reads the register and leaves it alone.
                if crate::p2_lift::kuna_returnbranch::kuna_carmeleffects::kuna_keptregisters::used_behind(
                    self, opmatch, trial.get_address(), trial.get_size(), op, vn,
                ) {
                    continue;
                }
                let mut cur_flags = base_flags;
                // (kuna) `exclusivecallret` — see [`crate::p4_calls::kuna_exclusivecallret`].
                if call_return && crate::p4_calls::kuna_exclusivecallret::skips_use(self, opmatch, op, invn, vn) {
                    continue;
                }
                match code {
                    OpCode::CPUI_BRANCH
                    | OpCode::CPUI_CBRANCH
                    | OpCode::CPUI_BRANCHIND => {
                        res = false;
                    }
                    OpCode::CPUI_LOAD => {
                        // (kuna) `exclusivearguse` — a dereference on a path that
                        // cannot co-execute with the matched call is not a competing
                        // use of the pointer the call is passed, and the value it
                        // reads is not the value being scored, so the walk skips the
                        // op outright.  See
                        // [`crate::p4_calls::kuna_exclusivearguse`].
                        if crate::p4_calls::kuna_exclusivearguse::access_cannot_reach_call(
                            self, opmatch, op, vn,
                        ) {
                            continue;
                        }
                        res = false;
                    }
                    OpCode::CPUI_STORE => {
                        // (kuna) `spillargtrial off|reload|spill` — upstream rejects
                        // on every STORE (`off`); the other levels tolerate the
                        // caller's own caller-save spill of the argument value.  See
                        // [`crate::p4_calls::kuna_spillargtrial`].  `exclusivearguse`
                        // covers the disjoint case where the trial Varnode is the
                        // store's ADDRESS on a path that cannot reach the call.
                        if crate::p4_calls::kuna_exclusivearguse::access_cannot_reach_call(
                            self, opmatch, op, vn,
                        ) {
                            continue;
                        }
                        if !crate::p4_calls::kuna_spillargtrial::store_is_caller_save_spill(
                            self, op, vn,
                        ) {
                            res = false;
                        }
                    }
                    OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => {
                        // (kuna divergence, DIV-118) `noreturnretuse` — upstream
                        // rejects on every competing CALL use; a call on a block
                        // that ends in a no-return halt can never reach the RETURN
                        // being matched, so it does not compete.  See
                        // [`crate::p4_calls::kuna_noreturnretuse`].
                        if crate::p4_calls::kuna_noreturnretuse::call_cannot_reach_return(
                            self, opmatch, op,
                        ) {
                            continue;
                        }
                        if self.check_call_double_use(opmatch, op, vn, cur_flags, trial) {
                            continue;
                        }
                        res = false;
                    }
                    OpCode::CPUI_INDIRECT => {
                        cur_flags |= traverse_flags::indirectalt;
                    }
                    // (kuna) `syscallregs` — a system call reading the value as
                    // an argument is a call site, not a step the value flows
                    // through: its result is the kernel's.  The value is then not
                    // also a returned register half, and stays free to be another
                    // call's argument.  See
                    // [`crate::p2_lift::kuna_syscallregs::reads_as_argument`].
                    OpCode::CPUI_CALLOTHER
                        if crate::p2_lift::kuna_syscallregs::reads_as_argument(self, op, vn) =>
                    {
                        if self.obank().get(opmatch).map(|m| m.code()) != Some(OpCode::CPUI_RETURN) {
                            continue;
                        }
                        res = false;
                    }
                    // (kuna) `syscallregs` — `svc_result(status, n)` names the trap
                    // it belongs to. Its value is the kernel's, so the status
                    // stays free to be the return value.
                    OpCode::CPUI_CALLOTHER if crate::kuna_syscallregs::is_error_flag(self, op) => {
                        continue;
                    }
                    OpCode::CPUI_COPY => {
                        let out = o.get_out();
                        let out_internal = out
                            .and_then(|ov| self.vbank().get(ov))
                            .map(|ov| ov.get_space().get_type() == spacetype::IPTR_INTERNAL)
                            .unwrap_or(false);
                        let in0 = o.get_in(0);
                        let in0_incid = in0.is_some_and(|iv| self.moved_result(opmatch, iv));
                        if !out_internal && !o.is_incidental_copy() && !in0_incid {
                            cur_flags |= traverse_flags::actionalt;
                        }
                    }
                    OpCode::CPUI_RETURN => {
                        if self.obank().get(opmatch).map(|m| m.code()) == Some(OpCode::CPUI_RETURN) {
                            // Different RETURN at the same slot is not a use.
                            if o.get_in(trial.get_slot()) == Some(vn) {
                                continue;
                            }
                            if op == opmatch
                                && self.kuna_return_scratch
                                && crate::p4_calls::kuna_returnscratch::is_leftover(o, trial, vn, base_flags)
                            {
                                continue;
                            }
                        } else if active_output
                            && o.get_in(0) != Some(vn)
                            && !TraverseNode::is_alternate_path_valid(
                                vn,
                                cur_flags,
                                self.vbank(),
                                self.obank(),
                            )
                        {
                            // Middle of analyzing returns: unless we hold the
                            // actual return value (in0), validate the alt path.
                            continue;
                        }
                        res = false;
                    }
                    OpCode::CPUI_MULTIEQUAL
                    | OpCode::CPUI_INT_SEXT
                    | OpCode::CPUI_INT_ZEXT
                    | OpCode::CPUI_CAST => {}
                    OpCode::CPUI_PIECE => {
                        if o.get_in(0) == Some(vn) {
                            if (cur_flags & traverse_flags::lsb_truncated) != 0 {
                                continue;
                            }
                            cur_flags |= traverse_flags::concat_high;
                        }
                    }
                    OpCode::CPUI_SUBPIECE => {
                        if crate::p3_dataflow::kuna_multiregargs::subpiece_drops_reached_piece(self, op, vn) {
                            continue;
                        }
                        let in1_off = o
                            .get_in(1)
                            .and_then(|v| self.vbank().get(v))
                            .map(|v| v.get_offset())
                            .unwrap_or(0);
                        if in1_off != 0 && (cur_flags & traverse_flags::concat_high) == 0 {
                            cur_flags |= traverse_flags::lsb_truncated;
                        }
                    }
                    _ => {
                        cur_flags |= traverse_flags::actionalt;
                    }
                }
                if !res {
                    break;
                }
                let subvn = self.obank().get(op).and_then(|o| o.get_out());
                if let Some(subvn) = subvn {
                    if self.vbank().get(subvn).map(|v| v.is_persist()).unwrap_or(false) {
                        // (kuna) A guard byte goes along with the argument or result below it.
                        if forced_return || crate::p4_calls::kuna_callguards::is_guard(self, subvn) {
                            continue;
                        }
                        res = false;
                        break;
                    }
                    if let Some(e) = entered.as_deref_mut().filter(|_| code == OpCode::CPUI_MULTIEQUAL) {
                        e.push((op, vn));
                    }
                    let carry = if by_merge { retest::carried(self, op, vn, forced) } else { None };
                    if !self.vbank().get(subvn).map(|v| v.is_mark()).unwrap_or(true) {
                        varlist.push((subvn, cur_flags, carry));
                        self.vbank_mut().get_mut(subvn).expect("onlyOpUse: subvn").set_mark();
                    } else if by_merge
                        && varlist.iter().any(|&(v, _, f)| v == subvn && f.is_some() && f != carry)
                    {
                        res = false;
                        break;
                    }
                }
            }
            if !res {
                break;
            }
            i += 1;
        }
        for (vn, _, _) in &varlist {
            if let Some(v) = self.vbank_mut().get_mut(*vn) {
                v.clear_mark();
            }
        }
        res && (!by_merge || reached_match)
    }

    /// Test whether a Varnode's data-flow ancestry makes it a realistic
    /// parameter-passing location for the matching op (C++
    /// `Funcdata::ancestorOpUse`, funcdata_varnode.cc:1963).
    ///
    /// Recurses up through INDIRECT/MULTIEQUAL/COPY/PIECE/SUBPIECE definitions
    /// (bounded by `maxlevel`), and at the top ancestor defers to
    /// [`only_op_use`](Self::only_op_use).
    pub(crate) fn ancestor_op_use(
        &mut self,
        maxlevel: int4,
        invn: VarnodeId,
        op: OpId,
        trial: &mut crate::fspec::ParamTrial,
        offset: int4,
        main_flags: kuna_base::types::uint4,
    ) -> bool {
        let mut memo = AncestorMemo::default();
        self.ancestor_op_use_in(&mut memo, maxlevel, invn, op, trial, offset, main_flags).is_used()
    }

    /// [`ancestor_op_use`](Self::ancestor_op_use), or with `every_path` the
    /// upstream walk with no memo, and the number of steps it took.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn ancestor_op_use_counted(
        &mut self,
        every_path: bool,
        maxlevel: int4,
        invn: VarnodeId,
        op: OpId,
        trial: &mut crate::fspec::ParamTrial,
        offset: int4,
        main_flags: kuna_base::types::uint4,
    ) -> (bool, u64) {
        let mut memo = AncestorMemo { every_path, ..AncestorMemo::default() };
        let used = self.ancestor_op_use_in(&mut memo, maxlevel, invn, op, trial, offset, main_flags).is_used();
        (used, memo.steps)
    }

    /// One [`ancestor_op_use`](Self::ancestor_op_use) step, answered from
    /// `memo` when an earlier step of the same call already found no use from
    /// `invn` under paths it still cuts (kuna; spec chapter 04).
    #[allow(clippy::too_many_arguments)]
    #[inline]
    fn ancestor_op_use_in(
        &mut self,
        memo: &mut AncestorMemo,
        maxlevel: int4,
        invn: VarnodeId,
        op: OpId,
        trial: &mut crate::fspec::ParamTrial,
        offset: int4,
        main_flags: kuna_base::types::uint4,
    ) -> Ancestry {
        if maxlevel == 0 || crate::decompile_drive::budget_probe() {
            return Ancestry::Unused { cut: 0, bounded: true };
        }
        let key = memo.key(invn, offset, main_flags);
        if let Some(found) = key.and_then(|k| memo.recall(self, k, maxlevel)) {
            return found;
        }
        #[cfg(test)]
        {
            memo.steps += 1;
        }
        let found = self.ancestor_op_step(memo, maxlevel, invn, op, trial, offset, main_flags);
        if let Some(k) = key {
            memo.remember(k, maxlevel, found);
        }
        found
    }

    /// Is a copy out of `vn` bookkeeping on the way to `reader`, a RETURN: is `vn` one of the
    /// registers `<incidentalcopy>` lists?
    ///
    /// (kuna) Upstream looks through these copies on the way to a call as well. An argument is
    /// popped into its stack slot, so what a call left in ST0 is one (`g(ldexpl(x, 2))`), and the
    /// `fxch`s between several of them would use up `maxlevel`.
    fn moved_result(&self, reader: OpId, vn: VarnodeId) -> bool {
        self.vbank().get(vn).is_some_and(|v| v.is_incidental_copy())
            && self.obank().get(reader).is_some_and(|o| o.code() == OpCode::CPUI_RETURN)
    }

    /// The C++ `ancestorOpUse` body for one Varnode, recursing through
    /// [`ancestor_op_use_in`](Self::ancestor_op_use_in).
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    fn ancestor_op_step(
        &mut self,
        memo: &mut AncestorMemo,
        maxlevel: int4,
        invn: VarnodeId,
        op: OpId,
        trial: &mut crate::fspec::ParamTrial,
        offset: int4,
        main_flags: kuna_base::types::uint4,
    ) -> Ancestry {
        use crate::expression::traverse_flags;
        let written = self.vbank().get(invn).map(|v| v.is_written()).unwrap_or(false);
        if !written {
            let is_input = self.vbank().get(invn).map(|v| v.is_input()).unwrap_or(false);
            if !is_input {
                return Ancestry::NONE;
            }
            let is_typelock =
                self.vbank().get(invn).map(|v| v.is_type_lock()).unwrap_or(false);
            // (kuna) The platform's declaration of `main` says what the register
            // holds, not that a call the body leaves it in takes it.
            if !is_typelock || self.kuna_stated_entry {
                return Ancestry::NONE;
            }
            // typelocked input is as good as written.
            return Ancestry::of(self.only_op_use(invn, op, trial, main_flags));
        }
        let def = self.vbank().get(invn).and_then(|v| v.get_def());
        let def = match def {
            Some(d) => d,
            None => return Ancestry::of(self.only_op_use(invn, op, trial, main_flags)),
        };
        let code = self.obank().get(def).map(|o| o.code()).unwrap_or(OpCode::CPUI_COPY);
        if matches!(code, OpCode::CPUI_INDIRECT | OpCode::CPUI_MULTIEQUAL) {
            // (kuna) See [`crate::p4_calls::kuna_registerstores`].
            if let Some(source) = crate::p4_calls::kuna_registerstores::passed_by(self, op, trial, invn) {
                let flags = main_flags | traverse_flags::indirect;
                return self.ancestor_op_use_in(memo, maxlevel, source, op, trial, offset, flags);
            }
        }
        match code {
            OpCode::CPUI_INDIRECT => {
                if self.obank().get(def).map(|o| o.is_indirect_creation()).unwrap_or(false) {
                    return Ancestry::of(
                        (self.moved_result(op, invn) && crate::kuna_x87return::left_by_call(self, def))
                            || (self.kuna_forced_scoring() && self.only_op_use(invn, op, trial, main_flags)),
                    );
                }
                let in0 = self.obank().get(def).and_then(|o| o.get_in(0));
                if let Some(in0) = in0 {
                    return self.ancestor_op_use_in(
                        memo,
                        maxlevel - 1,
                        in0,
                        op,
                        trial,
                        offset,
                        main_flags | traverse_flags::indirect,
                    );
                }
                Ancestry::NONE
            }
            OpCode::CPUI_MULTIEQUAL => {
                // Trim loops via the op mark bit.
                if self.obank().get(def).map(|o| o.is_mark()).unwrap_or(false) {
                    return Ancestry::Unused { cut: memo.cut_at(def), bounded: false };
                }
                // A caller already reads the result. Merges select its source without
                // changing it. Don't spend the allowance for register joins here.
                let free = self.kuna_forced_scoring() && memo.take_free_merge();
                let next_level = if free { maxlevel } else { maxlevel - 1 };
                // Every present input would return at maxlevel zero, before
                // touching the memo, trial or marks. An empty phi has no bound.
                if next_level == 0 {
                    let phi = self.obank().get(def).expect("ancestorOpUse: def");
                    let bounded = (0..phi.num_input()).any(|i| phi.get_in(i).is_some());
                    return Ancestry::Unused { cut: 0, bounded };
                }
                self.obank_mut().get_mut(def).expect("ancestorOpUse: def").set_mark();
                let depth = memo.enter(def);
                let (mut cut, mut bounded) = (0, false);
                let phi = self.obank().get(def).expect("ancestorOpUse: def");
                let slots = if phi.num_input() >= 32 {
                    memo.input_slots(phi, invn, offset, main_flags)
                } else {
                    None
                };
                for k in 0..phi.num_input() {
                    if let Some(slots) = &slots {
                        if let Some(Ancestry::Unused { cut: c, bounded: b }) =
                            memo.recall_slot(self, slots[k as usize], next_level)
                        {
                            if crate::decompile_drive::budget_probe() {
                                bounded = true;
                                break;
                            }
                            cut |= c;
                            bounded |= b;
                            continue;
                        }
                    }
                    let ink = self.obank().get(def).and_then(|o| o.get_in(k));
                    if let Some(ink) = ink {
                        match self.ancestor_op_use_in(memo, next_level, ink, op, trial, offset, main_flags) {
                            Ancestry::Used => {
                                memo.leave();
                                self.obank_mut().get_mut(def).expect("ancestorOpUse: def").clear_mark();
                                return Ancestry::Used;
                            }
                            Ancestry::Unused { cut: c, bounded: b } => {
                                cut |= c;
                                bounded |= b;
                            }
                        }
                    }
                }
                memo.leave();
                self.obank_mut().get_mut(def).expect("ancestorOpUse: def").clear_mark();
                Ancestry::Unused { cut: cut & AncestorMemo::above(depth), bounded }
            }
            OpCode::CPUI_COPY => {
                let space_internal = self
                    .vbank()
                    .get(invn)
                    .map(|v| v.get_space().get_type() == spacetype::IPTR_INTERNAL)
                    .unwrap_or(false);
                let incidental = self.obank().get(def).map(|o| o.is_incidental_copy()).unwrap_or(false);
                let in0 = self.obank().get(def).and_then(|o| o.get_in(0));
                let in0_incid = in0.is_some_and(|v| self.moved_result(op, v));
                if space_internal || incidental {
                    if let Some(in0) = in0 {
                        return self.ancestor_op_use_in(memo, maxlevel - 1, in0, op, trial, offset, main_flags);
                    }
                }
                // (kuna) Upstream walks on through this copy too. A few x87 pushes and pops then
                // reach `maxlevel`, and the value's other uses, a store or a compare, count
                // against the result.
                if in0_incid && !in0.is_some_and(|vn| crate::kuna_x87return::holds_result(self, vn)) {
                    return Ancestry::NONE;
                }
                if crate::p4_calls::kuna_laneglue::clears_bank(self, def) {
                    return Ancestry::NONE;
                }
                Ancestry::of(self.only_op_use(invn, op, trial, main_flags))
            }
            OpCode::CPUI_PIECE => {
                let in1 = self.obank().get(def).and_then(|o| o.get_in(1));
                let in1_size = in1.and_then(|v| self.vbank().get(v)).map(|v| v.get_size()).unwrap_or(0);
                let in0 = self.obank().get(def).and_then(|o| o.get_in(0));
                let in0_size = in0.and_then(|v| self.vbank().get(v)).map(|v| v.get_size()).unwrap_or(0);
                let size = trial.get_size();
                let held = crate::p4_calls::kuna_laneglue::piece_holding(self.get_arch().lane_join_width, offset, size, in0_size, in1_size)
                    .and_then(|(slot, at)| if slot == 1 { in1 } else { in0 }.map(|next| (next, at)))
                    .filter(|&(next, _)| crate::p4_calls::kuna_laneglue::free_step(self, invn, def, next, offset, size))
                    .filter(|_| memo.take_free());
                if let Some((next, at)) = held {
                    return self.ancestor_op_use_in(memo, maxlevel, next, op, trial, at, main_flags);
                }
                if offset == 0 {
                    if let Some(in1) = in1 {
                        return self.ancestor_op_use_in(memo, maxlevel - 1, in1, op, trial, 0, main_flags);
                    }
                    return Ancestry::NONE;
                }
                if offset == in1_size {
                    let in0 = self.obank().get(def).and_then(|o| o.get_in(0));
                    if let Some(in0) = in0 {
                        return self.ancestor_op_use_in(memo, maxlevel - 1, in0, op, trial, 0, main_flags);
                    }
                }
                Ancestry::NONE
            }
            OpCode::CPUI_SUBPIECE => {
                let in0 = self.obank().get(def).and_then(|o| o.get_in(0));
                let new_off = self
                    .obank()
                    .get(def)
                    .and_then(|o| o.get_in(1))
                    .and_then(|v| self.vbank().get(v))
                    .map(|v| v.get_offset())
                    .unwrap_or(0) as int4;
                if new_off == 0 {
                    if let Some(in0) = in0 {
                        let in0_written = self.vbank().get(in0).map(|v| v.is_written()).unwrap_or(false);
                        if in0_written {
                            let remcode = self
                                .vbank()
                                .get(in0)
                                .and_then(|v| v.get_def())
                                .and_then(|d| self.obank().get(d))
                                .map(|o| o.code());
                            if remcode == Some(OpCode::CPUI_INT_REM)
                                || remcode == Some(OpCode::CPUI_INT_SREM)
                            {
                                trial.set_rem_formed();
                            }
                        }
                    }
                }
                let space_internal = self
                    .vbank()
                    .get(invn)
                    .map(|v| v.get_space().get_type() == spacetype::IPTR_INTERNAL)
                    .unwrap_or(false);
                let incidental = self.obank().get(def).map(|o| o.is_incidental_copy()).unwrap_or(false);
                let in0_incid = in0.is_some_and(|v| self.moved_result(op, v));
                let overlap_match = in0
                    .map(|in0v| {
                        let (inv, in0vn) = (self.vbank().get(invn), self.vbank().get(in0v));
                        match (inv, in0vn) {
                            (Some(a), Some(b)) => a.overlap(b) == new_off,
                            _ => false,
                        }
                    })
                    .unwrap_or(false);
                if space_internal || incidental || in0_incid || overlap_match {
                    if let Some(in0) = in0 {
                        let free = overlap_match
                            && crate::p4_calls::kuna_laneglue::free_step(self, invn, def, in0, offset, trial.get_size())
                            && memo.take_free();
                        return self.ancestor_op_use_in(
                            memo,
                            if free { maxlevel } else { maxlevel - 1 },
                            in0,
                            op,
                            trial,
                            offset + new_off,
                            main_flags,
                        );
                    }
                }
                Ancestry::of(self.only_op_use(invn, op, trial, main_flags))
            }
            OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => {
                Ancestry::of(self.kuna_forced_scoring() && self.only_op_use(invn, op, trial, main_flags))
            }
            _ => Ancestry::of(self.only_op_use(invn, op, trial, main_flags)),
        }
    }
}

// ===========================================================================
// (kuna) The no-use memo of one ancestor_op_use call
// ===========================================================================

/// What one [`Funcdata::ancestor_op_use`] step found above a Varnode.
#[derive(Clone, Copy)]
enum Ancestry {
    /// An ancestor is only used by the matched op.
    Used,
    /// None is. `cut` holds the [`AncestorMemo::path`] positions of the marked
    /// MULTIEQUALs that trimmed a path above the Varnode; `bounded` says
    /// whether `maxlevel` ended one.
    Unused { cut: u64, bounded: bool },
}

impl Ancestry {
    const NONE: Ancestry = Ancestry::Unused { cut: 0, bounded: false };

    fn of(used: bool) -> Ancestry {
        if used {
            Ancestry::Used
        } else {
            Ancestry::NONE
        }
    }

    fn is_used(self) -> bool {
        matches!(self, Ancestry::Used)
    }
}

/// A recorded no-use answer: it holds at every `maxlevel` up to `bound` (any
/// level when `None`) while every MULTIEQUAL in `cut` is marked.
struct UnusedAbove {
    bound: Option<int4>,
    cut: smallvec::SmallVec<[OpId; 4]>,
}

type AncestorKey = (VarnodeId, int4, uint4);

/// (kuna) The no-use answers of one top-level `ancestor_op_use` call.
///
/// The recursion enumerates paths, and through MULTIEQUALs with many inputs
/// one Varnode is reached by millions of them. A step's answer depends on the
/// Varnode, the offset and flags it is reached with, `maxlevel`, and the
/// MULTIEQUALs marked on the path to it, but only on the marked ones a path
/// above it ran into. A no-use answer records those (`cut`) and the level, if
/// the level bound ended a path, and is reused while all of `cut` is still
/// marked, at no higher a level (at any level when none is recorded): every
/// path that step would walk is one the recorded step walked, or the start of
/// one, so it found no use there (and set the same trial flags). A use ends
/// the whole call, so it is never recorded.
#[derive(Default)]
struct AncestorMemo {
    /// The MULTIEQUALs marked on the current path, outermost first.
    path: Vec<OpId>,
    indices: crate::kuna_fasthash::FxHashMap<AncestorKey, usize>,
    unused: Vec<UnusedAbove>,
    /// A repeated wide phi remembers the memo slots of its inputs. Answers
    /// in those slots can still change when a path or a depth changes.
    slots: crate::kuna_fasthash::FxHashMap<AncestorKey, std::rc::Rc<[usize]>>,
    saved_slots: usize,
    /// Level-free join steps taken ([`crate::p4_calls::kuna_laneglue`]).
    free: u32,
    free_merges: u32,
    #[cfg(test)]
    every_path: bool,
    #[cfg(test)]
    steps: u64,
}

impl AncestorMemo {
    /// The bits of the path positions above `depth`.
    fn above(depth: usize) -> u64 {
        if depth >= 64 {
            u64::MAX
        } else {
            (1u64 << depth) - 1
        }
    }

    /// A step's key, or `None` when no MULTIEQUAL is on the path (one path
    /// reaches the step) or the path is too deep to track.
    fn key(&self, vn: VarnodeId, offset: int4, flags: uint4) -> Option<AncestorKey> {
        #[cfg(test)]
        if self.every_path {
            return None;
        }
        (!self.path.is_empty() && self.path.len() < 64).then_some((vn, offset, flags))
    }

    /// Resolve the input keys once on revisiting a wide merge. The inputs
    /// are immutable during this trial. A missing slot takes the normal path.
    fn input_slots(
        &mut self,
        phi: &crate::op::PcodeOp,
        vn: VarnodeId,
        offset: int4,
        flags: uint4,
    ) -> Option<std::rc::Rc<[usize]>> {
        let key = self.key(vn, offset, flags)?;
        if let Some(slots) = self.slots.get(&key) {
            return Some(slots.clone());
        }
        if self.saved_slots + phi.num_input() as usize > 65_536 || !self.indices.contains_key(&key) {
            return None;
        }
        let slots: std::rc::Rc<[_]> = (0..phi.num_input())
            .map(|i| {
                phi.get_in(i)
                    .and_then(|v| self.indices.get(&(v, offset, flags)).copied())
                    .unwrap_or(usize::MAX)
            })
            .collect();
        self.saved_slots += slots.len();
        self.slots.insert(key, slots.clone());
        Some(slots)
    }

    /// The path bit of the marked MULTIEQUAL `multi`.
    fn cut_at(&self, multi: OpId) -> u64 {
        self.path.iter().position(|&m| m == multi).filter(|&p| p < 64).map_or(0, |p| 1u64 << p)
    }

    fn enter(&mut self, multi: OpId) -> usize {
        self.path.push(multi);
        self.path.len() - 1
    }

    fn leave(&mut self) {
        self.path.pop();
    }

    /// Keep the extra depth inside the memo's 64-bit path mask.
    fn take_free_merge(&mut self) -> bool {
        if self.free_merges >= 32 || self.path.len() >= 63 {
            return false;
        }
        self.free_merges += 1;
        true
    }

    /// May the walk take one more level-free join step?
    fn take_free(&mut self) -> bool {
        self.free += 1;
        self.free <= crate::p4_calls::kuna_laneglue::MAX_FREE_STEPS
    }

    #[inline]
    fn recall(&self, fd: &Funcdata, key: AncestorKey, maxlevel: int4) -> Option<Ancestry> {
        self.recall_slot(fd, *self.indices.get(&key)?, maxlevel)
    }

    #[inline]
    fn recall_slot(&self, fd: &Funcdata, slot: usize, maxlevel: int4) -> Option<Ancestry> {
        let known = self.unused.get(slot)?;
        if known.bound.is_some_and(|b| maxlevel > b) {
            return None;
        }
        let mut cut = 0;
        for &m in &known.cut {
            let bit = self.cut_at(m);
            if bit == 0 && !fd.obank().get(m).is_some_and(|o| o.is_mark()) {
                return None;
            }
            cut |= bit;
        }
        Some(Ancestry::Unused { cut, bounded: known.bound.is_some() })
    }

    fn remember(&mut self, key: AncestorKey, maxlevel: int4, found: Ancestry) {
        let Ancestry::Unused { cut, bounded } = found else { return };
        let cut = self.path.iter().take(64).enumerate().filter(|&(p, _)| cut & (1u64 << p) != 0);
        let cut = cut.map(|(_, &m)| m).collect();
        let result = UnusedAbove { bound: bounded.then_some(maxlevel), cut };
        let slot = *self.indices.entry(key).or_insert(self.unused.len());
        if slot == self.unused.len() {
            self.unused.push(result);
        } else {
            self.unused[slot] = result;
        }
    }
}

// ===========================================================================
// AncestorRealistic (funcdata.hh:672-741, funcdata_varnode.cc:2043-2283)
// ===========================================================================

/// Per-node state in the depth-first ancestor traversal (C++
/// `AncestorRealistic::State`).
#[derive(Clone, Copy)]
struct AncestorState {
    /// Operation along the path to the Varnode (C++ `op`).
    op: OpId,
    /// `vn = op->getIn(slot)` (C++ `slot`).
    slot: int4,
    /// Boolean properties of the node (C++ `flags`).
    flags: kuna_base::types::uint4,
    /// Offset of the (eventual) trial value within a larger register (C++ `offset`).
    offset: int4,
}

mod ancestor_state_flags {
    use kuna_base::types::uint4;
    /// Solid movement into the Varnode on at least one MULTIEQUAL path (slot 0).
    pub const SEEN_SOLID0: uint4 = 1;
    /// Solid movement into anything other than slot 0.
    pub const SEEN_SOLID1: uint4 = 2;
    /// The Varnode is killed by a call on at least one MULTIEQUAL path.
    pub const SEEN_KILL: uint4 = 4;
}

impl AncestorState {
    fn new(op: OpId, slot: int4) -> AncestorState {
        AncestorState { op, slot, flags: 0, offset: 0 }
    }
    /// Pull back through a SUBPIECE, accumulating the offset (C++
    /// `State(PcodeOp *o,const State &oldState)`).  `sub_off` is the SUBPIECE's
    /// in(1) constant offset.
    fn from_subpiece(op: OpId, old: &AncestorState, sub_off: int4) -> AncestorState {
        AncestorState { op, slot: 0, flags: 0, offset: old.offset + sub_off }
    }
    fn get_solid_slot(&self) -> int4 {
        if (self.flags & ancestor_state_flags::SEEN_SOLID0) != 0 {
            0
        } else {
            1
        }
    }
    fn mark_solid(&mut self, s: int4) {
        self.flags |= if s == 0 {
            ancestor_state_flags::SEEN_SOLID0
        } else {
            ancestor_state_flags::SEEN_SOLID1
        };
    }
    fn mark_kill(&mut self) {
        self.flags |= ancestor_state_flags::SEEN_KILL;
    }
    fn seen_solid(&self) -> bool {
        (self.flags & (ancestor_state_flags::SEEN_SOLID0 | ancestor_state_flags::SEEN_SOLID1)) != 0
    }
    fn seen_kill(&self) -> bool {
        (self.flags & ancestor_state_flags::SEEN_KILL) != 0
    }
}

/// Traversal-command enum (C++ `AncestorRealistic` anonymous enum).
#[derive(Clone, Copy, PartialEq, Eq)]
enum AncestorCmd {
    EnterNode,
    PopSuccess,
    PopSolid,
    PopFail,
    PopFailKill,
}

/// Depth-first ancestor-realism analyzer for a parameter trial (C++
/// `AncestorRealistic`, funcdata.hh:672).  Decides whether a Varnode read at a
/// RETURN/CALL has realistic data-flow ancestry for a parameter-passing
/// location.  Operates on `&mut Funcdata` (it sets/clears the Varnode mark bit
/// to trim cycles, exactly as the C++ `mark`).
pub(crate) struct AncestorRealistic {
    state_stack: Vec<AncestorState>,
    marked_vn: Vec<VarnodeId>,
    multi_depth: int4,
    allow_failing_path: bool,
    /// The current trial's size (C++ `trial->getSize()`), read by the PIECE
    /// truncation logic in `enterNode`.
    trial_size: int4,
    /// The current trial's `killedbycall` flag (C++ `trial->isKilledByCall()`),
    /// read by the INDIRECT (non-store) branch of `enterNode`.  A register
    /// trial whose ancestry flows THROUGH a call is "likely killedbycall" and
    /// thus an invalid input — that path must `pop_fail`
    /// (funcdata_varnode.cc:2086).
    trial_killed_by_call: bool,
    /// The op whose input the walk scores (a CALL or a RETURN).
    reader: Option<OpId>,
    /// (kuna `tailmerge`) The reader to score for when the walk starts at
    /// another op's input: one path's value into a merged call's join.
    reader_for: Option<OpId>,
    /// Accumulated trial mutations (the C++ mutates `trial` in place during the
    /// walk; collected here and applied by the caller after `execute`).
    set_ind_create_formed: bool,
    set_cond_exe_effect: bool,
    /// (kuna) `condexeret`: the op reading the function input the walk failed
    /// at, when that input ended it.
    input_fail_reader: Option<OpId>,
    /// (kuna) `condexeret`: walk past a non-directwrite function input instead
    /// of failing, recording it and its reader in `collected`.
    collect_inputs: bool,
    collected: Vec<(OpId, VarnodeId)>,
    /// (kuna) `condexeret`: storage whose function input fails the walk even
    /// when it is directwrite.
    forbidden: Vec<(Address, int4)>,
    /// (kuna) The LOADs the walk took as solid movement.
    solid_loads: Vec<OpId>,
}

impl AncestorRealistic {
    pub(crate) fn new() -> AncestorRealistic {
        AncestorRealistic {
            state_stack: Vec::new(),
            marked_vn: Vec::new(),
            multi_depth: 0,
            allow_failing_path: false,
            trial_size: 0,
            trial_killed_by_call: false,
            reader: None,
            reader_for: None,
            set_ind_create_formed: false,
            set_cond_exe_effect: false,
            input_fail_reader: None,
            collect_inputs: false,
            collected: Vec::new(),
            forbidden: Vec::new(),
            solid_loads: Vec::new(),
        }
    }

    /// (kuna) The LOADs the last [`Self::execute`] stopped at as solid
    /// movement, read by [`crate::p4_calls::kuna_reloadarg`].
    pub(crate) fn solid_loads(&self) -> &[OpId] {
        &self.solid_loads
    }

    /// (kuna `tailmerge`) From now on, score the walk's start as an input of
    /// `reader`.
    pub(crate) fn read_for(&mut self, reader: OpId) {
        self.reader_for = Some(reader);
    }

    fn solid_at(&mut self, fd: &Funcdata, op: Option<OpId>) -> AncestorCmd {
        if let Some(op) = op.filter(|&o| fd.obank().get(o).is_some_and(|o| o.code() == OpCode::CPUI_LOAD)) {
            self.solid_loads.push(op);
        }
        AncestorCmd::PopSolid
    }

    /// (kuna) `condexeret`: the op that read the non-directwrite function input
    /// the last [`Self::execute`] failed at, if that is what failed it.
    pub(crate) fn input_fail_reader(&self) -> Option<OpId> {
        self.input_fail_reader
    }

    /// (kuna) `condexeret`: from now on, pass a non-directwrite function input
    /// and record it with its reader instead of failing there, so one walk sees
    /// every such input; any other failure still ends it.
    pub(crate) fn collect_inputs(&mut self) {
        self.collect_inputs = true;
    }

    /// (kuna) `condexeret`: the (reader, input) pairs the last collecting walk
    /// passed.
    pub(crate) fn collected(&self) -> &[(OpId, VarnodeId)] {
        &self.collected
    }

    /// (kuna) `condexeret`: from now on, fail at any function input overlapping
    /// one of `ranges`, directwrite or not.
    pub(crate) fn forbid_inputs(&mut self, ranges: Vec<(Address, int4)>) {
        self.forbidden = ranges;
    }

    fn forbids(&self, fd: &Funcdata, vn: VarnodeId) -> bool {
        !self.forbidden.is_empty()
            && fd.vbank().get(vn).is_some_and(|v| {
                v.is_input() && self.forbidden.iter().any(|(a, sz)| v.intersects_range(a, *sz))
            })
    }

    fn mark(&mut self, fd: &mut Funcdata, vn: VarnodeId) {
        self.marked_vn.push(vn);
        if let Some(v) = fd.vbank_mut().get_mut(vn) {
            v.set_mark();
        }
    }

    /// C++ `AncestorRealistic::checkConditionalExe` — true if two input flows,
    /// one of which is a normal solid flow.
    fn check_conditional_exe(&self, fd: &Funcdata, state: &AncestorState) -> bool {
        let bl = match fd.obank().get(state.op).and_then(|o| o.get_parent()) {
            Some(b) => b,
            None => return false,
        };
        let blref = fd.bblocks_ref().block(bl);
        if blref.size_in() != 2 {
            return false;
        }
        let solid = blref.get_in(state.get_solid_slot());
        let solidref = fd.bblocks_ref().block(solid);
        if solidref.size_out() != 1 {
            return false;
        }
        true
    }

    /// C++ `AncestorRealistic::enterNode` — traverse into a new Varnode.
    fn enter_node(&mut self, fd: &mut Funcdata) -> AncestorCmd {
        let state = *self.state_stack.last().expect("enterNode: empty stack");
        let state_vn = match fd.obank().get(state.op).and_then(|o| o.get_in(state.slot)) {
            Some(v) => v,
            None => return AncestorCmd::PopSuccess,
        };
        if fd.vbank().get(state_vn).map(|v| v.is_mark()).unwrap_or(false) {
            return AncestorCmd::PopSuccess;
        }
        let written = fd.vbank().get(state_vn).map(|v| v.is_written()).unwrap_or(false);
        if !written {
            let v = fd.vbank().get(state_vn);
            if v.map(|v| v.is_input()).unwrap_or(false) {
                if self.forbids(fd, state_vn) {
                    return AncestorCmd::PopFail;
                }
                if fd.vbank().get(state_vn).map(|v| v.is_unaffected()).unwrap_or(false) {
                    return AncestorCmd::PopFail;
                }
                if fd.vbank().get(state_vn).map(|v| v.is_persist()).unwrap_or(false) {
                    return AncestorCmd::PopSuccess;
                }
                if !fd.vbank().get(state_vn).map(|v| v.is_direct_write()).unwrap_or(false) {
                    self.input_fail_reader = Some(state.op);
                    if self.collect_inputs {
                        self.collected.push((state.op, state_vn));
                        return AncestorCmd::PopSuccess;
                    }
                    return AncestorCmd::PopFail;
                }
            }
            return AncestorCmd::PopSuccess;
        }
        self.mark(fd, state_vn);
        let op = fd.vbank().get(state_vn).and_then(|v| v.get_def()).expect("enterNode: def");
        let code = fd.obank().get(op).map(|o| o.code()).unwrap_or(OpCode::CPUI_COPY);
        match code {
            OpCode::CPUI_INDIRECT => {
                if fd.obank().get(op).map(|o| o.is_indirect_creation()).unwrap_or(false) {
                    self.set_ind_create_formed = true;
                    let in0 = fd.obank().get(op).and_then(|o| o.get_in(0));
                    let in0_indzero = in0
                        .and_then(|v| fd.vbank().get(v))
                        .map(|v| v.is_indirect_zero())
                        .unwrap_or(false);
                    if in0_indzero {
                        return AncestorCmd::PopFailKill;
                    }
                    return AncestorCmd::PopSuccess;
                }
                if !fd.obank().get(op).map(|o| o.is_indirect_store()).unwrap_or(false) {
                    let out_retaddr = fd
                        .obank()
                        .get(op)
                        .and_then(|o| o.get_out())
                        .and_then(|v| fd.vbank().get(v))
                        .map(|v| v.is_return_address())
                        .unwrap_or(false);
                    if out_retaddr {
                        return AncestorCmd::PopFail;
                    }
                    // trial->isKilledByCall() returns pop_fail here — a register
                    // trial whose data-flow goes THROUGH a call (this non-store
                    // INDIRECT) is "likely killedbycall" and so an invalid input
                    // (funcdata_varnode.cc:2086).  `ParamActive::registerTrial`
                    // marks every non-spacebase (register) trial killedbycall, so
                    // a register argument backtracing through a prior call's
                    // clobber INDIRECT is rejected here.
                    if self.trial_killed_by_call
                        && !self.reader.is_some_and(|reader| {
                            crate::p4_calls::kuna_calleepreserves::preserved_for_reader(fd, op, reader)
                                || crate::p4_calls::kuna_argkeep::kept_for_return(fd, op, reader)
                        })
                    {
                        return AncestorCmd::PopFail;
                    }
                }
                self.state_stack.push(AncestorState::new(op, 0));
                AncestorCmd::EnterNode
            }
            OpCode::CPUI_SUBPIECE => {
                let out_internal = fd
                    .obank()
                    .get(op)
                    .and_then(|o| o.get_out())
                    .and_then(|v| fd.vbank().get(v))
                    .map(|v| v.get_space().get_type() == spacetype::IPTR_INTERNAL)
                    .unwrap_or(false);
                let incid = fd.obank().get(op).map(|o| o.is_incidental_copy()).unwrap_or(false);
                let in0 = fd.obank().get(op).and_then(|o| o.get_in(0));
                let in0_incid = in0.is_some_and(|v| self.reader.is_some_and(|reader| fd.moved_result(reader, v)));
                let in1_off = fd
                    .obank()
                    .get(op)
                    .and_then(|o| o.get_in(1))
                    .and_then(|v| fd.vbank().get(v))
                    .map(|v| v.get_offset())
                    .unwrap_or(0) as int4;
                let overlap_match = {
                    let out = fd.obank().get(op).and_then(|o| o.get_out());
                    match (out.and_then(|v| fd.vbank().get(v)), in0.and_then(|v| fd.vbank().get(v))) {
                        (Some(a), Some(b)) => a.overlap(b) == in1_off,
                        _ => false,
                    }
                };
                if out_internal || incid || in0_incid || overlap_match {
                    let st = AncestorState::from_subpiece(op, &state, in1_off);
                    self.state_stack.push(st);
                    return AncestorCmd::EnterNode;
                }
                // Minimal traversal to rule out unaffected/invalid inputs.
                let mut curop = op;
                while let Some(vn) = fd.obank().get(curop).and_then(|o| o.get_in(0)) {
                    let v_marked = fd.vbank().get(vn).map(|v| v.is_mark()).unwrap_or(false);
                    let v_input = fd.vbank().get(vn).map(|v| v.is_input()).unwrap_or(false);
                    if !v_marked && v_input {
                        let unaff = fd.vbank().get(vn).map(|v| v.is_unaffected()).unwrap_or(false);
                        let dw = fd.vbank().get(vn).map(|v| v.is_direct_write()).unwrap_or(false);
                        if unaff || !dw || self.forbids(fd, vn) {
                            return AncestorCmd::PopFail;
                        }
                    }
                    match fd.vbank().get(vn).and_then(|v| v.get_def()) {
                        Some(d) => {
                            let c = fd.obank().get(d).map(|o| o.code());
                            if c == Some(OpCode::CPUI_COPY) || c == Some(OpCode::CPUI_SUBPIECE) {
                                curop = d;
                            } else {
                                return self.solid_at(fd, Some(d));
                            }
                        }
                        None => break,
                    }
                }
                AncestorCmd::PopSolid
            }
            // (kuna syscallregs) so is the zero a Horizon kernel leaves.
            OpCode::CPUI_COPY
                if self.trial_killed_by_call && crate::kuna_syscallregs::is_cleared_register(fd, op) =>
            {
                AncestorCmd::PopFail
            }
            OpCode::CPUI_COPY => {
                let out_internal = fd
                    .obank()
                    .get(op)
                    .and_then(|o| o.get_out())
                    .and_then(|v| fd.vbank().get(v))
                    .map(|v| v.get_space().get_type() == spacetype::IPTR_INTERNAL)
                    .unwrap_or(false);
                let incid = fd.obank().get(op).map(|o| o.is_incidental_copy()).unwrap_or(false);
                let in0 = fd.obank().get(op).and_then(|o| o.get_in(0));
                let in0_incid = in0.is_some_and(|v| self.reader.is_some_and(|reader| fd.moved_result(reader, v)));
                let same_addr = {
                    let out = fd.obank().get(op).and_then(|o| o.get_out());
                    match (out.and_then(|v| fd.vbank().get(v)), in0.and_then(|v| fd.vbank().get(v))) {
                        (Some(a), Some(b)) => a.get_addr() == b.get_addr(),
                        _ => false,
                    }
                };
                if out_internal || incid || in0_incid || same_addr {
                    self.state_stack.push(AncestorState::new(op, 0));
                    return AncestorCmd::EnterNode;
                }
                // Minimal traversal for other COPYs.
                let mut curvn = match in0 {
                    Some(v) => v,
                    None => return AncestorCmd::PopSolid,
                };
                loop {
                    let v_marked = fd.vbank().get(curvn).map(|v| v.is_mark()).unwrap_or(false);
                    let v_input = fd.vbank().get(curvn).map(|v| v.is_input()).unwrap_or(false);
                    if !v_marked
                        && v_input
                        && (!fd.vbank().get(curvn).map(|v| v.is_direct_write()).unwrap_or(false)
                            || self.forbids(fd, curvn))
                    {
                        return AncestorCmd::PopFail;
                    }
                    let curdef = fd.vbank().get(curvn).and_then(|v| v.get_def());
                    if let Some(d) = curdef {
                        if fd.obank().get(d).map(|o| o.is_store_unmapped()).unwrap_or(false) {
                            return AncestorCmd::PopFail;
                        }
                    }
                    let op2 = match curdef {
                        Some(d) => d,
                        None => break,
                    };
                    let opc = fd.obank().get(op2).map(|o| o.code());
                    if opc == Some(OpCode::CPUI_COPY) || opc == Some(OpCode::CPUI_SUBPIECE) {
                        curvn = fd.obank().get(op2).and_then(|o| o.get_in(0)).unwrap_or(curvn);
                    } else if opc == Some(OpCode::CPUI_PIECE) {
                        curvn = fd.obank().get(op2).and_then(|o| o.get_in(1)).unwrap_or(curvn);
                    } else {
                        return self.solid_at(fd, Some(op2));
                    }
                }
                AncestorCmd::PopSolid
            }
            OpCode::CPUI_MULTIEQUAL => {
                self.multi_depth += 1;
                self.state_stack.push(AncestorState::new(op, 0));
                AncestorCmd::EnterNode
            }
            OpCode::CPUI_PIECE => {
                let state_vn_size = fd.vbank().get(state_vn).map(|v| v.get_size()).unwrap_or(0);
                let trial_size = self.trial_size;
                if state_vn_size > trial_size {
                    let in1_size = fd
                        .obank()
                        .get(op)
                        .and_then(|o| o.get_in(1))
                        .and_then(|v| fd.vbank().get(v))
                        .map(|v| v.get_size())
                        .unwrap_or(0);
                    let in0_size = fd
                        .obank()
                        .get(op)
                        .and_then(|o| o.get_in(0))
                        .and_then(|v| fd.vbank().get(v))
                        .map(|v| v.get_size())
                        .unwrap_or(0);
                    if state.offset == 0 && in1_size <= trial_size {
                        self.state_stack.push(AncestorState::new(op, 1));
                        return AncestorCmd::EnterNode;
                    } else if state.offset == in1_size && in0_size <= trial_size {
                        self.state_stack.push(AncestorState::new(op, 0));
                        return AncestorCmd::EnterNode;
                    } else if let Some((slot, offset)) =
                        crate::p4_calls::kuna_laneglue::piece_holding(fd.get_arch().lane_join_width, state.offset, trial_size, in0_size, in1_size)
                    {
                        self.state_stack.push(AncestorState { op, slot, flags: 0, offset });
                        return AncestorCmd::EnterNode;
                    }
                    let spbase = fd
                        .vbank()
                        .get(state_vn)
                        .map(|v| v.get_space().get_type() == spacetype::IPTR_SPACEBASE)
                        .unwrap_or(false);
                    if !spbase {
                        return AncestorCmd::PopFail;
                    }
                }
                AncestorCmd::PopSolid
            }
            // (kuna syscallregs) the error flag a system call leaves is the
            // kernel's clobber, like a register value through a call.
            OpCode::CPUI_CALLOTHER
                if self.trial_killed_by_call && crate::kuna_syscallregs::is_error_flag(fd, op) =>
            {
                AncestorCmd::PopFail
            }
            _ => self.solid_at(fd, Some(op)),
        }
    }

    /// C++ `AncestorRealistic::uponPop` — backtrack into a previously visited
    /// node.
    fn upon_pop(&mut self, fd: &Funcdata, mut pop_command: AncestorCmd) -> AncestorCmd {
        let top = self.state_stack.len() - 1;
        // (kuna `tailmerge`) A walk may start at one input of a MULTIEQUAL
        // (`read_for`); that first state is the reader, not a branch point.
        let is_multi = top > 0
            && fd.obank().get(self.state_stack[top].op).map(|o| o.code()) == Some(OpCode::CPUI_MULTIEQUAL);
        if is_multi {
            let prev = top - 1;
            if pop_command == AncestorCmd::PopFail {
                self.multi_depth -= 1;
                self.state_stack.pop();
                return pop_command;
            } else if pop_command == AncestorCmd::PopSolid
                && self.multi_depth == 1
                && fd.obank().get(self.state_stack[top].op).map(|o| o.num_input()).unwrap_or(0) == 2
            {
                let slot = self.state_stack[top].slot;
                self.state_stack[prev].mark_solid(slot);
            } else if pop_command == AncestorCmd::PopFailKill {
                self.state_stack[prev].mark_kill();
            }
            self.state_stack[top].slot += 1;
            let ninput = fd.obank().get(self.state_stack[top].op).map(|o| o.num_input()).unwrap_or(0);
            if self.state_stack[top].slot == ninput {
                if self.state_stack[prev].seen_solid() {
                    pop_command = AncestorCmd::PopSuccess;
                    if self.state_stack[prev].seen_kill() {
                        if self.allow_failing_path {
                            let st = self.state_stack[top];
                            if !self.check_conditional_exe(fd, &st) {
                                pop_command = AncestorCmd::PopFail;
                            } else {
                                self.set_cond_exe_effect = true;
                            }
                        } else {
                            pop_command = AncestorCmd::PopFail;
                        }
                    }
                } else if self.state_stack[prev].seen_kill() {
                    pop_command = AncestorCmd::PopFailKill;
                } else {
                    pop_command = AncestorCmd::PopSuccess;
                }
                self.multi_depth -= 1;
                self.state_stack.pop();
                return pop_command;
            }
            AncestorCmd::EnterNode
        } else {
            self.state_stack.pop();
            pop_command
        }
    }

    /// Perform a full ancestor check on a given parameter trial (C++
    /// `AncestorRealistic::execute`, funcdata_varnode.cc:2240).
    ///
    /// `trial_size`/`trial_has_cond_exe` carry the two trial properties the walk
    /// reads; the walk may set the trial's `ind_create_formed`/`cond_exe_effect`/
    /// `ancestor_realistic`/`ancestor_solid` flags — those are applied to the
    /// caller's `trial` after `execute` returns (see [`Self::apply_trial`]).
    pub(crate) fn execute(
        &mut self,
        fd: &mut Funcdata,
        op: OpId,
        slot: int4,
        trial_size: int4,
        trial_has_cond_exe: bool,
        trial_killed_by_call: bool,
        allow_fail: bool,
    ) -> (bool, bool) {
        self.allow_failing_path = allow_fail;
        self.trial_size = trial_size;
        self.trial_killed_by_call = trial_killed_by_call;
        self.reader = Some(self.reader_for.unwrap_or(op));
        self.marked_vn.clear();
        self.state_stack.clear();
        self.multi_depth = 0;
        self.set_ind_create_formed = false;
        self.set_cond_exe_effect = false;
        self.input_fail_reader = None;
        self.collected.clear();
        self.solid_loads.clear();
        // If the parameter itself is an input, we don't consider this realistic
        // (unless we are re-testing a conditional-execution trial).
        let in_slot = fd.obank().get(op).and_then(|o| o.get_in(slot));
        let is_input = in_slot.and_then(|v| fd.vbank().get(v)).map(|v| v.is_input()).unwrap_or(false)
            // (kuna `gostringargs`) a word split out of the function's own joined string input
            || in_slot.is_some_and(|v| crate::p3_dataflow::kuna_gostringpiece::own_string_word(fd, v).is_some());
        if is_input && !trial_has_cond_exe {
            return (false, false);
        }
        let mut command = AncestorCmd::EnterNode;
        self.state_stack.push(AncestorState::new(op, slot));
        while !self.state_stack.is_empty() {
            command = match command {
                AncestorCmd::EnterNode => self.enter_node(fd),
                other => self.upon_pop(fd, other),
            };
        }
        // Clear marks left along the way.
        let marked: Vec<VarnodeId> = std::mem::take(&mut self.marked_vn);
        for vn in marked {
            if let Some(v) = fd.vbank_mut().get_mut(vn) {
                v.clear_mark();
            }
        }
        // (realistic, solid)
        match command {
            AncestorCmd::PopSuccess => (true, false),
            AncestorCmd::PopSolid => (true, true),
            _ => (false, false),
        }
    }

    /// Apply the trial mutations accumulated during [`Self::execute`] to the
    /// caller's `ParamTrial` (the C++ mutates `trial` in place; the kuna port
    /// collects the flags and applies them here so the walk can borrow `&mut
    /// Funcdata` cleanly).  `realistic`/`solid` are the `execute` result.
    pub(crate) fn apply_trial(
        &self,
        trial: &mut crate::fspec::ParamTrial,
        realistic: bool,
        solid: bool,
    ) {
        if self.set_ind_create_formed {
            trial.set_ind_create_formed();
        }
        if self.set_cond_exe_effect {
            trial.set_cond_exe_effect();
        }
        if realistic {
            trial.set_ancestor_realistic();
        }
        if solid {
            trial.set_ancestor_solid();
        }
    }
}

/// Encode an [`OpId`] as the constant offset of an \e iop-space Address
/// (C++ `(uintb)(uintp)op` in `newVarnodeIop`).
///
/// The C++ stores the raw `PcodeOp *`; the Rust IR has no stable pointer, so the
/// slotmap key's bit pattern is used.  `slotmap` keys expose their packed `u64`
/// form via `KeyData::as_ffi`; the round-trip is opaque to the IR (the iop-space
/// value is only ever decoded back to identify the same op).
pub(crate) fn op_iop_encode(op: OpId) -> uintb {
    use slotmap::Key;
    op.data().as_ffi()
}

/// Decode an iop-space constant offset back into the [`OpId`] it was encoded from
/// (C++ `PcodeOp::getOpFromConst(addr)` — `(PcodeOp *)(uintp)addr.getOffset()`).
///
/// Inverse of [`op_iop_encode`]: the C++ stores the raw `PcodeOp *` in the iop
/// constant and re-casts it back; the Rust IR has no stable pointer, so the
/// slotmap key bit pattern round-trips through `KeyData::from_ffi`.  This is the
/// only way the iop constant is consumed: to re-identify the *same* op.  Used by
/// [`TransformVar::create_replacement`](crate::transform) for the `constant_iop`
/// placeholder.
pub(crate) fn op_iop_decode(val: uintb) -> OpId {
    OpId::from(slotmap::KeyData::from_ffi(val))
}

#[cfg(test)]
mod ancestor_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    use kuna_base::address::Address;
    use kuna_base::space::{
        addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, FspecSpace,
        IopSpace, UniqueSpace,
    };
    use kuna_num::opcodes::OpCode;

    use crate::dtype::{type_metatype, Datatype};
    use crate::context::{ArchContext, TypeOp};
    use crate::p4_calls::kuna_noreturnretuse;
    use crate::varnode::{DefOpInfo, VarnodeBank};

    /// Build an AddrSpaceManager with constant/unique/iop/fspec/ram spaces.
    fn build_manager() -> AddrSpaceManager {
        let mut m = AddrSpaceManager::new();
        m.insert_space(Rc::new(ConstantSpace::new())).unwrap();
        m.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
        m.insert_space(Rc::new(IopSpace::new(2))).unwrap();
        m.insert_space(Rc::new(FspecSpace::new(3))).unwrap();
        m.insert_space(Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR,
            "ram",
            false,
            8,
            1,
            4,
            addrspace_flags::hasphysical,
            1,
            1,
        )))
        .unwrap();
        m
    }

    fn build_fd() -> Funcdata {
        let manage = build_manager();
        let glb = Rc::new(ArchContext::new(manage));
        let ram = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
        let addr = Address::new(ram, 0x1000);
        Funcdata::new("func", "func", glb, addr, 0x10000000, 0x40).unwrap()
    }

    fn ram(fd: &Funcdata) -> Rc<AddrSpace> {
        Rc::clone(fd.get_arch().manage().get_space_by_name("ram").unwrap())
    }

    fn unk(size: int4) -> Rc<Datatype> {
        Rc::new(Datatype::new(size, type_metatype::TYPE_UNKNOWN))
    }

    /// A no-op `replace_reads` callback (no equivalent varnode is expected in the
    /// test scaffolding, which builds varnodes at distinct addresses).
    fn no_replace() -> impl FnMut(&mut VarnodeBank, VarnodeId, VarnodeId) -> KunaResult<()> {
        |_: &mut VarnodeBank, _: VarnodeId, _: VarnodeId| -> KunaResult<()> { Ok(()) }
    }

    fn append_test_op(
        fd: &mut Funcdata,
        block: crate::context::BlockId,
        offset: u64,
        opcode: OpCode,
        flags: uint4,
    ) -> OpId {
        let op = fd.new_op(0, Address::new(ram(fd), offset));
        fd.op_set_opcode(op, TypeOp::new(opcode, flags, format!("{opcode:?}")));
        fd.op_insert_end(op, block);
        op
    }

    #[test]
    fn terminal_noreturn_call_shape_requires_an_adjacent_noreturn_halt() {
        let mut fd = build_fd();
        let root = fd.bblocks_root_pub();
        let block = fd.bblocks_mut().new_block_basic(root);
        let call = append_test_op(
            &mut fd,
            block,
            0x1000,
            OpCode::CPUI_CALL,
            crate::op::pcodeop_flags::call,
        );
        append_test_op(
            &mut fd,
            block,
            0x1004,
            OpCode::CPUI_RETURN,
            crate::op::pcodeop_flags::returns | crate::op::pcodeop_flags::noreturn,
        );
        assert!(kuna_noreturnretuse::call_ends_in_noreturn_halt(&fd, call));

        let mut ordinary = build_fd();
        let root = ordinary.bblocks_root_pub();
        let block = ordinary.bblocks_mut().new_block_basic(root);
        let call = append_test_op(
            &mut ordinary,
            block,
            0x1000,
            OpCode::CPUI_CALL,
            crate::op::pcodeop_flags::call,
        );
        append_test_op(
            &mut ordinary,
            block,
            0x1004,
            OpCode::CPUI_RETURN,
            crate::op::pcodeop_flags::returns,
        );
        assert!(!kuna_noreturnretuse::call_ends_in_noreturn_halt(&ordinary, call));

        let mut nonadjacent = build_fd();
        let root = nonadjacent.bblocks_root_pub();
        let block = nonadjacent.bblocks_mut().new_block_basic(root);
        let call = append_test_op(
            &mut nonadjacent,
            block,
            0x1000,
            OpCode::CPUI_CALL,
            crate::op::pcodeop_flags::call,
        );
        append_test_op(&mut nonadjacent, block, 0x1004, OpCode::CPUI_COPY, 0);
        append_test_op(
            &mut nonadjacent,
            block,
            0x1008,
            OpCode::CPUI_RETURN,
            crate::op::pcodeop_flags::returns | crate::op::pcodeop_flags::noreturn,
        );
        assert!(!kuna_noreturnretuse::call_ends_in_noreturn_halt(&nonadjacent, call));
    }

    // --- creation factories: bank-state outcomes -------------------------

    #[test]
    fn new_constant_creates_constant_in_const_space() {
        let mut fd = build_fd();
        let vn = fd.new_constant(4, 0x1234);
        let v = fd.vbank().get(vn).unwrap();
        assert!(v.is_constant());
        assert_eq!(v.get_offset(), 0x1234);
        assert_eq!(v.get_size(), 4);
        assert_eq!(fd.num_varnodes(), 1);
    }

    #[test]
    fn synthetic_import_literals_survive_all_constructors_and_clones() {
        let mut context = ArchContext::new(build_manager());
        context.nullable_literal_values = Rc::new([0x402000].into_iter().collect());
        let ram = context.manage().get_space_by_name("ram").unwrap().clone();
        let address = Address::new(ram.clone(), 0x1000);
        let mut fd = Funcdata::new("literal", "literal", Rc::new(context), address,
            0x10000000, 0x40).unwrap();
        let constant_address = fd.get_arch().get_constant(0x402000);
        let a = fd.new_constant(8, 0x402000);
        let b = fd.new_varnode(8, &constant_address, None);
        let c = fd.new_code_ref(&Address::new(ram, 0x402000));
        for original in [a, b, c] {
            assert!(fd.vbank().get(original).unwrap().is_synthetic_literal());
            let cloned = fd.clone_varnode(original);
            assert!(fd.vbank().get(cloned).unwrap().is_synthetic_literal());
            let mut other = build_fd();
            let cloned = other.clone_varnode_from(&fd, original);
            assert!(other.vbank().get(cloned).unwrap().is_synthetic_literal());
        }
        let ordinary = fd.new_constant(8, 0x403000);
        assert!(!fd.vbank().get(ordinary).unwrap().is_synthetic_literal());
        fd.vbank_mut().get_mut(c).unwrap().set_synthetic_literal(false);
        assert!(!fd.vbank().get(c).unwrap().is_synthetic_literal());
    }

    #[test]
    fn new_unique_advances_uniq_offset_and_create_index() {
        let mut fd = build_fd();
        let a = fd.new_unique(4, None);
        let b = fd.new_unique(8, None);
        // create_index is a strict one-up counter shared by all create paths.
        assert_eq!(fd.vbank().get(a).unwrap().get_create_index(), 0);
        assert_eq!(fd.vbank().get(b).unwrap().get_create_index(), 1);
        // unique offsets advance by size; both are free temporaries.
        let oa = fd.vbank().get(a).unwrap().get_offset();
        let ob = fd.vbank().get(b).unwrap().get_offset();
        assert_eq!(ob, oa + 4);
        assert!(fd.vbank().get(a).unwrap().is_free());
    }

    #[test]
    fn new_varnode_creates_free_in_given_space() {
        let mut fd = build_fd();
        let r = ram(&fd);
        let m = Address::new(r, 0x80);
        let vn = fd.new_varnode(4, &m, None);
        let v = fd.vbank().get(vn).unwrap();
        assert!(v.is_free());
        assert_eq!(v.get_addr().get_offset(), 0x80);
        assert_eq!(v.get_size(), 4);
    }

    #[test]
    fn new_varnode_space_off_matches_new_varnode() {
        let mut fd = build_fd();
        let r = ram(&fd);
        let vn = fd.new_varnode_space_off(2, Rc::clone(&r), 0x200);
        let v = fd.vbank().get(vn).unwrap();
        assert_eq!(v.get_size(), 2);
        assert_eq!(v.get_offset(), 0x200);
        assert!(v.is_free());
    }

    #[test]
    fn new_varnode_iop_encodes_op_in_iop_space() {
        let mut fd = build_fd();
        let pc = Address::new(ram(&fd), 0x1000);
        let op = fd.obank_mut().create_at(1, pc);
        let vn = fd.new_varnode_iop(op);
        let v = fd.vbank().get(vn).unwrap();
        let iop = fd.get_arch().manage().get_iop_space().unwrap();
        assert!(Rc::ptr_eq(v.get_space(), iop));
        // The encoded offset round-trips to the same key bit-pattern.
        assert_eq!(v.get_offset(), op_iop_encode(op));
    }

    #[test]
    fn an_untyped_varnode_gets_its_own_skeleton_when_first_read() {
        let mut fd = build_fd();
        let (a, b, c) = (fd.new_constant(8, 1), fd.new_constant(8, 2), fd.new_constant(4, 3));
        let ta = Rc::clone(fd.vbank().get(a).unwrap().get_type());
        assert!(ta.is_unknown_placeholder() && ta.get_size() == 8);
        assert!(Rc::ptr_eq(&ta, fd.vbank().get(a).unwrap().get_type()), "one skeleton per Varnode");
        assert!(!Rc::ptr_eq(&ta, fd.vbank().get(b).unwrap().get_type()), "never shared between Varnodes");
        let factory = unk(4);
        assert!(fd.vbank_mut().get_mut(c).unwrap().update_type(Rc::clone(&factory)));
        assert!(Rc::ptr_eq(fd.vbank().get(c).unwrap().get_type(), &factory));
        assert!(!fd.vbank_mut().get_mut(c).unwrap().update_type(factory));
    }

    #[test]
    fn new_varnode_space_creates_const_from_space() {
        let mut fd = build_fd();
        let r = ram(&fd);
        let vn = fd.new_varnode_space(&r);
        let v = fd.vbank().get(vn).unwrap();
        // createConstFromSpace yields a constant-space varnode.
        assert!(v.is_constant());
    }

    #[test]
    fn new_varnode_call_specs_in_fspec_space() {
        let mut fd = build_fd();
        let vn = fd.new_varnode_call_specs(0xdead);
        let v = fd.vbank().get(vn).unwrap();
        let fspec = fd.get_arch().manage().get_fspec_space().unwrap();
        assert!(Rc::ptr_eq(v.get_space(), fspec));
        assert_eq!(v.get_offset(), 0xdead);
    }

    /// The fspec side-table entry a call-spec annotation names lives as long
    /// as the function: a batch decompiling thousands of functions kept every
    /// call site's entry before the function's drop released them.
    #[test]
    fn dropping_a_function_releases_its_fspec_entries() {
        let handle = crate::flow::next_fspec_handle();
        let info = || kuna_base::space::FspecCallInfo { printed_name: "callee".into(), entry: Address::default() };
        kuna_base::space::fspec_register(handle, info());
        let mut fd = build_fd();
        fd.new_varnode_call_specs(handle);
        let other = crate::flow::next_fspec_handle();
        kuna_base::space::fspec_register(other, info());
        assert_eq!(kuna_base::space::fspec_lookup(handle).map(|i| i.printed_name), Some("callee".into()));
        drop(fd);
        assert!(kuna_base::space::fspec_lookup(handle).is_none());
        assert!(kuna_base::space::fspec_lookup(other).is_some(), "a handle the function did not take is kept");
        kuna_base::space::fspec_unregister(other);
    }

    // --- deletion / teardown ---------------------------------------------

    #[test]
    fn delete_varnode_removes_free() {
        let mut fd = build_fd();
        let r = ram(&fd);
        let vn = fd.new_varnode(4, &Address::new(r, 0x40), None);
        assert_eq!(fd.num_varnodes(), 1);
        fd.delete_varnode(vn).unwrap();
        assert_eq!(fd.num_varnodes(), 0);
    }

    /// `delete_varnode` models the C++ `delete vn`, which runs `~Varnode()` and with it
    /// the detach from the HighVariable (varnode.cc:629).  Skipping it leaves the freed id
    /// in the high's `inst` list for the naming pass to deref.
    #[test]
    fn delete_varnode_detaches_high() {
        let mut fd = build_fd();
        let r = ram(&fd);
        fd.set_high_level();
        let vn = fd.new_varnode(4, &Address::new(r, 0x40), None);
        let high = fd
            .vbank()
            .get(vn)
            .unwrap()
            .get_high()
            .expect("a varnode created with the high layer on has a high");
        assert_eq!(fd.high_bank().get(high).unwrap().num_instances(), 1);
        fd.delete_varnode(vn).unwrap();
        assert!(
            fd.high_bank().get(high).is_none(),
            "the high is unattached once its last member is freed"
        );
    }

    fn rejected_delete_preserves_membership(has_definition: bool, shared: bool) {
        let mut fd = build_fd();
        fd.set_high_level();
        let pc = Address::new(ram(&fd), 0x1000);
        let op = fd.new_op(1, pc.clone());
        fd.op_set_opcode(op, TypeOp::new(OpCode::CPUI_COPY, 0, "COPY"));
        let vn = if has_definition {
            let value = fd.new_constant(4, 7);
            fd.op_set_input(op, value, 0).unwrap();
            fd.new_unique_out(4, op).unwrap()
        } else {
            let input = fd.new_unique(4, None);
            fd.op_set_input(op, input, 0).unwrap();
            fd.new_unique_out(4, op).unwrap();
            input
        };
        let high = fd.vbank().get(vn).unwrap().get_high().unwrap();
        let peer = shared.then(|| {
            let peer = fd.new_unique(4, None);
            let peer_high = fd.vbank().get(peer).unwrap().get_high().unwrap();
            let mut writes = Vec::new();
            fd.with_high_split(|bank, ctx| {
                bank.merge_internal(high, peer_high, false, ctx, &mut |vn, high, group| {
                    writes.push((vn, high, group));
                })
            })
            .unwrap();
            for (vn, high, group) in writes {
                fd.vbank_mut().get_mut(vn).unwrap().set_high(high, group);
            }
            peer
        });
        fd.kuna_extend_storage_sources(vn, [crate::kuna_varsources::StorageSource {
            address: Address::new(ram(&fd), 0x80),
            size: 4,
            write_address: Some(pc.clone()),
        }]);
        assert_eq!(fd.kuna_storage_sources(vn).len(), 1);
        let loc_order: Vec<_> = fd.vbank().iter_loc().collect();
        let def_order: Vec<_> = fd.vbank().iter_def().collect();
        let def = fd.vbank().get(vn).unwrap().get_def();
        let readers: Vec<_> = fd.vbank().get(vn).unwrap().descend_iter().collect();
        let h = fd.high_bank().get(high).unwrap();
        let members: Vec<_> = (0..h.num_instances()).map(|i| h.get_instance(i)).collect();
        assert_eq!(members.len(), if shared { 2 } else { 1 });

        for _ in 0..2 {
            let error = fd.delete_varnode(vn).unwrap_err();
            assert!(error.to_string().contains("Deleting integrated varnode"));
            assert_eq!(fd.vbank().iter_loc().collect::<Vec<_>>(), loc_order);
            assert_eq!(fd.vbank().iter_def().collect::<Vec<_>>(), def_order);
            let v = fd.vbank().get(vn).unwrap();
            assert_eq!(v.get_def(), def);
            assert_eq!(v.descend_iter().collect::<Vec<_>>(), readers);
            let h = fd.high_bank().get(high).expect("rejected deletion must retain the high");
            assert_eq!(
                (0..h.num_instances()).map(|i| h.get_instance(i)).collect::<Vec<_>>(),
                members,
            );
            for &member in &members {
                assert_eq!(fd.vbank().get(member).unwrap().get_high(), Some(high));
            }
            let sources = fd.kuna_storage_sources(vn);
            assert_eq!(sources.len(), 1);
            assert_eq!(sources[0].address, Address::new(ram(&fd), 0x80));
            assert_eq!(sources[0].size, 4);
            assert_eq!(sources[0].write_address, Some(pc.clone()));
            if has_definition {
                assert_eq!(fd.obank().get(op).unwrap().get_out(), Some(vn));
            } else {
                assert_eq!(fd.obank().get(op).unwrap().get_in(0), Some(vn));
            }
        }

        if has_definition {
            fd.op_unset_output(op);
        } else {
            fd.op_unset_input(op, 0);
        }
        fd.delete_varnode(vn).unwrap();
        assert!(fd.vbank().get(vn).is_none());
        assert!(fd.kuna_storage_sources(vn).is_empty());
        if let Some(peer) = peer {
            let h = fd.high_bank().get(high).unwrap();
            assert_eq!(h.num_instances(), 1);
            assert_eq!(h.get_instance(0), peer);
            assert_eq!(fd.vbank().get(peer).unwrap().get_high(), Some(high));
            fd.delete_varnode(peer).unwrap();
        }
        assert!(fd.high_bank().get(high).is_none());
    }

    #[test]
    fn rejected_delete_preserves_definition_singleton() {
        rejected_delete_preserves_membership(true, false);
    }

    #[test]
    fn rejected_delete_preserves_definition_shared() {
        rejected_delete_preserves_membership(true, true);
    }

    #[test]
    fn rejected_delete_preserves_descendants_singleton() {
        rejected_delete_preserves_membership(false, false);
    }

    #[test]
    fn rejected_delete_preserves_descendants_shared() {
        rejected_delete_preserves_membership(false, true);
    }

    #[test]
    fn destroy_varnode_unhooks_readers() {
        let mut fd = build_fd();
        let r = ram(&fd);
        // Free varnode read by one op.
        let vn = fd.new_varnode(4, &Address::new(Rc::clone(&r), 0x40), None);
        let pc = Address::new(Rc::clone(&r), 0x1000);
        let op = fd.obank_mut().create_at(2, pc);
        fd.obank_mut().change_opcode(op, TypeOp::new(OpCode::CPUI_COPY, 0, "COPY"));
        // Wire vn as input slot 0 of op via the descend list + op input.
        fd.vbank_mut().add_descend(vn, op).unwrap();
        fd.obank_mut().get_mut(op).unwrap().set_input(Some(vn), 0);
        // destroyVarnode: op's slot reading vn becomes null, vn is freed.
        fd.destroy_varnode(vn).unwrap();
        assert_eq!(fd.obank().get(op).unwrap().get_in(0), None);
        assert!(fd.vbank().get(vn).is_none());
    }

    // --- finders: boundary cases -----------------------------------------

    /// Make an input varnode at (addr,size) by creating a free one and flipping
    /// it to input directly in the bank (bypasses the xref split-borrow, which
    /// `setInputVarnode` needs and is the seam owner's — see module doc).
    fn make_input(fd: &mut Funcdata, off: u64, size: int4) -> VarnodeId {
        let r = ram(fd);
        let vn = fd.new_varnode(size, &Address::new(r, off), None);
        fd.vbank_mut().set_input(vn, &mut no_replace()).unwrap()
    }

    #[test]
    fn find_varnode_input_exact_match() {
        let mut fd = build_fd();
        let r = ram(&fd);
        let inp = make_input(&mut fd, 0x100, 4);
        let got = fd.find_varnode_input(4, &Address::new(Rc::clone(&r), 0x100));
        assert_eq!(got, Some(inp));
        // Wrong size / wrong address miss.
        assert_eq!(fd.find_varnode_input(8, &Address::new(Rc::clone(&r), 0x100)), None);
        assert_eq!(fd.find_varnode_input(4, &Address::new(r, 0x104)), None);
    }

    #[test]
    fn find_covered_input_returns_contained() {
        let mut fd = build_fd();
        let r = ram(&fd);
        // input at 0x100 size 2, inside the range [0x100, 0x108)
        let inp = make_input(&mut fd, 0x100, 2);
        let got = fd.find_covered_input(8, &Address::new(Rc::clone(&r), 0x100)).unwrap();
        assert_eq!(got, Some(inp));
        // A range that does not cover it (starts after) finds nothing.
        let got2 = fd.find_covered_input(2, &Address::new(r, 0x200)).unwrap();
        assert_eq!(got2, None);
    }

    #[test]
    fn find_covering_input_returns_container() {
        let mut fd = build_fd();
        let r = ram(&fd);
        // input at 0x100 size 8 covers the 4-byte range at 0x102
        let inp = make_input(&mut fd, 0x100, 8);
        // The C++ `findCoveringInput` lower_bound-then-step-back idiom requires a
        // def-tree element *after* the queried range to step back from (in a real
        // function the written/free varnodes following the inputs); register a
        // higher-address input so the probe lands on a real element, exactly as
        // the canonical `varnode::tests::input_finders` does.
        let _hi = make_input(&mut fd, 0x400, 2);
        let got = fd.find_covering_input(4, &Address::new(Rc::clone(&r), 0x102)).unwrap();
        assert_eq!(got, Some(inp));
        // A range outside is not covered (the `_hi` input does not contain it).
        let got2 = fd.find_covering_input(4, &Address::new(r, 0x200)).unwrap();
        assert_eq!(got2, None);
    }

    #[test]
    fn has_input_intersection_detects_overlap() {
        let mut fd = build_fd();
        let r = ram(&fd);
        let _inp = make_input(&mut fd, 0x100, 4);
        assert!(fd.has_input_intersection(2, &Address::new(Rc::clone(&r), 0x102)).unwrap());
        assert!(!fd.has_input_intersection(2, &Address::new(r, 0x200)).unwrap());
    }

    #[test]
    fn find_input_overlap_pre_check() {
        let mut fd = build_fd();
        let r = ram(&fd);
        let inp = make_input(&mut fd, 0x100, 4);
        // A fresh free candidate at the same (addr,size) overlaps an identical
        // input -> returns that input.
        let cand = fd.new_varnode(4, &Address::new(Rc::clone(&r), 0x100), None);
        assert_eq!(fd.find_input_overlap(cand).unwrap(), Some(inp));
        // A non-overlapping candidate -> None.
        let cand2 = fd.new_varnode(4, &Address::new(Rc::clone(&r), 0x200), None);
        assert_eq!(fd.find_input_overlap(cand2).unwrap(), None);
        // An overlapping-but-not-identical candidate -> error.
        let cand3 = fd.new_varnode(2, &Address::new(r, 0x101), None);
        assert!(fd.find_input_overlap(cand3).is_err());
    }

    // --- totalReplace def-use rewiring -----------------------------------

    /// Make a written varnode (output of a fresh op) so it can have multiple
    /// descendants (free non-spacebase varnodes are limited to one).
    fn make_written(fd: &mut Funcdata, off: u64, size: int4) -> (VarnodeId, OpId) {
        let r = ram(fd);
        let pc = Address::new(Rc::clone(&r), off);
        let defop = fd.obank_mut().create_at(1, pc);
        fd.obank_mut().change_opcode(defop, TypeOp::new(OpCode::CPUI_COPY, 0, "COPY"));
        let vn = fd.new_varnode(size, &Address::new(r, off), Some(unk(size)));
        // Promote vn to written (output of defop) via the bank set_def path.
        let seq = fd.obank().get(defop).unwrap().get_seq_num().clone();
        let info = DefOpInfo { id: defop, seqnum: seq };
        let vn = fd.vbank_mut().set_def(vn, info, &mut no_replace()).unwrap();
        fd.obank_mut().get_mut(defop).unwrap().set_output(Some(vn));
        (vn, defop)
    }

    #[test]
    fn total_replace_preserves_duplicate_slots_order_and_dirty_generations() {
        let mut fd = build_fd();
        let (old, _) = make_written(&mut fd, 0x10, 4);
        let (new, _) = make_written(&mut fd, 0x20, 4);
        let r = ram(&fd);
        let mut expected = Vec::new();
        for i in 0..64 {
            let op = fd.obank_mut().create_at(2, Address::new(r.clone(), 0x1000 + i * 4));
            fd.obank_mut().change_opcode(op, TypeOp::new(OpCode::CPUI_INT_ADD, 0, "INT_ADD"));
            for slot in 0..2 {
                fd.vbank_mut().add_descend(old, op).unwrap();
                fd.obank_mut().get_mut(op).unwrap().set_input(Some(old), slot);
                expected.push(op);
            }
        }
        let before = fd.vbank().dirty_gen(old);
        fd.total_replace(old, old).unwrap();
        assert_eq!(fd.descend_snapshot(old), expected);
        fd.total_replace(old, new).unwrap();
        assert_eq!(fd.vbank().dirty_gen(old), before + expected.len() as u64);
        assert!(fd.descend_snapshot(old).is_empty());
        assert_eq!(fd.descend_snapshot(new), expected);
        for op in expected {
            let reader = fd.obank().get(op).unwrap();
            assert_eq!((reader.get_in(0), reader.get_in(1)), (Some(new), Some(new)));
        }
    }

    #[test]
    fn total_replace_restores_unvisited_readers_after_an_error() {
        let mut fd = build_fd();
        let (old, _) = make_written(&mut fd, 0x10, 4);
        let free = fd.new_unique(4, None);
        let r = ram(&fd);
        let mut ops = Vec::new();
        for i in 0..4 {
            let op = fd.obank_mut().create_at(1, Address::new(r.clone(), 0x1000 + i * 4));
            fd.obank_mut().change_opcode(op, TypeOp::new(OpCode::CPUI_COPY, 0, "COPY"));
            fd.vbank_mut().add_descend(old, op).unwrap();
            fd.obank_mut().get_mut(op).unwrap().set_input(Some(old), 0);
            ops.push(op);
        }
        assert!(fd.total_replace(old, free).is_err());
        assert_eq!(fd.descend_snapshot(free), ops[..1]);
        assert_eq!(fd.obank().get(ops[1]).unwrap().get_in(0), None);
        assert_eq!(fd.descend_snapshot(old), ops[2..]);
    }

    #[test]
    fn total_replace_rewires_all_reads() {
        let mut fd = build_fd();
        let r = ram(&fd);
        let (vn, _d1) = make_written(&mut fd, 0x10, 4);
        let (newvn, _d2) = make_written(&mut fd, 0x20, 4);
        // Two reader ops reading vn in slot 0.
        let mut readers = Vec::new();
        for i in 0..2 {
            let pc = Address::new(Rc::clone(&r), 0x1000 + i * 4);
            let op = fd.obank_mut().create_at(1, pc);
            fd.obank_mut().change_opcode(op, TypeOp::new(OpCode::CPUI_COPY, 0, "COPY"));
            fd.vbank_mut().add_descend(vn, op).unwrap();
            fd.obank_mut().get_mut(op).unwrap().set_input(Some(vn), 0);
            readers.push(op);
        }
        assert_eq!(fd.vbank().get(vn).unwrap().num_descend(), 2);
        assert_eq!(fd.vbank().get(newvn).unwrap().num_descend(), 0);

        fd.total_replace(vn, newvn).unwrap();

        // All readers now read newvn; vn has no descendants left.
        for &op in &readers {
            assert_eq!(fd.obank().get(op).unwrap().get_in(0), Some(newvn));
        }
        assert_eq!(fd.vbank().get(vn).unwrap().num_descend(), 0);
        assert_eq!(fd.vbank().get(newvn).unwrap().num_descend(), 2);
    }

    #[test]
    fn storage_sources_survive_replacements_clones_and_source_deletion() {
        let mut fd = build_fd();
        let original = fd.new_varnode(4, &Address::new(ram(&fd), 0x80), None);
        let first = fd.new_unique(4, None);
        fd.total_replace(original, first).unwrap();
        fd.delete_varnode(original).unwrap();
        let second = fd.new_unique(4, None);
        fd.total_replace(first, second).unwrap();
        let cloned = fd.clone_varnode(second);
        for vn in [first, second, cloned] {
            let sources = fd.kuna_storage_sources(vn);
            assert_eq!(sources.len(), 1);
            assert_eq!(sources[0].address.get_offset(), 0x80);
            assert_eq!(sources[0].size, 4);
        }
        fd.delete_varnode(first).unwrap();
        assert!(fd.kuna_storage_sources(first).is_empty());
        let reused = fd.new_unique(4, None);
        assert!(fd.kuna_storage_sources(reused).is_empty());
        fd.clear();
        assert!(fd.kuna_storage_sources(second).is_empty());
    }

    #[test]
    fn large_storage_merge_preserves_order_and_distinct_write_sites() {
        use crate::kuna_varsources::StorageSource;

        let mut fd = build_fd();
        let dst = fd.new_unique(4, None);
        let ram = ram(&fd);
        let source = |offset, write: Option<u64>| StorageSource {
            address: Address::new(Rc::clone(&ram), offset),
            size: 4,
            write_address: write.map(|pc| Address::new(Rc::clone(&ram), pc)),
        };
        fd.kuna_extend_storage_sources(dst, (0..64).map(|offset| source(offset, None)));
        fd.kuna_extend_storage_sources(
            dst,
            (40..64).map(|offset| source(offset, None)).chain([
                source(53, Some(0x100)),
                source(4, Some(0x100)),
                source(53, Some(0x100)),
                source(53, Some(0x101)),
            ]),
        );

        let mut expected: Vec<_> = (0..64).map(|offset| (offset, None)).collect();
        expected.extend([(53, Some(0x100)), (4, Some(0x100)), (53, Some(0x101))]);
        let actual: Vec<_> = fd.kuna_storage_sources(dst).iter().map(|source| {
            (
                source.address.get_offset(),
                source.write_address.as_ref().map(Address::get_offset),
            )
        }).collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn storage_sources_skip_constants_and_unspecified_width_changes() {
        let mut fd = build_fd();
        let original = fd.new_varnode(4, &Address::new(ram(&fd), 0x80), None);
        let constant = fd.new_constant(4, 7);
        let temp = fd.new_unique(4, None);
        fd.total_replace(original, constant).unwrap();
        fd.kuna_inherit_storage(temp, constant);
        assert!(fd.kuna_storage_sources(constant).is_empty());
        assert!(fd.kuna_storage_sources(temp).is_empty());
        let narrow = fd.new_unique(1, None);
        fd.kuna_inherit_storage(narrow, original);
        assert!(fd.kuna_storage_sources(narrow).is_empty());
        fd.kuna_inherit_storage_slice(narrow, original, 4, 1);
        assert!(fd.kuna_storage_sources(narrow).is_empty());
    }

    #[test]
    fn ghidra_naming_does_not_track_storage_sources() {
        let mut context = ArchContext::new(build_manager());
        context.name_style_angr = false;
        let space = context.manage().get_space_by_name("ram").unwrap().clone();
        let mut fd = Funcdata::new(
            "func", "func", Rc::new(context), Address::new(space.clone(), 0x1000),
            0x10000000, 0x40,
        ).unwrap();
        let original = fd.new_varnode(4, &Address::new(space, 0x80), None);
        let replacement = fd.new_unique(4, None);
        fd.total_replace(original, replacement).unwrap();
        assert!(fd.kuna_storage_sources(replacement).is_empty());
    }

    #[test]
    fn storage_sources_slice_each_home_from_its_significance_offset() {
        let mut fd = build_fd();
        let little = fd.new_varnode(8, &Address::new(ram(&fd), 0x80), None);
        let big_space = Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR, "bigreg", true, 8, 1, 5,
            addrspace_flags::hasphysical, 1, 1,
        ));
        let big = fd.new_varnode(8, &Address::new(big_space, 0x100), None);
        let temp = fd.new_unique(8, None);
        fd.kuna_inherit_storage(temp, little);
        fd.kuna_inherit_storage(temp, big);
        fd.kuna_inherit_storage(temp, little);
        assert_eq!(fd.kuna_storage_sources(temp).len(), 2);
        let slice = fd.new_unique(2, None);
        fd.kuna_inherit_storage_slice(slice, temp, 1, 2);
        let sources = fd.kuna_storage_sources(slice);
        assert_eq!(sources.len(), 2);
        assert_eq!(sources[0].address.get_offset(), 0x81);
        assert_eq!(sources[1].address.get_offset(), 0x105);
        assert!(sources.iter().all(|source| source.size == 2));
    }

    #[test]
    fn removed_extensions_preserve_low_byte_homes_without_arithmetic_origins() {
        for opcode in [OpCode::CPUI_INT_ZEXT, OpCode::CPUI_INT_SEXT, OpCode::CPUI_INT_ADD] {
            let mut fd = build_fd();
            let memory = ram(&fd);
            let size = if opcode == OpCode::CPUI_INT_ADD { 4 } else { 1 };
            let input = fd.new_unique(size, None);
            let op = fd.new_op(if opcode == OpCode::CPUI_INT_ADD { 2 } else { 1 }, Address::new(memory.clone(), 0x1000));
            fd.op_set_opcode_code(op, opcode);
            fd.new_varnode_out(4, &Address::new(memory, 0x80), op).unwrap();
            fd.op_set_input(op, input, 0).unwrap();
            if opcode == OpCode::CPUI_INT_ADD {
                let constant = fd.new_constant(size, 1);
                fd.op_set_input(op, constant, 1).unwrap();
            }
            fd.op_destroy(op);
            let sources = fd.kuna_storage_sources(input);
            if opcode == OpCode::CPUI_INT_ADD {
                assert!(sources.is_empty());
            } else {
                assert_eq!(sources.len(), 1);
                assert_eq!(sources[0].address.get_offset(), 0x80);
                assert_eq!(sources[0].size, 1);
            }
        }
    }

    #[test]
    fn total_replace_constant_clones_per_read() {
        // A constant being placed by op_set_input where it already has a
        // descendant must be cloned (constants get one descendant unless
        // spacebase).
        let mut fd = build_fd();
        let r = ram(&fd);
        let (src, _d) = make_written(&mut fd, 0x10, 4);
        // Reader op reading src.
        let pc = Address::new(Rc::clone(&r), 0x1000);
        let op = fd.obank_mut().create_at(1, pc);
        fd.obank_mut().change_opcode(op, TypeOp::new(OpCode::CPUI_COPY, 0, "COPY"));
        fd.vbank_mut().add_descend(src, op).unwrap();
        fd.obank_mut().get_mut(op).unwrap().set_input(Some(src), 0);

        // A constant already read once (so it has a descendant).
        let c = fd.new_constant(4, 7);
        let pc2 = Address::new(r, 0x1004);
        let op2 = fd.obank_mut().create_at(1, pc2);
        fd.obank_mut().change_opcode(op2, TypeOp::new(OpCode::CPUI_COPY, 0, "COPY"));
        fd.vbank_mut().add_descend(c, op2).unwrap();
        fd.obank_mut().get_mut(op2).unwrap().set_input(Some(c), 0);

        // Replace all reads of src with the (already-used) constant c.  op's slot
        // must get a *clone* of c (a distinct constant varnode), not c itself.
        fd.total_replace(src, c).unwrap();
        let got = fd.obank().get(op).unwrap().get_in(0).unwrap();
        assert_ne!(got, c, "constant must be cloned for the second reader");
        assert!(fd.vbank().get(got).unwrap().is_constant());
        assert_eq!(fd.vbank().get(got).unwrap().get_offset(), 7);
    }

    #[test]
    fn lone_descend_and_snapshot() {
        let mut fd = build_fd();
        let r = ram(&fd);
        let (vn, _d) = make_written(&mut fd, 0x10, 4);
        assert_eq!(fd.lone_descend(vn), None); // zero descendants
        let pc = Address::new(r, 0x2000);
        let op = fd.obank_mut().create_at(1, pc);
        fd.obank_mut().change_opcode(op, TypeOp::new(OpCode::CPUI_COPY, 0, "COPY"));
        fd.vbank_mut().add_descend(vn, op).unwrap();
        fd.obank_mut().get_mut(op).unwrap().set_input(Some(vn), 0);
        assert_eq!(fd.lone_descend(vn), Some(op));
        assert_eq!(fd.descend_snapshot(vn), vec![op]);
    }

    /// Inputs are flagged correctly through the bank set_input path used by the
    /// finder tests (sanity check the test scaffolding itself).
    #[test]
    fn make_input_sets_input_flag() {
        let mut fd = build_fd();
        let inp = make_input(&mut fd, 0x100, 4);
        let v = fd.vbank().get(inp).unwrap();
        assert!(v.is_input());
        assert_eq!(v.get_flags() & varnode_flags::input, varnode_flags::input);
    }

    // =====================================================================
    // VERIFIER (w10-doublemove): adversarial tests for combine_input_varnodes
    // (funcdata_varnode.cc:383).  The ported body has NO porter unit test in
    // this module, so these pin the C++-faithful behavior at the spots the
    // hunt list flagged: the isInput / contiguity guards (and the partial-state
    // they leave on the throw path), the little-endian contiguity arithmetic,
    // and the PIECE-reader -> COPY collapse with the new combined input.
    // =====================================================================

    /// Build a 2-input PIECE op reading (vnhi, vnlo) and register it on both
    /// operands' descend lists (mirrors how RuleDoubleOut would have wired it).
    fn make_piece_reader(fd: &mut Funcdata, off: u64, vnhi: VarnodeId, vnlo: VarnodeId) -> OpId {
        let r = ram(fd);
        let pc = Address::new(r, off);
        let op = fd.obank_mut().create_at(2, pc);
        fd.obank_mut().change_opcode(op, TypeOp::new(OpCode::CPUI_PIECE, 0, "PIECE"));
        fd.vbank_mut().add_descend(vnhi, op).unwrap();
        fd.obank_mut().get_mut(op).unwrap().set_input(Some(vnhi), 0);
        fd.vbank_mut().add_descend(vnlo, op).unwrap();
        fd.obank_mut().get_mut(op).unwrap().set_input(Some(vnlo), 1);
        op
    }

    /// HUNT LIST (Exception -> Result partial-state parity; isInput guard).
    /// C++ `combineInputVarnodes` throws "Varnodes being combined are not inputs"
    /// (funcdata_varnode.cc:386-387) BEFORE touching the graph.  The Rust port
    /// must return Err at the same point with NO mutation (no destroyed
    /// varnodes, no new input).  A free (non-input) hi varnode triggers it.
    #[test]
    fn combine_input_varnodes_w10dm_rejects_non_input_no_mutation() {
        let mut fd = build_fd();
        // lo is a real input at 0x100 size 4; hi is a *free* varnode at 0x104.
        let lo = make_input(&mut fd, 0x100, 4);
        let r = ram(&fd);
        let hi = fd.new_varnode(4, &Address::new(r, 0x104), None);
        let before = fd.num_varnodes();
        let res = fd.combine_input_varnodes(hi, lo);
        assert!(res.is_err(), "non-input hi must be rejected (cc:386-387)");
        // Partial-state parity: the early throw leaves the graph untouched.
        assert_eq!(fd.num_varnodes(), before, "no varnode created/destroyed on the reject");
        assert!(fd.vbank().get(lo).unwrap().is_input(), "lo input survives");
        assert!(fd.vbank().get(hi).unwrap().is_free(), "hi survives unchanged");
    }

    /// HUNT LIST (contiguity arithmetic + Result partial-state; little-endian).
    /// C++ LE branch: `otheraddr = vnLo->getAddr() + vnLo->getSize();
    /// isContiguous = (otheraddr == vnHi->getAddr())` (cc:395-398).  With lo@0x100
    /// size 4 -> otheraddr 0x104; a hi placed at 0x108 (NOT 0x104) is a gap, so
    /// the C++ throws "not contiguous" (cc:399-400) before any mutation.
    #[test]
    fn combine_input_varnodes_w10dm_rejects_noncontiguous_le() {
        let mut fd = build_fd();
        let lo = make_input(&mut fd, 0x100, 4);
        let hi = make_input(&mut fd, 0x108, 4); // gap: 0x104 != 0x108
        let before = fd.num_varnodes();
        let res = fd.combine_input_varnodes(hi, lo);
        assert!(res.is_err(), "non-contiguous LE pieces must be rejected (cc:399-400)");
        assert_eq!(fd.num_varnodes(), before, "no mutation on the contiguity reject");
        // The boundary case (hi exactly at otheraddr) is the *accepted* path,
        // proven by the collapse test below — confirming the == is the real edge.
    }

    /// HUNT LIST (the happy path: PIECE-reader collapse, LE addr selection).
    /// Two contiguous LE inputs (lo@0x100 sz4, hi@0x104 sz4) read by a single
    /// PIECE(hi,lo).  Per cc:443-451 the originals are destroyed, a size-8 input
    /// is created at `addr` (= lo's addr in LE, cc:389/396), and the PIECE
    /// becomes a COPY reading that new input in slot 0.  No otherOps, so no
    /// SUBPIECE replacements are made.
    #[test]
    fn combine_input_varnodes_w10dm_le_piece_collapses_to_copy() {
        let mut fd = build_fd();
        let r = ram(&fd);
        let lo = make_input(&mut fd, 0x100, 4);
        let hi = make_input(&mut fd, 0x104, 4);
        let piece = make_piece_reader(&mut fd, 0x2000, hi, lo);

        fd.combine_input_varnodes(hi, lo).expect("contiguous LE inputs combine");

        // The PIECE became a COPY (cc:450).
        assert_eq!(fd.obank().get(piece).unwrap().code(), OpCode::CPUI_COPY);
        // Its single input is the new combined whole (slot 1 removed, cc:418).
        assert_eq!(fd.obank().get(piece).unwrap().num_input(), 1, "COPY is unary now");
        let whole = fd.obank().get(piece).unwrap().get_in(0).expect("copy in0");
        let wv = fd.vbank().get(whole).unwrap();
        assert!(wv.is_input(), "combined whole is a function input (cc:446-447)");
        assert_eq!(wv.get_size(), 8, "outSize = hi.size + lo.size (cc:443)");
        // LE: the new input sits at lo's address (addr = vnLo->getAddr()).
        assert_eq!(wv.get_addr(), &Address::new(Rc::clone(&r), 0x100));
        // Originals are gone.
        assert!(fd.vbank().get(lo).is_none(), "vnLo destroyed (cc:445)");
        assert!(fd.vbank().get(hi).is_none(), "vnHi destroyed (cc:444)");
    }
}

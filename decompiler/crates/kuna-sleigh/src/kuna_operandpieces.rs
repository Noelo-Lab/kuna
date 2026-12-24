//! Typed operand pieces from SLEIGH's print walk (kuna).
//!
//! [`StructuredAssembly`] carries the same mnemonic and body text as
//! [`crate::translate::Translate::print_assembly_into`], plus pieces that tile
//! the body: literal text, registers, constants and addresses. The walk mirrors
//! `Constructor::printBody` and prints every leaf operand with the symbol's own
//! printer, so the body is byte-identical to the text API; it reads the
//! resolved [`FixedHandle`]s of the operand and of every enclosing subtable to
//! classify each leaf.

use std::ops::Range;

use kuna_base::error::{KunaError, KunaResult};
use kuna_base::space::{spacetype, AddrSpace};

use crate::context::FixedHandle;
use crate::slghpatexpress::{PatternExpression, PatternValue};
use crate::slghsymbol::{
    Constructor, ConstructorRef, OperandSymbol, SymbolKind, SymbolTable, SymbolType, SymbolWalker,
};

/// One decoded instruction: its text and the typed pieces of its body.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructuredAssembly {
    /// The instruction length in bytes.
    pub length: i32,
    /// The mnemonic, exactly as the text API prints it.
    pub mnemonic: String,
    /// The operand text, exactly as the text API prints it.
    pub body: String,
    /// Non-empty pieces in body order; their spans tile `body`.
    pub pieces: Vec<OperandPiece>,
}

impl StructuredAssembly {
    /// The instruction with its whole body as one text piece, for translators
    /// that print text only or when operand handles cannot be resolved.
    pub fn text_only(length: i32, mnemonic: String, body: String) -> StructuredAssembly {
        let pieces = if body.is_empty() {
            Vec::new()
        } else {
            vec![OperandPiece {
                span: 0..body.len(),
                operand: None,
                kind: PieceKind::Text,
            }]
        };
        StructuredAssembly {
            length,
            mnemonic,
            body,
            pieces,
        }
    }

    /// The text of `piece` within [`Self::body`].
    ///
    /// Panics if `piece.span` is out of bounds or not on UTF-8 boundaries of
    /// [`Self::body`].
    pub fn text(&self, piece: &OperandPiece) -> &str {
        &self.body[piece.span.clone()]
    }
}

/// A run of the body printed by one SLEIGH source.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperandPiece {
    /// Byte range within [`StructuredAssembly::body`].
    pub span: Range<usize>,
    /// The operand of the instruction's root (post-flow-through) constructor
    /// this piece belongs to (SLEIGH operand index, not print order); `None`
    /// for its literal text.
    pub operand: Option<u32>,
    /// What the piece denotes.
    pub kind: PieceKind,
}

/// What an operand piece denotes.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PieceKind {
    /// Literal text: punctuation, size keywords, condition names.
    Text,
    /// A register: its name as printed and its register-space storage.
    #[non_exhaustive]
    Register {
        /// The register name as printed by SLEIGH.
        name: String,
        /// Byte offset within the processor's `"register"` address space.
        offset: u64,
        /// Register width in bytes.
        size: u32,
    },
    /// A scalar the instruction encodes.
    #[non_exhaustive]
    Constant {
        /// SLEIGH's signed 64-bit (`intb`) constant value.
        value: i64,
    },
    /// A memory address: a constant matching an enclosing memory-space handle,
    /// a value computed from the instruction's own address, or a varnode in a
    /// memory space.
    #[non_exhaustive]
    Address {
        /// Name of the target address space (for example `"ram"` or `"code"`).
        space: String,
        /// Byte offset within `space`, including on word-addressed targets.
        offset: u64,
        /// `true` when SLEIGH marks the operand (or an enclosing subtable) as a
        /// code-address flow target (`goto`/`call` destination).
        code: bool,
        /// `true` when classification comes from a non-code memory-space handle
        /// (a memory varnode or enclosing memory-space subtable, such as
        /// `[0x3fc8]` in a load), `false` for flow targets and PC-relative
        /// values without an enclosing memory handle (such as `LEA` or `ADR`).
        /// A literal load whose specification reads the address in its own
        /// p-code (ARM `ldr r0,[0x438]`, AArch64 `ldr x0, 0x438`) has no such
        /// handle and also answers `false`.
        deref: bool,
    },
}

enum PcRelative {
    None,
    /// Already in byte units (from `FlowDest` / `FlowRef`).
    ByteOffset,
    /// In addressable units (`Start`/`End`/`Next2` pattern expressions).
    AddressUnits,
}

struct Frame {
    hand: FixedHandle,
    code: bool,
}

struct PiecePrinter<'t> {
    table: &'t SymbolTable,
    body: String,
    pieces: Vec<OperandPiece>,
    frames: Vec<Frame>,
}

/// Print the body of the instruction at the walker's base state, recording
/// typed pieces. The walker must stand on a context with resolved handles.
pub(crate) fn print_body_pieces(
    ct: &Constructor,
    walker: &mut (impl SymbolWalker + ?Sized),
    table: &SymbolTable,
) -> KunaResult<(String, Vec<OperandPiece>)> {
    let mut printer = PiecePrinter {
        table,
        body: String::new(),
        pieces: Vec::new(),
        frames: Vec::new(),
    };
    printer.body_of(ct, walker)?;
    Ok((printer.body, printer.pieces))
}

impl<'t> PiecePrinter<'t> {
    fn body_of(
        &mut self,
        ct: &Constructor,
        walker: &mut (impl SymbolWalker + ?Sized),
    ) -> KunaResult<()> {
        let flowthru = ct.get_flowthru_index();
        if flowthru != -1 && self.is_subtable_operand(ct, flowthru)? {
            walker.push_operand(flowthru)?;
            let inner = self.table.get_constructor(walker.get_constructor()?)?;
            self.body_of(inner, walker)?;
            walker.pop_operand()?;
            return Ok(());
        }
        let first = ct.get_first_whitespace();
        if first < 0 {
            return Ok(());
        }
        for piece in ct.get_print_pieces().iter().skip(first as usize + 1) {
            self.piece(ct, piece, None, false, walker)?;
        }
        Ok(())
    }

    fn piece(
        &mut self,
        ct: &Constructor,
        piece: &[u8],
        operand: Option<u32>,
        code_address: bool,
        walker: &mut (impl SymbolWalker + ?Sized),
    ) -> KunaResult<()> {
        if piece.first() != Some(&b'\n') {
            let start = self.body.len();
            self.body.push_str(&String::from_utf8_lossy(piece));
            self.push(start, operand, PieceKind::Text);
            return Ok(());
        }
        let &tag = piece
            .get(1)
            .ok_or_else(|| KunaError::sleigh("truncated operand print piece"))?;
        let opid = ct.get_operand(i32::from(tag) - i32::from(b'A'))?;
        let opsym = self.symbol(opid)?;
        let SymbolKind::Operand(op) = opsym.kind() else {
            return Err(KunaError::sleigh("print piece names a non-operand symbol"));
        };
        let index = op.get_index();
        let top_index = u32::try_from(index)
            .map_err(|_| KunaError::sleigh("negative operand index in print piece"))?;
        let operand = operand.or(Some(top_index));
        let triple = op
            .get_defining_symbol()
            .map(|id| self.symbol(id))
            .transpose()?;
        if triple.is_some_and(|t| t.get_type() == SymbolType::Subtable) {
            let hand = walker.get_fixed_handle(index)?;
            let next_code_address = code_address
                || (op.is_code_address() && walker.get_cur_space().get_addr_size() == 8);
            self.frames.push(Frame {
                hand,
                code: op.is_code_address(),
            });
            walker.push_operand(index)?;
            let inner = self.table.get_constructor(walker.get_constructor()?)?;
            for p in inner.get_print_pieces() {
                self.piece(inner, p, operand, next_code_address, walker)?;
            }
            walker.pop_operand()?;
            self.frames.pop();
            return Ok(());
        }
        let start = self.body.len();
        opsym.print_with_address(&mut self.body, walker, self.table, code_address)?;
        let printed = &self.body[start..];
        let hand = walker.borrow_fixed_handle(index)?;
        let kind = self.classify_leaf(op, triple.map(|t| t.kind()), &hand, printed, walker)?;
        self.push(start, operand, kind);
        Ok(())
    }

    fn classify_leaf(
        &self,
        op: &OperandSymbol,
        triple: Option<&SymbolKind>,
        hand: &FixedHandle,
        printed: &str,
        walker: &(impl SymbolWalker + ?Sized),
    ) -> KunaResult<PieceKind> {
        let code = op.is_code_address() || self.frames.iter().any(|f| f.code);
        let pc_relative = match triple {
            None => match op.get_defining_expression() {
                Some(expr) if self.reads_instruction_address(expr, 0)? => PcRelative::AddressUnits,
                _ => PcRelative::None,
            },
            Some(SymbolKind::Name(_)) => return Ok(PieceKind::Text),
            Some(SymbolKind::Varnode(_) | SymbolKind::VarnodeList(_)) => {
                return Ok(varnode_kind(hand, printed, code));
            }
            Some(SymbolKind::Start(_) | SymbolKind::End(_) | SymbolKind::Next2(_)) => {
                return Ok(self.inst_addr_kind(hand, code));
            }
            Some(SymbolKind::FlowDest(_) | SymbolKind::FlowRef(_)) => PcRelative::ByteOffset,
            Some(
                SymbolKind::Value(_)
                | SymbolKind::ValueMap(_)
                | SymbolKind::Context(_)
                | SymbolKind::Epsilon(_),
            ) => PcRelative::None,
            Some(_) => return Ok(PieceKind::Text),
        };
        if hand.offset_space.is_some()
            || !matches!(hand.space.as_deref(), Some(s) if s.get_type() == spacetype::IPTR_CONSTANT)
        {
            return Ok(PieceKind::Text);
        }
        let value = hand.offset_offset;
        if let Some(kind) = self.dereferenced_address(value, code) {
            return Ok(kind);
        }
        match pc_relative {
            PcRelative::ByteOffset => {
                if let Some(space) = walker.get_addr().get_space() {
                    return Ok(PieceKind::Address {
                        space: space.get_name().to_string(),
                        offset: space.wrap_offset(value),
                        code,
                        deref: false,
                    });
                }
            }
            PcRelative::AddressUnits => {
                if let Some(space) = walker.get_addr().get_space() {
                    let byte_off = AddrSpace::address_to_byte(value, space.get_word_size());
                    return Ok(PieceKind::Address {
                        space: space.get_name().to_string(),
                        offset: space.wrap_offset(byte_off),
                        code,
                        deref: false,
                    });
                }
            }
            PcRelative::None => {}
        }
        Ok(PieceKind::Constant {
            value: value as i64,
        })
    }

    /// Classify `inst_start`, `inst_next`, and `inst_next2`: they name a code
    /// address rather than a data varnode, so `deref` is true only when an
    /// enclosing memory-space handle dereferences that location.
    fn inst_addr_kind(&self, hand: &FixedHandle, code: bool) -> PieceKind {
        match hand.space.as_deref() {
            Some(space) if hand.offset_space.is_none() && is_memory(space) => self
                .dereferenced_address(hand.offset_offset, code)
                .unwrap_or_else(|| PieceKind::Address {
                    space: space.get_name().to_string(),
                    offset: hand.offset_offset,
                    code,
                    deref: false,
                }),
            _ => PieceKind::Text,
        }
    }

    /// The innermost memory-space handle around the leaf, when it is a fixed
    /// location at `value`: the operand dereferences the constant. A flow
    /// target's handle names the place to go, not memory to read, so it is no
    /// dereference.
    fn dereferenced_address(&self, value: u64, code: bool) -> Option<PieceKind> {
        for frame in self.frames.iter().rev() {
            let Some(space) = frame.hand.space.as_deref() else {
                continue;
            };
            if !is_memory(space) {
                continue;
            }
            if frame.hand.offset_space.is_some() {
                return None;
            }
            let offset = frame.hand.offset_offset;
            let ws = space.get_word_size();
            if offset == space.wrap_offset(value)
                || offset == space.wrap_offset(AddrSpace::address_to_byte(value, ws))
            {
                return Some(PieceKind::Address {
                    space: space.get_name().to_string(),
                    offset,
                    code,
                    deref: !code,
                });
            }
            return None;
        }
        None
    }

    fn reads_instruction_address(&self, expr: &PatternExpression, depth: u32) -> KunaResult<bool> {
        if depth > 16 {
            return Ok(false);
        }
        Ok(match expr {
            PatternExpression::Value(value) => match value {
                PatternValue::StartInstructionValue(_)
                | PatternValue::EndInstructionValue(_)
                | PatternValue::Next2InstructionValue(_) => true,
                PatternValue::OperandValue(ov) => {
                    let ct = ConstructorRef {
                        table_id: ov.table_id(),
                        ct_id: ov.ct_id(),
                    };
                    let opid = self.table.get_constructor(ct)?.get_operand(ov.index())?;
                    let SymbolKind::Operand(op) = self.symbol(opid)?.kind() else {
                        return Ok(false);
                    };
                    match (op.get_defining_expression(), op.get_defining_symbol()) {
                        (Some(inner), _) => self.reads_instruction_address(inner, depth + 1)?,
                        (None, Some(id)) => matches!(
                            self.symbol(id)?.kind(),
                            SymbolKind::Start(_) | SymbolKind::End(_) | SymbolKind::Next2(_)
                        ),
                        (None, None) => false,
                    }
                }
                _ => false,
            },
            PatternExpression::Plus(b)
            | PatternExpression::Sub(b)
            | PatternExpression::Mult(b)
            | PatternExpression::LeftShift(b)
            | PatternExpression::RightShift(b)
            | PatternExpression::And(b)
            | PatternExpression::Or(b)
            | PatternExpression::Xor(b)
            | PatternExpression::Div(b) => {
                self.reads_instruction_address(b.get_left(), depth + 1)?
                    || self.reads_instruction_address(b.get_right(), depth + 1)?
            }
            PatternExpression::Minus(u) | PatternExpression::Not(u) => {
                self.reads_instruction_address(u.get_unary(), depth + 1)?
            }
        })
    }

    fn is_subtable_operand(&self, ct: &Constructor, index: i32) -> KunaResult<bool> {
        let SymbolKind::Operand(op) = self.symbol(ct.get_operand(index)?)?.kind() else {
            return Ok(false);
        };
        match op.get_defining_symbol() {
            Some(id) => Ok(self.symbol(id)?.get_type() == SymbolType::Subtable),
            None => Ok(false),
        }
    }

    fn symbol(&self, id: u32) -> KunaResult<&'t crate::slghsymbol::SleighSymbol> {
        self.table
            .find_symbol_by_id(id)
            .ok_or_else(|| KunaError::sleigh(format!("symbol id {id} is undefined")))
    }

    fn push(&mut self, start: usize, operand: Option<u32>, kind: PieceKind) {
        let end = self.body.len();
        if end == start {
            return;
        }
        if kind == PieceKind::Text {
            if let Some(last) = self.pieces.last_mut() {
                if last.kind == PieceKind::Text && last.operand == operand && last.span.end == start
                {
                    last.span.end = end;
                    return;
                }
            }
        }
        self.pieces.push(OperandPiece {
            span: start..end,
            operand,
            kind,
        });
    }
}

fn is_memory(space: &AddrSpace) -> bool {
    matches!(
        space.get_type(),
        spacetype::IPTR_PROCESSOR | spacetype::IPTR_SPACEBASE
    ) && !space.is_other_space()
        && space.get_name() != "register"
}

fn varnode_kind(hand: &FixedHandle, printed: &str, code: bool) -> PieceKind {
    match hand.space.as_deref() {
        Some(space) if hand.offset_space.is_none() && space.get_name() == "register" => {
            PieceKind::Register {
                name: printed.to_string(),
                offset: hand.offset_offset,
                size: hand.size,
            }
        }
        Some(space) if hand.offset_space.is_none() && is_memory(space) => PieceKind::Address {
            space: space.get_name().to_string(),
            offset: hand.offset_offset,
            code,
            deref: !code,
        },
        _ => PieceKind::Text,
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use kuna_base::address::Address;
    use kuna_base::space::{addrspace_flags, ConstantSpace, OtherSpace};

    use super::*;
    use crate::slghpatexpress::{
        BinaryExpression, ConstantValue, PatternExpressionContext, StartInstructionValue,
    };
    use crate::slghsymbol::SleighSymbol;

    fn make_space(name: &str, addr_size: u32, word_size: u32, index: i32) -> Rc<AddrSpace> {
        Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR,
            name,
            false,
            addr_size,
            word_size,
            index,
            addrspace_flags::hasphysical,
            1,
            1,
        ))
    }

    struct MockWalker {
        const_space: Rc<AddrSpace>,
        cur_space: Rc<AddrSpace>,
        addr: Address,
        dest: Address,
        handles: Vec<(i32, FixedHandle)>,
    }

    impl PatternExpressionContext for MockWalker {
        fn get_instruction_bytes(&self, _byteoff: i32, _numbytes: i32) -> KunaResult<u32> {
            Ok(0)
        }
        fn get_context_bytes(&self, _byteoff: i32, _numbytes: i32) -> KunaResult<u32> {
            Ok(0)
        }
        fn get_addr(&self) -> Address {
            self.addr.clone()
        }
        fn get_naddr(&self) -> Address {
            Address::new(Rc::clone(&self.cur_space), self.addr.get_offset() + 4)
        }
        fn get_n2addr(&self) -> KunaResult<Address> {
            Ok(Address::new(
                Rc::clone(&self.cur_space),
                self.addr.get_offset() + 8,
            ))
        }
        fn operand_value(&self, _index: i32, _table_id: u32, _ct_id: u32) -> KunaResult<i64> {
            Ok(0)
        }
    }

    impl SymbolWalker for MockWalker {
        fn push_operand(&mut self, _i: i32) -> KunaResult<()> {
            Ok(())
        }
        fn pop_operand(&mut self) -> KunaResult<()> {
            Ok(())
        }
        fn get_constructor(&self) -> KunaResult<ConstructorRef> {
            Ok(ConstructorRef {
                table_id: 0,
                ct_id: 0,
            })
        }
        fn get_fixed_handle(&self, i: i32) -> KunaResult<FixedHandle> {
            self.handles
                .iter()
                .find(|(idx, _)| *idx == i)
                .map(|(_, h)| h.clone())
                .ok_or_else(|| KunaError::sleigh("missing mock handle"))
        }
        fn get_const_space(&self) -> Rc<AddrSpace> {
            Rc::clone(&self.const_space)
        }
        fn get_cur_space(&self) -> Rc<AddrSpace> {
            Rc::clone(&self.cur_space)
        }
        fn get_dest_addr(&self) -> KunaResult<Address> {
            Ok(self.dest.clone())
        }
        fn get_ref_addr(&self) -> KunaResult<Address> {
            Ok(self.dest.clone())
        }
        fn get_instruction_bits(&self, _startbit: i32, _size: i32) -> KunaResult<u32> {
            Ok(0)
        }
        fn get_context_bits(&self, _startbit: i32, _size: i32) -> KunaResult<u32> {
            Ok(0)
        }
    }

    #[test]
    fn text_only_handles_empty_and_non_empty_bodies() {
        let empty = StructuredAssembly::text_only(1, "NOP".into(), String::new());
        assert_eq!(empty.length, 1);
        assert_eq!(empty.mnemonic, "NOP");
        assert!(empty.body.is_empty());
        assert!(empty.pieces.is_empty());

        let with_body = StructuredAssembly::text_only(4, "MOV".into(), "R0,R1".into());
        assert_eq!(with_body.pieces.len(), 1);
        assert_eq!(with_body.text(&with_body.pieces[0]), "R0,R1");
        assert_eq!(with_body.pieces[0].operand, None);
        assert_eq!(with_body.pieces[0].kind, PieceKind::Text);
    }

    #[test]
    fn other_space_is_not_classified_as_memory() {
        let other = Rc::new(OtherSpace::new(9));
        assert!(!is_memory(&other));
        let hand = FixedHandle {
            space: Some(other),
            size: 4,
            offset_offset: 0x10,
            ..FixedHandle::default()
        };
        assert_eq!(varnode_kind(&hand, "other_sym", false), PieceKind::Text);
    }

    #[test]
    fn word_addressed_pc_relative_expression_scales_to_bytes_while_flowdest_stays_bytes() {
        let const_space = Rc::new(ConstantSpace::new());
        let rom = make_space("rom", 3, 2, 1);

        let mut table = SymbolTable::new();
        table.add_scope();

        // Symbol 0: FlowDest (already byte offset).
        let flowdest_id = table
            .add_global_symbol(SleighSymbol::new_flowdest(
                b"flowdest",
                Rc::clone(&const_space),
            ))
            .unwrap();
        // Symbol 1: Start (`inst_start`, handle in code space with byte offset).
        let start_id = table
            .add_global_symbol(SleighSymbol::new_start(b"inst_start", Rc::clone(&const_space)))
            .unwrap();

        let ct_ref = ConstructorRef {
            table_id: 0,
            ct_id: 0,
        };

        // Operand 0: `inst_start + 3` in word units at byte offset 0x20 (word 0x10 -> word 0x13 -> byte 0x26).
        let mut op0 = SleighSymbol::new_operand(b"pcrel", 0, ct_ref);
        if let SymbolKind::Operand(op) = op0.kind_mut() {
            op.define_operand_expression(PatternExpression::Plus(BinaryExpression::new(
                PatternExpression::Value(PatternValue::StartInstructionValue(
                    StartInstructionValue,
                )),
                PatternExpression::Value(PatternValue::ConstantValue(ConstantValue::new(3))),
            )))
            .unwrap();
        }
        let op0_id = table.add_global_symbol(op0).unwrap();

        // Operand 1: FlowDest (byte offset 0x44).
        let mut op1 = SleighSymbol::new_operand(b"dest", 1, ct_ref);
        if let SymbolKind::Operand(op) = op1.kind_mut() {
            op.define_operand_symbol(flowdest_id).unwrap();
            op.set_code_address();
        }
        let op1_id = table.add_global_symbol(op1).unwrap();

        // Operand 2: direct Start symbol (`inst_start`, byte offset 0x20, not dereferenced).
        let mut op2 = SleighSymbol::new_operand(b"here", 2, ct_ref);
        if let SymbolKind::Operand(op) = op2.kind_mut() {
            op.define_operand_symbol(start_id).unwrap();
        }
        let op2_id = table.add_global_symbol(op2).unwrap();

        let mut ct = Constructor::new();
        ct.add_syntax(b"TEST");
        ct.add_syntax(b" ");
        ct.add_operand(op0_id);
        ct.add_syntax(b",");
        ct.add_syntax(b" ");
        ct.add_operand(op1_id);
        ct.add_syntax(b",");
        ct.add_operand(op2_id);

        let mut walker = MockWalker {
            const_space: Rc::clone(&const_space),
            cur_space: Rc::clone(&rom),
            addr: Address::new(Rc::clone(&rom), 0x20),
            dest: Address::new(Rc::clone(&rom), 0x44),
            handles: vec![
                (
                    0,
                    FixedHandle {
                        space: Some(Rc::clone(&const_space)),
                        offset_offset: 0x13, // word 0x10 + 3
                        ..FixedHandle::default()
                    },
                ),
                (
                    1,
                    FixedHandle {
                        space: Some(Rc::clone(&const_space)),
                        size: 3,
                        offset_offset: 0x44, // FlowDest already holds byte offset
                        ..FixedHandle::default()
                    },
                ),
                (
                    2,
                    FixedHandle {
                        space: Some(Rc::clone(&rom)),
                        size: 3,
                        offset_offset: 0x20,
                        ..FixedHandle::default()
                    },
                ),
            ],
        };

        let (body, pieces) = print_body_pieces(&ct, &mut walker, &table).unwrap();
        assert_eq!(body, "0x13, 0x44,0x20");
        assert_eq!(pieces.len(), 5);
        // Empty literal before op0 was skipped; "," and " " between op0 and op1 coalesced.
        assert_eq!(pieces[0].span, 0..4);
        assert_eq!(pieces[0].operand, Some(0));
        assert_eq!(
            pieces[0].kind,
            PieceKind::Address {
                space: "rom".into(),
                offset: 0x26, // word 0x13 * wordsize 2
                code: false,
                deref: false,
            }
        );
        assert_eq!(&body[pieces[1].span.clone()], ", ");
        assert_eq!(pieces[1].operand, None);
        assert_eq!(pieces[1].kind, PieceKind::Text);
        assert_eq!(pieces[2].operand, Some(1));
        assert_eq!(
            pieces[2].kind,
            PieceKind::Address {
                space: "rom".into(),
                offset: 0x44, // FlowDest stays byte offset 0x44
                code: true,
                deref: false,
            }
        );
        assert_eq!(&body[pieces[3].span.clone()], ",");
        assert_eq!(pieces[3].operand, None);
        assert_eq!(pieces[3].kind, PieceKind::Text);
        assert_eq!(pieces[4].operand, Some(2));
        assert_eq!(
            pieces[4].kind,
            PieceKind::Address {
                space: "rom".into(),
                offset: 0x20,
                code: false,
                deref: false,
            }
        );
    }
}

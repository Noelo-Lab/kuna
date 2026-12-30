//! The instruction and operand bit masks a function fingerprint hashes under.
//!
//! The matched constructor patterns pin an instruction's bits. A printed operand
//! then claims the bits its own expression reads, and a claimed bit stops being
//! an instruction bit even where a pattern also constrained it: the sign bit that
//! selects between two `imm8` constructors belongs to the immediate. An operand
//! that reads no bits takes the pattern bits of its own subtable instead.
//!
//! Origin: Ghidra's `SleighDebugLogger.buildMasks`, which supplies
//! `InstructionPrototype.getInstructionMask` and `getOperandValueMask`.

use super::*;
use crate::slghpatexpress::PatternValue;

const LEN: usize = MAX_INSTRUCTION_LEN as usize;
type Mask = [u8; LEN];

/// Nested operands or expressions deeper than this claim no further bits.
const MAX_NESTING: u32 = 32;

/// The pattern bits matched while an instruction was decoded.
#[derive(Default)]
pub(super) struct PatternBits {
    /// Every matched pattern.
    all: Mask,
    /// The patterns matched below each operand of the root constructor, by
    /// operand symbol.
    below: Vec<(u32, Mask)>,
}

impl PatternBits {
    /// Select the constructor of `subtable` at the walker's position, recording
    /// the bits that selected it: the decision fields and the matched pattern.
    /// `operand` is the root operand it lies below, `None` for the root itself.
    pub(super) fn resolve(
        &mut self,
        subtable: &crate::slghsymbol::SubtableSymbol,
        walker: &ParserWalker<'_>,
        operand: Option<u32>,
    ) -> KunaResult<u32> {
        let mut decisions = Vec::new();
        let (pattern, constructor) = subtable.resolve_matched(walker, &mut decisions)?;
        let mut found = Mask::default();
        let offset = walker.ctx.state[walker.point()].offset as usize;
        if let Some(bytes) = found.get_mut(offset..) {
            let len = pattern.get_length(false).max(0) as usize;
            for (i, dst) in bytes.iter_mut().take(len).enumerate() {
                *dst = pattern.get_mask((i * 8) as i32, 8, false) as u8;
            }
            for (start, size) in decisions {
                // Upstream drops the leading zero bytes of a decision field's
                // mask without moving its offset, so the field lands at the
                // constructor's first byte.
                let first = start.max(0) / 8 * 8;
                for bit in start.max(0)..start.saturating_add(size).min(32) {
                    if let Some(dst) = bytes.get_mut((bit - first) as usize / 8) {
                        *dst |= 0x80 >> (bit % 8);
                    }
                }
            }
        }
        merge(&mut self.all, &found);
        let Some(operand) = operand else { return Ok(*constructor) };
        match self.below.iter_mut().find(|(id, _)| *id == operand) {
            Some((_, mask)) => merge(mask, &found),
            None => self.below.push((operand, found)),
        }
        Ok(*constructor)
    }

    pub(super) fn all(&self) -> &Mask {
        &self.all
    }

    /// The pattern bits below the root operand that shares `name`.
    fn named(&self, table: &SymbolTable, name: &[u8]) -> Option<Mask> {
        self.below
            .iter()
            .rev()
            .find(|(id, _)| table.find_symbol_by_id(*id).is_some_and(|sym| sym.get_name() == name))
            .map(|&(_, mask)| mask)
    }
}

fn merge(into: &mut Mask, from: &Mask) {
    for (dst, src) in into.iter_mut().zip(from) {
        *dst |= src;
    }
}

/// The bits operand `slot` of the constructor at `node` claims.
pub(super) fn operand_mask(
    table: &SymbolTable,
    pos: &ParserContext,
    patterns: &PatternBits,
    node: usize,
    slot: i32,
) -> KunaResult<Mask> {
    let mut mask = Mask::default();
    let Some(ct) = pos.state[node].ct else { return Ok(mask) };
    Claims { table, pos }.operand(node, ct, slot, &mut mask, MAX_NESTING)?;
    if mask == Mask::default() {
        let id = table.get_constructor(ct)?.get_operand(slot)?;
        if let Some(sym) = table.find_symbol_by_id(id) {
            mask = patterns.named(table, sym.get_name()).unwrap_or(mask);
        }
    }
    Ok(mask)
}

struct Claims<'a> {
    table: &'a SymbolTable,
    pos: &'a ParserContext,
}

impl Claims<'_> {
    /// `SleighDebugLogger.combineOperandMask`.
    fn operand(
        &self,
        node: usize,
        ct: ConstructorRef,
        slot: i32,
        mask: &mut Mask,
        depth: u32,
    ) -> KunaResult<()> {
        let Some(depth) = depth.checked_sub(1) else { return Ok(()) };
        let op = operand_symbol(self.table, ct, slot)?;
        let child = self.pos.state[node].resolve.get(op.get_index() as usize).copied();
        let mut defined = None;
        let expression = match op.get_defining_symbol() {
            Some(id) => {
                let sym = self
                    .table
                    .find_symbol_by_id(id)
                    .ok_or_else(|| KunaError::sleigh("operand mask: defining symbol undefined"))?;
                if matches!(sym.kind(), SymbolKind::Subtable(_)) {
                    if let Some(child) = child {
                        self.printed(child, mask, depth)?;
                    }
                } else {
                    defined = sym.get_pattern_expression().ok().flatten();
                }
                defined.as_ref()
            }
            None => op.get_defining_expression(),
        };
        let Some(expression) = expression else { return Ok(()) };
        if op.get_offset_base() < 0 {
            let offset = self.pos.state[node].offset.wrapping_add(op.get_relative_offset());
            self.expression(node, expression, offset, mask, depth)
        } else if let Some(child) = child {
            self.expression(child, expression, self.pos.state[child].offset, mask, depth)
        } else {
            Ok(())
        }
    }

    /// `SleighDebugLogger.combineSymbolMask`: the operands a subtable prints.
    fn printed(&self, node: usize, mask: &mut Mask, depth: u32) -> KunaResult<()> {
        let Some(ct) = self.pos.state[node].ct else { return Ok(()) };
        for piece in self.table.get_constructor(ct)?.get_print_pieces() {
            if let [b'\n', index, ..] = piece.as_slice() {
                self.operand(node, ct, i32::from(index.wrapping_sub(b'A')), mask, depth)?;
            }
        }
        Ok(())
    }

    /// `SleighDebugLogger.combinePatternMask`: the token fields an expression reads.
    fn expression(
        &self,
        node: usize,
        expression: &PatternExpression,
        offset: u32,
        mask: &mut Mask,
        depth: u32,
    ) -> KunaResult<()> {
        let mut values = Vec::new();
        expression.list_values(&mut values);
        for value in values {
            match value {
                PatternValue::TokenField(field) => {
                    let (start, end) = field.byte_range();
                    let (low, high) = field.bit_range();
                    let (low, high) = ((low % 8) as u32, (high % 8) as u32);
                    let (first, last) =
                        if field.is_big_endian() { (end, start) } else { (start, end) };
                    for byte in start.max(0)..=end {
                        let low = if byte == first { low } else { 0 };
                        let high = if byte == last { high } else { 7 };
                        let at = offset as usize + byte as usize;
                        if let (Some(dst), true) = (mask.get_mut(at), low <= high) {
                            *dst |= (0xffu8 >> (7 - high + low)) << low;
                        }
                    }
                }
                PatternValue::OperandValue(value) => {
                    let ct = ConstructorRef { table_id: value.table_id(), ct_id: value.ct_id() };
                    self.operand(node, ct, value.index(), mask, depth)?;
                }
                _ => {}
            }
        }
        Ok(())
    }
}

//! Fetch a bounded, noncontiguous part of the instruction encoding into
//! local context. Only the primary bytes advance the instruction address.

use super::{
    calc_maskword, sla, validate_context_expression, ContextChange, Decoder, Encoder, KunaError,
    KunaResult, OperandValueResolver, PatternExpression, SymbolTable, SymbolWalkerChange,
};
use crate::memstate::construct_value;

const MAX_BYTES: usize = 16;

#[derive(Debug, Clone)]
struct Destination {
    word: i32,
    shift: i32,
    mask: u32,
    bytes: usize,
}

impl Destination {
    fn write(&self, walker: &mut (impl SymbolWalkerChange + ?Sized), value: u32) {
        walker.set_context_word(self.word, value << self.shift, self.mask);
    }
}

#[derive(Debug, Clone)]
pub struct ContextFetch {
    pub(super) address: PatternExpression,
    destinations: Box<[Destination]>,
    last_word: i32,
    bytes: usize,
}

impl ContextChange {
    /// `fetch(address, valid, field, ...)` in an instruction's local context.
    pub fn fetch(address: PatternExpression, fields: &[(i32, i32)]) -> KunaResult<Self> {
        if fields.len() < 2 || fields.len() > MAX_BYTES + 1 {
            return Err(KunaError::sleigh("fetch requires a validity bit and 1 to 16 bytes"));
        }
        let mut bytes = 0;
        let mut last_word = 0;
        let mut destinations: Vec<Destination> = Vec::with_capacity(fields.len());
        for (i, &(start, end)) in fields.iter().enumerate() {
            if start < 0 || end < start || end - start >= 32 {
                return Err(KunaError::sleigh("Invalid fetch field range"));
            }
            let width = end - start + 1;
            if i == 0 && width != 1 {
                return Err(KunaError::sleigh("fetch requires a one-bit validity field"));
            }
            if i != 0 && width % 8 != 0 {
                return Err(KunaError::sleigh("fetch fields must be whole bytes"));
            }
            let (word, shift, mask) = calc_maskword(start, end)?;
            if destinations.iter().any(|d| d.word == word && d.mask & mask != 0) {
                return Err(KunaError::sleigh("Overlapping fetch fields"));
            }
            let size = width as usize / 8;
            bytes += size;
            last_word = last_word.max(word);
            destinations.push(Destination { word, shift, mask, bytes: size });
        }
        if bytes > MAX_BYTES {
            return Err(KunaError::sleigh("fetch reads at most 16 bytes"));
        }
        Ok(Self::Fetch(Box::new(ContextFetch {
            address,
            destinations: destinations.into_boxed_slice(),
            last_word,
            bytes,
        })))
    }
}

impl ContextFetch {
    pub(super) fn validate(&self, table: &SymbolTable) -> KunaResult<()> {
        validate_context_expression(&self.address, table)
    }

    pub(super) fn apply(&self, walker: &mut (impl SymbolWalkerChange + ?Sized)) -> KunaResult<()> {
        // A decoded SLA can name a word outside the registered context.
        walker.get_context_bits(self.last_word * 32, 1)?;
        let word = self.address.get_value(walker)?;
        let mut buf = [0; MAX_BYTES];
        let present = walker.fetch_context_bytes(word, &mut buf[..self.bytes])?;
        self.destinations[0].write(walker, u32::from(present));
        let big = walker.get_cur_space().is_big_endian();
        let mut offset = 0;
        for field in &self.destinations[1..] {
            let value = if present {
                construct_value(&buf[offset..], field.bytes as i32, big) as u32
            } else {
                0
            };
            field.write(walker, value);
            offset += field.bytes;
        }
        Ok(())
    }

    pub(super) fn encode(&self, encoder: &mut dyn Encoder) {
        encoder.open_element(&sla::ELEM_CONTEXT_FETCH);
        self.address.encode(encoder);
        for d in &self.destinations {
            let start = d.word * 32 + d.mask.leading_zeros() as i32;
            let end = d.word * 32 + 31 - d.shift;
            encoder.open_element(&sla::ELEM_FETCH_FIELD);
            encoder.write_signed_integer(&sla::ATTRIB_STARTBIT, i64::from(start));
            encoder.write_signed_integer(&sla::ATTRIB_ENDBIT, i64::from(end));
            encoder.close_element(&sla::ELEM_FETCH_FIELD);
        }
        encoder.close_element(&sla::ELEM_CONTEXT_FETCH);
    }

    pub(super) fn decode(
        decoder: &mut dyn Decoder,
        trans: &dyn OperandValueResolver,
    ) -> KunaResult<ContextChange> {
        let el = decoder.open_element_id(&sla::ELEM_CONTEXT_FETCH)?;
        let address = PatternExpression::decode_expression(decoder, trans)?;
        let mut fields = Vec::new();
        while decoder.peek_element()? == sla::ELEM_FETCH_FIELD {
            if fields.len() > MAX_BYTES {
                return Err(KunaError::sleigh("Too many fetch fields"));
            }
            let field = decoder.open_element()?;
            let start = i32::try_from(decoder.read_signed_integer_id(&sla::ATTRIB_STARTBIT)?)
                .map_err(|_| KunaError::sleigh("Invalid fetch start bit"))?;
            let end = i32::try_from(decoder.read_signed_integer_id(&sla::ATTRIB_ENDBIT)?)
                .map_err(|_| KunaError::sleigh("Invalid fetch end bit"))?;
            decoder.close_element(field)?;
            fields.push((start, end));
        }
        decoder.close_element(el)?;
        ContextChange::fetch(address, &fields)
    }
}

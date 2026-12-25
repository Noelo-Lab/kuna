//! (kuna) One instruction's full p-code: each operation with its output, which
//! the Listing's own capture does not keep.

use std::fmt;
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::AddrSpace;
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;
use kuna_sleigh::translate::{PcodeEmit, Translate};

/// One p-code operation.
#[derive(Clone)]
pub(crate) struct Op {
    pub(crate) opcode: OpCode,
    pub(crate) out: Option<VarnodeData>,
    pub(crate) ins: Vec<VarnodeData>,
}

#[derive(Default)]
struct Capture {
    ops: Vec<Op>,
}

impl PcodeEmit for Capture {
    fn dump(&mut self, _addr: &Address, opc: OpCode, outvar: Option<&VarnodeData>, vars: &[VarnodeData]) {
        self.ops.push(Op { opcode: opc, out: outvar.cloned(), ins: vars.to_vec() });
    }
}

/// Why an address has no p-code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NotDecoded {
    /// The translator refused it, in its own words.
    Refused(String),
    Panicked,
    /// The translator answered no length an instruction can have.
    Length(i32),
}

impl fmt::Display for NotDecoded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NotDecoded::Refused(why) => f.write_str(why),
            NotDecoded::Panicked => f.write_str("the translator panicked"),
            NotDecoded::Length(len) => write!(f, "the translator answered a length of {len}"),
        }
    }
}

/// The byte length and the p-code of the instruction at `vma`.
pub(crate) fn decode(
    translate: &dyn Translate,
    code_space: &Rc<AddrSpace>,
    vma: u64,
) -> Result<(u32, Vec<Op>), NotDecoded> {
    let addr = Address::new(Rc::clone(code_space), vma);
    let mut capture = Capture::default();
    let decoded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        translate.one_instruction(&mut capture, &addr)
    }));
    match decoded {
        Ok(Ok(len)) => match u32::try_from(len) {
            Ok(size) if size > 0 => Ok((size, capture.ops)),
            _ => Err(NotDecoded::Length(len)),
        },
        Ok(Err(why)) => Err(NotDecoded::Refused(why.to_string())),
        Err(_) => Err(NotDecoded::Panicked),
    }
}

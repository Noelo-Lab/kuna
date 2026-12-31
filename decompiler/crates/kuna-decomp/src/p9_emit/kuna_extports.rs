//! (kuna) C for the EXT ports and the IO words of a target of
//! [`crate::kuna_wordc`].
//!
//! Both lie outside the core: 512 words of EXT, reached only by `(ext)n`
//! instructions, and 24-bit addresses of IO, reached only by `(io)n`. C has no name
//! for one. `ccarm` accepts `_ext` and `_io` on an object, but compiles each access
//! to a move of the DATA word with the same number, and it has no pointer to
//! either. So they are not objects here: an access is `ext_read(0x046)`,
//! `ext_write(0x046, v)`, `io_read(0x404702)` or `io_write(0x404702, v)`, and for a
//! computed number `ext_read_port(n)`, `ext_write_port(n, v)` and the same for `io`.
//!
//! The environment supplies each access. A computed address uses the same
//! interface as a literal one, after removing bits outside the address space.

use kuna_base::address::Address;
use kuna_base::space::AddrSpace;
use kuna_num::opcodes::OpCode;

use crate::architecture::Architecture;
use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::kuna_unitcalls::is_helper;

/// Bytes of the word at one number, in either space.
const WORD: i32 = 2;

/// A space outside the core.
pub(crate) struct Outside {
    pub read: &'static str,
    pub write: &'static str,
    pub read_port: &'static str,
    pub write_port: &'static str,
    /// Bytes of the integer that holds a computed number.
    pub number_size: i32,
    space: &'static str,
    ports: u64,
    digits: usize,
}

const EXT: Outside = Outside {
    read: "ext_read", write: "ext_write", read_port: "ext_read_port", write_port: "ext_write_port",
    number_size: 2, space: "EXT", ports: 1 << 9, digits: 5,
};
const IO: Outside = Outside {
    read: "io_read", write: "io_write", read_port: "io_read_port", write_port: "io_write_port",
    number_size: 4, space: "IO", ports: 1 << 24, digits: 8,
};

/// A fixed port, as the C names it.
pub(crate) struct Port {
    pub outside: &'static Outside,
    /// The number, with a label as a comment.
    pub text: String,
}

/// Device names reserved by the Carmel prelude.
pub(crate) fn names() -> impl Iterator<Item = &'static str> {
    [&EXT, &IO].into_iter().flat_map(|o| [o.read, o.write, o.read_port, o.write_port])
}

fn outside(arch: &Architecture, space: &AddrSpace) -> Option<&'static Outside> {
    if !crate::kuna_wordc::applies(arch) {
        return None;
    }
    [&EXT, &IO].into_iter().find(|o| o.space == space.get_name())
}

/// The port at `loc`, or None when `size` bytes there are not one.
pub(crate) fn fixed(fd: &Funcdata, arch: &Architecture, loc: &Address, size: i32) -> Option<Port> {
    let space = loc.get_space()?;
    let outside = outside(arch, space)?;
    let unit = u64::from(space.get_word_size());
    let port = loc.get_offset() / unit;
    if size != WORD || !loc.get_offset().is_multiple_of(unit) || port >= outside.ports {
        return None;
    }
    let number = format!("{port:#0digits$x}", digits = outside.digits);
    let label = fd.get_arch().name_for_global_varnode(loc, size, &Address::new_invalid())
        .map(|(name, offset, _)| match offset as u64 / unit {
            0 => name,
            words => format!("{name}+{words}"),
        })
        .filter(|name| !name.contains("*/"));
    let text = match label {
        Some(name) => format!("{number} /* {name} */"),
        None => number,
    };
    Some(Port { outside, text })
}

/// The space and the computed number of a `LOAD` or `STORE` of one port.
///
/// A pointer to IO has 24 bits here, but in C it would be one to DATA, with 16. So
/// the number is what the casts and the truncation to an address were applied to: the
/// functions behind the calls use only the bits of a port.
pub(crate) fn computed(fd: &Funcdata, arch: &Architecture, op: OpId) -> Option<(&'static Outside, VarnodeId)> {
    if !crate::kuna_wordc::applies(arch) {
        return None;
    }
    let access = fd.obank().get(op)?;
    let value = if access.code() == OpCode::CPUI_LOAD { access.get_out()? } else { access.get_in(2)? };
    let space = fd.vbank().get(access.get_in(0)?)?.get_offset();
    let outside = outside(arch, arch.manage().get_space(space as i32)?)?;
    if fd.vbank().get(value)?.get_size() != WORD {
        return None;
    }
    Some((outside, number(fd, access.get_in(1)?, outside.ports.ilog2())?))
}

/// The value behind the printed casts and truncations of `vn` that has the same low
/// `bits`.
pub(crate) fn number(fd: &Funcdata, mut vn: VarnodeId, bits: u32) -> Option<VarnodeId> {
    loop {
        let v = fd.vbank().get(vn)?;
        let Some(def) = v.get_def().filter(|_| v.is_implied()).and_then(|def| fd.obank().get(def)) else { return Some(vn) };
        let whole = match def.code() {
            OpCode::CPUI_CAST => true,
            OpCode::CPUI_SUBPIECE => {
                v.get_size() as u32 * 8 >= bits
                    && def.get_in(1).and_then(|low| fd.vbank().get(low)).is_some_and(|low| low.get_offset() == 0)
            }
            _ => false,
        };
        if !whole {
            return Some(vn);
        }
        vn = def.get_in(0)?;
    }
}

pub(crate) fn called(call: &str) -> Option<&str> {
    call.split('(').next()?.split_whitespace().last().filter(|_| is_helper(call))
}

/// The same operations serve ordinary and delayed accesses. The address of
/// a pending IO write can still contain the marker in bit 31.
pub(crate) const DECLARATIONS: &str = "\
/* Supply these device operations. A write must finish before it returns. Neither space aliases DATA. */
extern unsigned int ext_read(unsigned int n);
extern void ext_write(unsigned int n, unsigned int v);
extern unsigned int io_read(unsigned long n);
extern void io_write(unsigned long n, unsigned int v);
#define ext_read_port(n) ext_read((n) & 0x1ffU)
#define ext_write_port(n, v) ext_write((n) & 0x1ffU, (v))
#define io_read_port(n) io_read((n) & 0xffffffUL)
#define io_write_port(n, v) io_write((n) & 0xffffffUL, (v))
";

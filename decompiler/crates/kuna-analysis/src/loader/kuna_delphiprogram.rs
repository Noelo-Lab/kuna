//! (kuna) Is a 32-bit PE a program that Delphi compiled and linked? Delphi passes a
//! function's first arguments in EAX, EDX and ECX, so the answer selects the image's
//! compiler spec, `x86delphi.cspec` (`loadimage_object.rs (language_id_for)`).

use object::read::{Object, ObjectSection};

/// The words Delphi 2009 and later put before a class's virtual methods (`System.pas`,
/// `vmtSelfPtr` = -88 to `vmtDestroy` = -4): the address of the first virtual method,
/// seven table pointers that may be nil, the class name, the instance size, the parent,
/// and the eleven virtual methods of `TObject`. All of it is in the code section.
const HEADER_WORDS: usize = 22;
const NAME: usize = 8;
const INSTANCE_SIZE: usize = 9;
const PARENT: usize = 10;
const OBJECT_METHODS: usize = 11;

/// Is `file` a 32-bit x86 program that Delphi compiled and linked? It has the code section
/// that only Delphi's linker writes, `.itext` or the older `CODE`, and the class `TObject`.
/// Neither alone is enough: a C++Builder program can hold Delphi's classes, but its own
/// functions pass their arguments on the stack. Other files cost only the section names.
/// A PE32+ file that claims to be i386 is refused, since its addresses are wider than the
/// words of a class.
pub(crate) fn is_delphi_program(file: &object::File) -> bool {
    let delphi_section = |section: object::Section| matches!(section.name_bytes(), Ok(b".itext" | b"CODE"));
    matches!(file, object::File::Pe32(_))
        && file.architecture() == object::Architecture::I386
        && file.sections().any(delphi_section)
        && holds_tobject(&Code::new(file))
}

/// The executable sections' addresses and file data, in address order.
struct Code<'a>(Vec<(u64, &'a [u8])>);

impl<'a> Code<'a> {
    fn new(file: &object::File<'a>) -> Self {
        let executable = file.sections().filter(crate::entry::is_executable);
        let mut code: Vec<_> = executable.filter_map(|s| Some((s.address(), s.data().ok()?))).collect();
        code.sort_by_key(|(start, _)| *start);
        Self(code)
    }

    /// The bytes from `at` to the end of its section.
    fn bytes(&self, at: u64) -> Option<&'a [u8]> {
        let before = self.0.partition_point(|(start, _)| *start <= at);
        let (start, data) = self.0.get(before.checked_sub(1)?)?;
        data.get(usize::try_from(at - start).ok()?..).filter(|rest| !rest.is_empty())
    }
}

/// Does `code` hold the class `TObject`, which has no parent?
fn holds_tobject(code: &Code) -> bool {
    let mut words = code.0.iter().flat_map(|&(start, data)| (start..).step_by(4).zip(data.chunks_exact(4)));
    words.any(|(at, first)| {
        first == ((at + 4 * HEADER_WORDS as u64) as u32).to_le_bytes() && is_tobject(code, at) == Some(true)
    })
}

/// Has the header at `start` every kind of word a class's has, no parent, and the name
/// `TObject`? `None` if it runs past its section.
fn is_tobject(code: &Code, start: u64) -> Option<bool> {
    let header = code.bytes(start)?.get(..4 * HEADER_WORDS)?;
    let word = |n: usize| header[4 * n..][..4].iter().rev().fold(0, |value, &byte| value << 8 | u64::from(byte));
    let is_code = |n: usize| code.bytes(word(n)).is_some();
    Some(
        word(PARENT) == 0
            && word(INSTANCE_SIZE) >= 4
            && (1..NAME).all(|n| word(n) == 0 || is_code(n))
            && (OBJECT_METHODS..HEADER_WORDS).all(is_code)
            && code.bytes(word(NAME)).is_some_and(|name| name.starts_with(b"\x07TObject")),
    )
}

#[cfg(test)]
mod tests;

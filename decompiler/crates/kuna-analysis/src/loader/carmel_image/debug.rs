//! Functions, addressable variables and types from the debug part of a located
//! IEEE-695 image.
//!
//! This is a query of its own: [`super::read`] neither runs nor depends on it,
//! so an unsupported debug record does not affect the image. It reads only what
//! declares code and storage:
//!
//! * A named function block (BB4 public, BB6 static) is a function. A label is
//!   not, neither the assembler's nor a C label, although both have an address.
//! * A global or static symbol with a type and an address is a variable,
//!   function-local statics included.
//!
//! * The locator's label `__lc_cp` is the table of the startup code, which
//!   [`super::startup`] reads.
//!
//! Automatic and register variables, parameters, constants, lifetimes, source
//! lines and assembler contributions are not reported. Code and data without a
//! C declaration (assembler modules, modules compiled without debug
//! information) have only the public symbols of the image.
//!
//! The TIOF form is refused: it omits the address space of a static variable,
//! so its address is ambiguous.

use std::collections::BTreeMap;

use kuna_base::error::KunaResult;

use super::{class_space, err, letter, open, read_format, same_index, Cursor, Format, Id, Space, AS, AT, NN};

const TY: u8 = 0xf2;
const BB: u8 = 0xf8;
const BE: u8 = 0xf9;
/// Record codes start here; smaller bytes continue a record.
const FIRST_RECORD: u8 = 0xe0;

/// The debug information of a program.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Program<'a> {
    /// Types all modules share.
    types: Types<'a>,
    /// In file order.
    pub modules: Vec<Module<'a>>,
    /// The CODE word where the locator put the table of what the startup code
    /// copies to DATA and clears, if the program refers to it.
    pub startup_table: Option<u32>,
}

type Types<'a> = BTreeMap<Id, Type<'a>>;

/// The declarations of one compiled source file.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Module<'a> {
    pub name: &'a [u8],
    types: Types<'a>,
    /// In file order.
    pub functions: Vec<Function<'a>>,
    /// In file order.
    pub variables: Vec<Variable<'a>>,
}

/// A function at a CODE address.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Function<'a> {
    /// The C name, without the prefix of the public symbol.
    pub name: &'a [u8],
    /// Public, not `static`.
    pub public: bool,
    /// First CODE word.
    pub address: u32,
    /// One past the last CODE word.
    pub end: u32,
    pub ty: Id,
}

/// A variable with a fixed address.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Variable<'a> {
    /// The C name, without the prefix of the public symbol.
    pub name: &'a [u8],
    /// Public, not `static`.
    pub public: bool,
    /// Index in [`Module::functions`] of the function that declares a local static.
    pub function: Option<usize>,
    pub place: Place,
    /// Word address in the space of `place`.
    pub address: u32,
    pub ty: Id,
}

/// Where an object lives and how it is addressed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Place {
    pub space: Space,
    class: u16,
}

impl Place {
    const MODIFIERS: u64 = 0x7000;

    fn read(input: &mut Cursor<'_>) -> KunaResult<Self> {
        let at = input.offset;
        let class = input.num()?;
        let space = class_space(class & !Self::MODIFIERS)
            .ok_or_else(|| err(at, format_args!("unsupported debug space {class:#x}")))?;
        Ok(Self { space, class: class as u16 })
    }

    /// The location mode. Plain DATA is 2; `_adp`, `_asp`, `_bdp` and
    /// `_bsp` are 4 through 7, even on a pointer with no known address.
    pub fn mode(self) -> u8 {
        (self.class & 0xf) as u8
    }

    /// A circular buffer, `_circ`.
    pub fn circular(self) -> bool {
        self.class & 0x1000 != 0
    }

    /// A circular buffer without the alignment of `_circ`, `_circ_unaligned`.
    pub fn circular_unaligned(self) -> bool {
        self.class & 0x2000 != 0
    }

    /// Reverse-carry addressing, `_rev_carry`.
    pub fn reverse_carry(self) -> bool {
        self.class & 0x4000 != 0
    }
}

/// A type. Types refer to each other by an index that is valid only in the
/// module; resolve it with [`Program::type_at`]. References can be cyclic.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Type<'a> {
    /// The producer had no definition, as for an incomplete structure.
    Unknown,
    Void,
    Scalar(Scalar),
    Pointer { target: Id },
    /// A type as the target of a pointer into this space.
    Placed { target: Id, place: Place },
    /// No length is known for a declaration such as `extern int a[]`.
    Array { element: Id, length: Option<u32> },
    /// The type of a bit field.
    Bits { signed: bool, width: u32 },
    Struct { name: &'a [u8], size: u32, members: Vec<Member<'a>> },
    Union { name: &'a [u8], size: u32, members: Vec<Member<'a>> },
    /// `size` in words where the producer states it: it omits the usual one.
    Enum { name: &'a [u8], size: Option<u32>, values: Vec<(&'a [u8], i32)> },
    Typedef { name: &'a [u8], target: Id },
    /// Parameters in declaration order, or none without a prototype. An
    /// ellipsis is a final parameter of type void.
    Function { result: Id, parameters: Option<Vec<Id>>, interrupt: bool },
}

/// A member of a structure or a union. Sizes and offsets count DATA words.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Member<'a> {
    pub name: &'a [u8],
    pub ty: Id,
    /// Offset in words, but in bits for a structure member of type [`Type::Bits`].
    pub offset: u32,
}

/// A built-in arithmetic type.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scalar {
    Char,
    UnsignedChar,
    Short,
    UnsignedShort,
    Int,
    UnsignedInt,
    Long,
    UnsignedLong,
    Float,
    Double,
    Fract,
    LongFract,
    /// `float` in the fast format.
    FastFloat,
    /// `double` in the fast format.
    FastDouble,
    Accum,
}

/// The built-in types that the compiler refers to.
fn builtin(index: Id) -> Option<&'static Type<'static>> {
    use Scalar::*;
    Some(match index {
        0x00 => &Type::Unknown,
        0x01 => &Type::Void,
        0x02 => &Type::Scalar(Char),
        0x03 => &Type::Scalar(UnsignedChar),
        0x04 => &Type::Scalar(Short),
        0x05 => &Type::Scalar(UnsignedShort),
        0x06 => &Type::Scalar(Long),
        0x07 => &Type::Scalar(UnsignedLong),
        0x0a => &Type::Scalar(Float),
        0x0b => &Type::Scalar(Double),
        0x10 => &Type::Scalar(Int),
        0x12 => &Type::Scalar(UnsignedInt),
        0x1a => &Type::Scalar(Fract),
        0x1b => &Type::Scalar(LongFract),
        0x3e => &Type::Scalar(FastFloat),
        0x3f => &Type::Scalar(FastDouble),
        0x40 => &Type::Scalar(Accum),
        _ => return None,
    })
}

impl<'a> Program<'a> {
    /// The type `index` of a module of this program, or none if the file does
    /// not define it.
    pub fn type_at<'s>(&'s self, module: &'s Module<'a>, index: Id) -> Option<&'s Type<'a>> {
        builtin(index).or_else(|| module.types.get(&index)).or_else(|| self.types.get(&index))
    }
}

/// An open block.
#[derive(Clone, Copy)]
enum Scope {
    SharedTypes,
    ModuleTypes,
    Module,
    Function(usize),
    /// A block of statements in a function.
    Statements(usize),
}

impl Scope {
    fn function(self) -> Option<usize> {
        match self {
            Self::Function(index) | Self::Statements(index) => Some(index),
            _ => None,
        }
    }
}

/// Read the declarations of a located image. An image without debug
/// information has no modules. The TIOF form and any record whose effect is not
/// understood are errors.
pub fn read(bytes: &[u8]) -> KunaResult<Program<'_>> {
    let [version, _, _, _, debug, _, _, _] = open(bytes)?.parts;
    if read_format(version)? != Format::Ieee695 {
        return Err(err(debug.offset, "TIOF debug information does not state address spaces"));
    }
    read_debug(debug)
}

fn read_debug(mut input: Cursor<'_>) -> KunaResult<Program<'_>> {
    let mut program = Program::default();
    // The types of a module precede its block.
    let mut types: Option<Types<'_>> = None;
    let mut scopes: Vec<(Scope, usize)> = Vec::new();
    let mut name: Option<(Id, &[u8])> = None;
    let limit = input.offset + input.rem.len();
    while input.peek().is_some() {
        let at = input.offset;
        let tag = input.byte()?;
        let scope = scopes.last().copied();
        match (tag, scope) {
            (BB, _) => {
                let kind = input.num()?;
                // The length counts from the block record, its end included.
                let size = input.read_length()?;
                let end = at.checked_add(size)
                    .filter(|&end| end > input.offset && end <= scope.map_or(limit, |(_, end)| end))
                    .ok_or_else(|| err(at, "block exceeds its parent"))?;
                if scope.is_none() && matches!(kind, 5 | 10) {
                    // Source lines, and the labels and sections of a module.
                    let offset = input.offset;
                    let labels = Cursor { rem: input.take(end - offset)?, offset };
                    if kind == 10 {
                        program.startup_table = program.startup_table.or(startup_table(labels));
                    }
                    continue;
                }
                let label = input.name()?;
                name = None;
                let opened = match (kind, scope.map(|(scope, _)| scope)) {
                    (1, None) if types.is_none() => {
                        types = Some(Types::new());
                        Scope::ModuleTypes
                    }
                    (2, None) => Scope::SharedTypes,
                    (3, None) => {
                        program.modules.push(Module {
                            name: label,
                            types: types.take().unwrap_or_default(),
                            ..Module::default()
                        });
                        Scope::Module
                    }
                    (4 | 6, Some(parent @ (Scope::Module | Scope::Function(_) | Scope::Statements(_)))) => {
                        input.num()?; // frame
                        let ty = input.id()?;
                        let address = input.num()?;
                        if label.is_empty() {
                            let owner = parent.function().filter(|_| kind == 6)
                                .ok_or_else(|| err(at, "unnamed block must be a statement block inside a function"))?;
                            Scope::Statements(owner)
                        } else {
                            let functions = &mut current(&mut program, at)?.functions;
                            functions.push(Function {
                                name: label,
                                public: kind == 4,
                                address: code_address(address, at)?,
                                end: 0, // at the block end
                                ty,
                            });
                            Scope::Function(functions.len() - 1)
                        }
                    }
                    _ => return Err(err(at, format_args!("unexpected block {kind}"))),
                };
                scopes.push((opened, end));
            }
            (BE, Some((scope, end))) => {
                if matches!(scope, Scope::Function(_) | Scope::Statements(_)) {
                    // The last word, or the one before an empty function.
                    let last = input.num()?;
                    if let Scope::Function(index) = scope {
                        let function = &mut current(&mut program, at)?.functions[index];
                        function.end = last.checked_add(1)
                            .filter(|end| (function.address.into()..=Space::Code.words().into()).contains(end))
                            .ok_or_else(|| err(at, "function end outside CODE or before its start"))? as u32;
                    }
                }
                if input.offset != end {
                    return Err(err(at, format_args!("expected the block end before {end:#x}")));
                }
                scopes.pop();
                name = None;
            }
            (NN, Some(_)) => name = Some((input.id()?, input.name()?)),
            (TY, Some((scope @ (Scope::SharedTypes | Scope::ModuleTypes), _))) => {
                let index = input.id()?;
                let (id, label) = name.take().ok_or_else(|| err(at, "type without a name record"))?;
                input.expect(&[letter(b'N')])?;
                same_index(&mut input, id)?;
                let ty = read_type(&mut input, label)?;
                let types = match scope {
                    Scope::SharedTypes => &mut program.types,
                    _ => types.as_mut().ok_or_else(|| err(at, "type outside a type block"))?,
                };
                if index < 0x100 || types.insert(index, ty).is_some() {
                    return Err(err(at, format_args!("type {index:#x} is built in or defined twice")));
                }
            }
            (AT, Some((owner @ (Scope::Module | Scope::Function(_) | Scope::Statements(_)), _))) => {
                let (id, label) = name.ok_or_else(|| err(at, "attribute without a name record"))?;
                if let Some((public, place, address, ty)) = read_attribute(&mut input, id)? {
                    let function = owner.function();
                    current(&mut program, at)?.variables.push(Variable { name: label, public, function, place, address, ty });
                }
            }
            _ => return Err(err(at, format_args!("unexpected debug record {tag:#04x}"))),
        }
    }
    if !scopes.is_empty() || types.is_some() {
        return Err(err(limit, "debug information ends inside a module"));
    }
    Ok(program)
}

/// The address of `__lc_cp` in the locator's own block of labels. Other blocks,
/// and labels of another form, have none.
fn startup_table(mut input: Cursor<'_>) -> Option<u32> {
    const LABEL: u64 = 19;
    if input.name().ok()? != b"__lc_" {
        return None;
    }
    input.name().ok()?; // tool
    input.num().ok()?;
    while input.peek() == Some(NN) {
        input.byte().ok()?;
        let id = input.id().ok()?;
        let name = input.name().ok()?;
        input.expect(&[AT, letter(b'N')]).ok()?;
        same_index(&mut input, id).ok()?;
        input.num().ok()?; // type
        if input.num().ok()? != LABEL {
            return None;
        }
        let place = Place::read(&mut input).ok()?;
        input.expect(&[AS, letter(b'N')]).ok()?;
        same_index(&mut input, id).ok()?;
        let address = input.num().ok()?;
        if name == b"__lc_cp" {
            return (place.space == Space::Code && address < Space::Code.words().into()).then_some(address as u32);
        }
    }
    None
}

fn current<'p, 'a>(program: &'p mut Program<'a>, at: usize) -> KunaResult<&'p mut Module<'a>> {
    program.modules.last_mut().ok_or_else(|| err(at, "declaration outside a module"))
}

fn code_address(address: u64, at: usize) -> KunaResult<u32> {
    if address >= Space::Code.words().into() {
        return Err(err(at, format_args!("function address {address:#x} exceeds CODE")));
    }
    Ok(address as u32)
}

/// Read the attribute of name `id` with its values. Only a variable with a
/// fixed address gives a result.
fn read_attribute(input: &mut Cursor<'_>, id: Id) -> KunaResult<Option<(bool, Place, u32, Id)>> {
    const STATIC: u64 = 3;
    const GLOBAL: u64 = 8;
    /// The type of a C label. Its space is DATA, whatever its address.
    const LABEL: Id = 0x0f;
    const FUNCTION_MORE: u64 = 62;
    let at = input.offset;
    let kind = input.byte()?;
    same_index(input, id)?;
    let ty = input.id()?;
    let attribute = input.num()?;
    // What more there is about a function goes to the public symbol of the same
    // name, if there is one.
    if kind != letter(b'N') && (kind, attribute) != (letter(b'I'), FUNCTION_MORE) {
        return Err(err(at, format_args!("unexpected attribute {attribute} of variable {kind:#04x}")));
    }
    match attribute {
        STATIC | GLOBAL => {
            let place = Place::read(input)?;
            input.expect(&[AS, letter(b'N')])?;
            same_index(input, id)?;
            let address = input.num()?;
            if ty == LABEL { return Ok(None); }
            if address >= place.space.words().into() {
                return Err(err(at, format_args!("variable address {address:#x} exceeds {}", place.space.name())));
            }
            Ok(Some((attribute == GLOBAL, place, address as u32, ty)))
        }
        // An automatic or register variable, a constant, and what more there
        // is about a function, a parameter, a lifetime or a module.
        1 | 2 | 10 | 16 | FUNCTION_MORE..=64 => {
            while input.peek().is_some_and(|next| next < FIRST_RECORD) {
                input.num()?;
            }
            while input.peek() == Some(AS) {
                input.expect(&[AS, kind])?;
                same_index(input, id)?;
                input.num()?;
            }
            Ok(None)
        }
        _ => Err(err(at, format_args!("unsupported debug attribute {attribute}"))),
    }
}

fn read_u32(input: &mut Cursor<'_>) -> KunaResult<u32> {
    let at = input.offset;
    input.num()?.try_into().map_err(|_| err(at, "debug number exceeds 32 bits"))
}

fn read_type<'a>(input: &mut Cursor<'a>, name: &'a [u8]) -> KunaResult<Type<'a>> {
    let at = input.offset;
    Ok(match input.byte()? {
        b'P' => Type::Pointer { target: input.id()? },
        b'n' => {
            let qualifier = input.num()?;
            if qualifier != 3 {
                return Err(err(at, format_args!("unsupported type qualifier {qualifier}")));
            }
            Type::Placed { target: input.id()?, place: Place::read(input)? }
        }
        // The last index, -1 without a length.
        b'Z' => Type::Array { element: input.id()?, length: read_u32(input)?.checked_add(1) },
        b'g' => Type::Bits { signed: input.num()? != 0, width: read_u32(input)? },
        kind @ (b'S' | b'U') => {
            let size = read_u32(input)?;
            let mut members = Vec::new();
            while input.peek().is_some_and(|next| next < FIRST_RECORD) {
                members.push(Member { name: input.name()?, ty: input.id()?, offset: read_u32(input)? });
            }
            if kind == b'S' { Type::Struct { name, size, members } } else { Type::Union { name, size, members } }
        }
        b'N' => {
            // An unnamed first value is the size.
            let size = match input.peek() {
                Some(0) => {
                    input.byte()?;
                    Some(read_u32(input)?)
                }
                _ => None,
            };
            let mut values = Vec::new();
            while input.peek().is_some_and(|next| next < FIRST_RECORD) {
                values.push((input.name()?, read_u32(input)? as i32));
            }
            Type::Enum { name, size, values }
        }
        b'T' => Type::Typedef { name, target: input.id()? },
        b'x' => {
            let interrupt = input.num()? & 0x80 != 0;
            input.num()?; // frame
            input.num()?; // saved registers
            let result = input.id()?;
            let parameters = match read_u32(input)? {
                u32::MAX => None,
                count => Some((0..count).map(|_| input.id()).collect::<KunaResult<_>>()?),
            };
            input.num()?; // level
            Type::Function { result, parameters, interrupt }
        }
        kind => return Err(err(at, format_args!("unsupported debug type {kind:#04x}"))),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A block with its length, which counts the block record itself.
    fn block(kind: u8, name: &str, body: &[&[u8]], end: &[u8]) -> Vec<u8> {
        let body = body.concat();
        let size = 7 + 1 + name.len() + body.len() + 1 + end.len();
        let mut bytes = vec![BB, kind, 0x84];
        bytes.extend((size as u32).to_be_bytes());
        bytes.push(name.len() as u8);
        bytes.extend(name.as_bytes());
        bytes.extend(body);
        bytes.push(BE);
        bytes.extend(end);
        bytes
    }

    /// Type 0x100 + `index`.
    fn ty(index: u8, name: &str, body: &[u8]) -> Vec<u8> {
        [&[NN, 0x20, name.len() as u8], name.as_bytes(), &[TY, 0x82, 1, index, 0xce, 0x20], body].concat()
    }

    /// A static (3) or global (8) symbol with its type, space and address.
    fn symbol(name: &str, ty: &[u8], kind: u8, class: [u8; 2], address: &[u8]) -> Vec<u8> {
        [&[NN, 0x40, name.len() as u8], name.as_bytes(), &[AT, 0xce, 0x40], ty, &[kind, 0x82], &class, &[AS, 0xce, 0x40], address].concat()
    }

    fn parse(bytes: &[u8]) -> KunaResult<Program<'_>> {
        read_debug(Cursor { rem: bytes, offset: 0 })
    }

    fn failure(bytes: &[u8]) -> String {
        parse(bytes).unwrap_err().explain().to_string()
    }

    /// An image of one section without contents.
    fn image(version: &[u8], debug: &[u8]) -> Vec<u8> {
        let mut bytes = b"\xe0\x06carmel\x05a.abs\xec\x18\x01\xcc".to_vec();
        let section = b"\xe6\x01\xc1\xd3\x04text\x03\xe2\xcc\x01\x10\xe2\xd3\x01\x08";
        let parts = [version, b"", section, b"", debug, b"", b"", b"\xe1"];
        let mut offset = bytes.len() + 8 * 8;
        for (part, body) in parts.iter().enumerate() {
            bytes.extend([0xe2, 0xd7, part as u8, 0x84]);
            bytes.extend((if body.is_empty() { 0 } else { offset as u32 }).to_be_bytes());
            offset += body.len();
        }
        bytes.extend(parts.concat());
        bytes
    }

    const DATA: [u8; 2] = [1, 0x02];
    const CODE: [u8; 2] = [1, 0x81];

    #[test]
    fn separates_functions_variables_and_labels() {
        let bytes = [
            block(1, "m", &[&ty(1, "f", b"x\x00\x00\x00\x10\x00\x00"), &ty(2, "", b"Z\x10\x82\x01\x03")], &[]),
            block(3, "m", &[
                &symbol("table", &[0x82, 1, 2], 8, DATA, &[0x82, 0x30, 0x10]),
                &symbol("coef", &[0x82, 1, 2], 3, CODE, &[0x82, 0x30, 0x10]),
                &block(4, "f", &[
                    &[0, 0x82, 1, 1, 0x20],
                    // More about the function, then a register variable and one of its lifetimes.
                    b"\xf0\x41\x01f\xf1\xce\x41\x00\x3e\x47\x03\xe2\xce\x41\x00\xe2\xce\x41\x00\xe2\xce\x41\x00",
                    b"\xf0\x42\x01i\xf1\xce\x42\x10\x01\x84\xff\xff\xff\xff",
                    b"\xf0\x42\x01i\xf1\xce\x42\x00\x3f\x46\x04\xe2\xce\x42\x22\xe2\xce\x42\x02\xe2\xce\x42\x0a\xe2\xce\x42\x00",
                    &symbol("again", &[0x0f], 3, DATA, &[0x22]),
                    &block(6, "", &[
                        &[0, 0, 0x21],
                        &block(6, "", &[&[0, 0, 0x22], &symbol("count", &[0x10], 3, DATA, &[0x40])], &[0x23]),
                        &symbol("outer", &[0x10], 3, DATA, &[0x42]),
                    ], &[0x28]),
                ], &[0x2f]),
                &block(6, "g", &[
                    &[0, 0x82, 1, 1, 0x30],
                    // The same for a public symbol with the C name.
                    b"\xf0\x21\x01g\xf1\xc9\x21\x82\x01\x01\x3e\x47\x01\xe2\xc9\x21\x00",
                ], &[0x30]),
                &symbol("last", &[0x06], 8, [0x11, 0x02], &[0x41]),
            ], &[]),
            // Lines and assembler labels are skipped whole.
            block(5, "m.c", &[b"\xff"], &[]),
            block(10, "m", &[b"\0\0", &symbol("_f", &[0], 0x13, CODE, &[0x20])], &[]),
        ].concat();
        let program = parse(&bytes).unwrap();
        let [module] = &program.modules[..] else { panic!("{program:?}") };
        let functions: Vec<_> = module.functions.iter().map(|f| (f.name, f.public, f.address, f.end)).collect();
        assert_eq!(functions, [(&b"f"[..], true, 0x20, 0x30), (b"g", false, 0x30, 0x31)]);
        let variables: Vec<_> = module.variables.iter()
            .map(|v| (v.name, v.public, v.function, v.place.space, v.address)).collect();
        assert_eq!(variables, [
            (&b"table"[..], true, None, Space::Data, 0x3010),
            (b"coef", false, None, Space::Code, 0x3010),
            (b"count", false, Some(0), Space::Data, 0x40),
            (b"outer", false, Some(0), Space::Data, 0x42),
            (b"last", true, None, Space::Data, 0x41),
        ]);
        assert!(module.variables[4].place.circular() && !module.variables[0].place.circular());
        assert_eq!(program.type_at(module, module.variables[0].ty), Some(&Type::Array { element: 0x10, length: Some(0x104) }));
        assert_eq!(program.type_at(module, module.functions[0].ty),
            Some(&Type::Function { result: 0x10, parameters: Some(vec![]), interrupt: false }));
    }

    #[test]
    fn finds_the_startup_table_among_the_locator_labels() {
        let labels = |module: &str, class| block(10, module, &[
            b"\0\0", &symbol("__lc_bs", &[0], 0x13, DATA, &[0x7f]), &symbol("__lc_cp", &[0], 0x13, class, &[0x82, 5, 0x4a]),
        ], &[]);
        assert_eq!(parse(&labels("__lc_", CODE)).unwrap().startup_table, Some(0x54a));
        // A label of the program itself, or one the startup code cannot read.
        assert_eq!(parse(&labels("m", CODE)).unwrap().startup_table, None);
        assert_eq!(parse(&labels("__lc_", DATA)).unwrap().startup_table, None);
    }

    #[test]
    fn distinguishes_pointer_banks_and_address_modifiers() {
        for (class, space) in [(2, Space::Data), (4, Space::Data), (5, Space::Data), (6, Space::Data),
                               (7, Space::Data), (8, Space::Ext), (9, Space::Io)] {
            let types = ty(1, "", &[b'n', 3, 2, 0x82, 0x61, class]);
            let bytes = [block(1, "m", &[&types], &[]), block(3, "m", &[], &[])].concat();
            let program = parse(&bytes).unwrap();
            let Some(Type::Placed { place, .. }) = program.type_at(&program.modules[0], 0x101) else { panic!() };
            assert_eq!((place.space, place.mode()), (space, class));
            assert!(place.circular_unaligned() && place.reverse_carry() && !place.circular());
        }
    }

    #[test]
    fn reads_each_type_form() {
        let types = [
            ty(1, "", b"n\x03\x82\x01\x03\x82\x01\x02"),
            ty(2, "", b"P\x82\x01\x01"),
            ty(3, "node", b"S\x04\x02id\x10\x00\x04next\x82\x01\x02\x01\x04flag\x82\x01\x04\x23"),
            ty(4, "", b"g\x01\x05"),
            ty(5, "either", b"U\x02\x01l\x06\x00\x01c\x02\x00"),
            ty(6, "color", b"N\x03RED\x00\x04BLUE\x84\xff\xff\xff\xfe"),
            ty(7, "small", b"N\x00\x02\x01A\x07"),
            ty(8, "NODE", b"T\x82\x01\x03"),
            ty(9, "", b"Z\x10\x84\xff\xff\xff\xff"),
            ty(10, "v", b"x\x00\x00\x00\x01\x03\x10\x82\x01\x02\x01\x00"),
            ty(11, "k", b"x\x00\x00\x00\x10\x84\xff\xff\xff\xff\x00"),
            ty(12, "isr", b"x\x81\x80\x00\x00\x01\x00\x00"),
        ].concat();
        let bytes = [block(1, "m", &[&types], &[]), block(3, "m", &[], &[])].concat();
        let program = parse(&bytes).unwrap();
        let module = &program.modules[0];
        let at = |index: Id| program.type_at(module, 0x100 + index).unwrap();
        let data = Place { space: Space::Data, class: 0x102 };
        assert_eq!(at(1), &Type::Placed { target: 0x103, place: data });
        assert_eq!(at(2), &Type::Pointer { target: 0x101 });
        assert_eq!(at(3), &Type::Struct { name: b"node", size: 4, members: vec![
            Member { name: b"id", ty: 0x10, offset: 0 },
            Member { name: b"next", ty: 0x102, offset: 1 },
            Member { name: b"flag", ty: 0x104, offset: 35 },
        ] });
        assert_eq!(at(4), &Type::Bits { signed: true, width: 5 });
        assert_eq!(at(5), &Type::Union { name: b"either", size: 2, members: vec![
            Member { name: b"l", ty: 6, offset: 0 },
            Member { name: b"c", ty: 2, offset: 0 },
        ] });
        assert_eq!(at(6), &Type::Enum { name: b"color", size: None, values: vec![(b"RED", 0), (b"BLUE", -2)] });
        assert_eq!(at(7), &Type::Enum { name: b"small", size: Some(2), values: vec![(b"A", 7)] });
        assert_eq!(at(8), &Type::Typedef { name: b"NODE", target: 0x103 });
        assert_eq!(at(9), &Type::Array { element: 0x10, length: None });
        assert_eq!(at(10), &Type::Function { result: 1, parameters: Some(vec![0x10, 0x102, 1]), interrupt: false });
        assert_eq!(at(11), &Type::Function { result: 0x10, parameters: None, interrupt: false });
        assert_eq!(at(12), &Type::Function { result: 1, parameters: Some(vec![]), interrupt: true });
        assert_eq!(program.type_at(module, 0x40), Some(&Type::Scalar(Scalar::Accum)));
        assert_eq!(program.type_at(module, 0x1ff), None);
    }

    #[test]
    fn scopes_type_indices_to_their_module() {
        let bytes = [
            block(2, "", &[&ty(1, "", b"Z\x10\x01"), &ty(2, "", b"Z\x10\x02")], &[]),
            block(1, "a", &[&ty(1, "", b"P\x02")], &[]),
            block(3, "a", &[], &[]),
            block(3, "b", &[], &[]),
        ].concat();
        let program = parse(&bytes).unwrap();
        let [a, b] = &program.modules[..] else { panic!("{program:?}") };
        assert_eq!(program.type_at(a, 0x101), Some(&Type::Pointer { target: 2 }));
        assert_eq!(program.type_at(b, 0x101), Some(&Type::Array { element: 0x10, length: Some(2) }));
        assert_eq!(program.type_at(a, 0x102), program.type_at(b, 0x102));
    }

    #[test]
    fn rejects_blocks_and_records_it_cannot_place() {
        let function = |end: &[u8]| block(3, "m", &[&block(4, "f", &[&[0, 1, 0x20]], end)], &[]);
        assert_eq!(parse(&function(&[0x1f])).unwrap().modules[0].functions[0].end, 0x20);
        assert!(failure(&function(&[0x1e])).contains("before its start"));
        assert!(failure(&function(&[0x84, 1, 0, 0, 0])).contains("outside CODE"));
        let far = symbol("v", &[0x10], 8, DATA, &[0x83, 1, 0, 0]);
        assert!(failure(&block(3, "m", &[&far], &[])).contains("exceeds DATA"));
        let constant = symbol("v", &[0x10], 8, [0, 0], &[1]);
        assert!(failure(&block(3, "m", &[&constant], &[])).contains("unsupported debug space"));
        assert!(failure(&block(3, "m", &[b"\xe2\xce\x01\x01"], &[])).contains("unexpected debug record"));
        assert!(failure(&block(1, "m", &[&ty(1, "", b"Q\x10")], &[])).contains("unsupported debug type"));

        for kind in [4, 6] {
            let orphan = block(kind, "", &[&[0, 0, 0x20]], &[0x21]);
            assert!(failure(&block(3, "m", &[&orphan], &[])).contains("unnamed block"));
        }
        let mut long = function(&[0x20]);
        long[6] += 1;
        assert!(failure(&long).contains("block exceeds"));
        let mut inner = function(&[0x20]);
        inner[9 + 6] -= 1;
        assert!(failure(&inner).contains("expected the block end"));
        let whole = function(&[0x20]);
        for size in 1..whole.len() {
            assert!(parse(&whole[..size]).is_err(), "{size}");
        }
    }

    #[test]
    fn leaves_the_image_reader_independent() {
        let ieee = b"\xf0\x20\x00\xf1\xce\x20\x00\x26\x01";
        let module = block(3, "m", &[&symbol("v", &[0x10], 8, DATA, &[5])], &[]);
        assert_eq!(read(&image(ieee, &module)).unwrap().modules[0].variables[0].address, 5);
        assert_eq!(read(&image(ieee, b"")).unwrap(), Program::default());
        let error = read(&image(b"\xea\x26\x17Object format: Absolute", &module)).unwrap_err();
        assert!(error.explain().contains("TIOF"));

        let broken = image(ieee, b"\xff");
        assert!(read(&broken).is_err());
        assert_eq!(super::super::read(&broken).unwrap(), super::super::read(&image(ieee, b"")).unwrap());
    }
}

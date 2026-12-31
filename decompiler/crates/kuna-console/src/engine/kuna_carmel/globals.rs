//! The functions and DATA objects a located image declares, as C names and types.
//!
//! Only the producer's own declarations count: a public label states neither a
//! type nor a size. An object is left to its label when its type or extent is
//! unknown, or when another declaration claims some of its words.
//!
//! The compiler's `char`, `short` and `int` are one DATA word. `_fract`,
//! `_accum` and the fast floating formats have no C type of their meaning here,
//! so they keep their width as unknown bytes; circular and reverse-carry
//! pointers, whose extra words are not an address, do too.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;

use kuna_analysis::loader::carmel_image::debug::{Member, Place, Program, Scalar, Type};
use kuna_analysis::loader::carmel_image::Space;
use kuna_analysis::loader::ieee695::Id;
use kuna_base::address::Address;
use kuna_base::types::{int4, uint4};
use kuna_decomp::dtype::{flags, type_metatype, Datatype, TypeBitField, TypeFactory, TypeField};
use kuna_decomp::fspec::PrototypePieces;

use crate::kuna_hightarget::C_KEYWORDS;
use crate::kuna_projectfunctionnames::identifier as plain_identifier;

const DATA_WORDS: u32 = 1 << 16;
const WORD: int4 = 2;
const WORD_BITS: u32 = 16;
/// Steps through arrays, typedefs and pointers, and records inside records.
const MAX_DEPTH: u32 = 64;
/// Records and enumerations. Installing one searches all of them.
const MAX_NAMED: usize = 4096;
/// Steps that relate the declarations, besides one for each byte of the file.
const BASE_WORK: usize = 1 << 20;
/// Bytes of a name compared in one step.
const NAME_STEP: usize = 16;
/// Bytes kept of a name, which the file does not bound. Names that become equal
/// are kept apart like any others.
const MAX_NAME: usize = 256;

/// A type of one module. The index means nothing in another one, and modules
/// can share a name, so the module is its place in the file.
type Key = (usize, Id);

#[derive(Default)]
pub(super) struct Declarations {
    pub functions: Vec<Function>,
    pub objects: Vec<Object>,
}

pub(super) struct Function {
    pub name: String,
    pub offset: u64,
    pub prototype: Option<PrototypePieces>,
}

pub(super) struct Object {
    pub name: String,
    /// First DATA word.
    pub word: u32,
    pub ty: Rc<Datatype>,
    pub place: Place,
}

struct Found {
    module: usize,
    variable: usize,
    words: Option<u32>,
}

/// Code and data share C names, types and a work bound. Leave an image with
/// too many references to compare to its public labels.
pub(super) fn declarations(
    prog: &super::ConsoleProgram,
    program: &Program<'_>,
    file_size: usize,
    labels: &BTreeMap<String, Vec<Address>>,
) -> Option<Declarations> {
    let arch = prog.arch();
    let types = arch.types();
    let word_size = arch.data_org().1;
    let mut graph = Graph {
        program, work: BASE_WORK.saturating_add(file_size), equal: BTreeSet::new(),
        named: Vec::new(), named_at: BTreeMap::new(), by_name: BTreeMap::new(),
    };
    let mut found = Vec::new();
    let mut first = BTreeMap::new();
    let mut uses = BTreeMap::<String, u32>::new();
    for (module, declarations) in program.modules.iter().enumerate() {
        for (variable, v) in declarations.variables.iter().enumerate() {
            if v.place.space != Space::Data {
                continue;
            }
            let key = (module, v.ty);
            graph.spend(1 + v.name.len() / NAME_STEP + graph.chain(key));
            if graph.work == 0 {
                return None;
            }
            match first.entry((v.address, v.public, v.name)) {
                // Stated again, as for a module linked twice.
                Entry::Occupied(earlier) if graph.same(*earlier.get(), key) => continue,
                Entry::Occupied(_) => {}
                Entry::Vacant(place) => {
                    place.insert(key);
                }
            }
            let words = graph.words(key).filter(|&words| words <= DATA_WORDS - v.address);
            *uses.entry(identifier(v.name)).or_default() += 1;
            found.push(Found { module, variable, words });
        }
    }
    let at = |f: &Found| &program.modules[f.module].variables[f.variable];

    // Count the words two declarations claim before each word. One of unknown
    // extent still has its first word.
    let span = |f: &Found| (at(f).address as usize, (at(f).address + f.words.unwrap_or(1)) as usize);
    let mut shared = vec![0i32; found.iter().map(|f| span(f).1).max().unwrap_or_default() + 1];
    for f in &found {
        let (start, end) = span(f);
        shared[start] += 1;
        shared[end] -= 1;
    }
    let (mut claims, mut before) = (0, 0);
    for word in &mut shared {
        claims += std::mem::replace(word, before);
        before += i32::from(claims > 1);
    }
    found.retain(|f| {
        let (start, end) = span(f);
        f.words.is_some() && shared[start] == shared[end]
    });

    found.sort_by_key(|f| (!at(f).public, at(f).address));
    graph.survey(found.iter().map(|f| (f.module, at(f).ty)).collect());
    if graph.work == 0 {
        return None;
    }
    let object_types = graph.named.len();

    // A function block names an entry, even without a usable signature.
    // Overlay records can describe the same address more than once.
    let mut entries = BTreeMap::new();
    for (module, declarations) in program.modules.iter().enumerate() {
        for f in &declarations.functions {
            let offset = u64::from(f.address) * Space::Code.word_bytes() as u64;
            if f.address == f.end || super::DEFINITIONS.contains(&f.address) || !prog.vma_bytes_mapped(offset) {
                continue;
            }
            let key = (module, f.ty);
            graph.spend(1 + f.name.len() / NAME_STEP);
            let (block, signature) = entries.entry(offset).or_insert((f, Some(key)));
            if f.public && !block.public {
                *block = f;
            }
            if signature.is_some_and(|prior| prior != key && !graph.same(prior, key)) {
                *signature = None;
            }
        }
    }

    // Charge the list at every use, but follow and build its types only once.
    // A pointer to code in DATA does not itself require a prototype.
    let mut seen = BTreeSet::new();
    let mut roots = Vec::new();
    for (_, signature) in entries.values_mut() {
        if graph.work == 0 {
            break;
        }
        let Some(key) = signature.take() else { continue };
        graph.spend(graph.chain(key));
        let Some((key, _)) = graph.strip(key, 0) else { continue };
        let Some((result, params)) = graph.fixed(key) else { continue };
        *signature = Some(key);
        graph.spend(1 + params.len());
        if seen.insert(key) {
            for ty in std::iter::once(result).chain(params.iter().copied()) {
                graph.spend(graph.chain((key.0, ty)));
                roots.push((key.0, ty));
            }
        }
    }
    graph.survey(roots);
    // Excessive signatures must not cost us the entries or the DATA types.
    if graph.work == 0 {
        graph.named.truncate(object_types);
        graph.named_at.retain(|_, place| *place < object_types);
    }

    // Functions and objects take their names before the types do.
    let macros = kuna_decomp::kuna_callprototypes::header_macros(arch);
    let used = arch.pipeline_register_names().cloned().collect();
    let mut names = Names { types, macros, used, next: BTreeMap::new() };
    for (offset, labels) in &prog.loader_aliases {
        let own = entries.get(offset).map(|(f, _)| identifier(f.name));
        names.used.extend(labels.iter().filter(|label| Some(*label) != own.as_ref()).cloned());
    }
    // A lower-address static must not displace a public definition of
    // the same name. Both kinds of definition share the C namespace.
    let mut named = Vec::with_capacity(found.len());
    let mut functions = Vec::with_capacity(entries.len());
    for public in [true, false] {
        for (&offset, &(f, ty)) in entries.iter().filter(|(_, (f, _))| f.public == public) {
            let name = names.claim(identifier(f.name), Some(f.address), |name| labels.contains_key(name));
            functions.push((offset, name, ty));
        }
        for f in found.iter().filter(|f| at(f).public == public) {
            let (v, module) = (at(f), &program.modules[f.module]);
            let here = |addr: &Address| {
                addr.get_space().is_some_and(|space| space.get_name() == Space::Data.name())
                    && addr.get_offset() == u64::from(v.address) * WORD as u64
            };
            let other = |name: &str| labels.get(name).is_some_and(|places| !matches!(&places[..], [one] if here(one)));
            let mut name = identifier(v.name);
            if !v.public && (uses[&name] > 1 || other(&name) || !names.free(&name)) {
                let owner = v.function.map_or(module.name, |function| module.functions[function].name);
                name = format!("{}_{name}", identifier(owner));
            }
            named.push(names.claim(name, Some(v.address), other));
        }
    }
    names.used.extend(labels.keys().cloned());

    let mut builder = Builder { graph, names, word_size };
    builder.install();
    let objects = found.iter().zip(named).filter_map(|(f, name)| {
        let ty = builder.build((f.module, at(f).ty), 0)?;
        (Some(ty.get_size()) == f.words.map(|words| words as int4 * WORD))
            .then(|| Object { name, word: at(f).address, ty, place: at(f).place })
    }).collect();
    let mut built = BTreeMap::new();
    let mut code: Vec<Function> = Vec::with_capacity(functions.len());
    for (offset, name, ty) in functions {
        let prototype = ty.filter(|_| builder.graph.work != 0).and_then(|key| {
            let first = *built.entry(key).or_insert(code.len());
            if first == code.len() { builder.signature(key) } else { code[first].prototype.clone() }
        });
        code.push(Function { name, offset, prototype });
    }
    Some(Declarations { functions: code, objects })
}

/// A C identifier with the first letters of `raw`.
fn identifier(raw: &[u8]) -> String {
    let raw = &raw[..raw.len().min(MAX_NAME)];
    let mut name = String::with_capacity(raw.len() + 1);
    if raw.first().is_none_or(u8::is_ascii_digit) {
        name.push('_');
    }
    name.extend(raw.iter().map(|&b| if b.is_ascii_alphanumeric() { b as char } else { '_' }));
    name
}

/// Objects, types and enumerators share one name space in the exported C.
struct Names<'t> {
    types: &'t dyn TypeFactory,
    macros: BTreeSet<String>,
    used: BTreeSet<String>,
    /// The number to try next for a name that is taken.
    next: BTreeMap<String, u32>,
}

impl Names<'_> {
    /// A keyword or macro cannot name anything, a member included.
    fn is_word(&self, name: &str) -> bool {
        C_KEYWORDS.contains(&name) || !plain_identifier(name) || self.macros.contains(name)
    }

    fn free(&self, name: &str) -> bool {
        let unknown = name.strip_prefix("undefined").is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()));
        !unknown && !self.is_word(name) && !self.used.contains(name)
            && matches!(self.types.find_by_name(name), Ok(None))
    }

    /// Take `base`, or a variant with the address or a number.
    fn claim(&mut self, base: String, word: Option<u32>, other: impl Fn(&str) -> bool) -> String {
        let stem = match word {
            Some(word) => format!("{base}_{word:x}"),
            None => base.clone(),
        };
        let mut name = base;
        while other(&name) || !self.free(&name) {
            let count = self.next.entry(stem.clone()).or_insert(u32::from(word.is_none()));
            name = if *count == 0 { stem.clone() } else { format!("{stem}_{count}") };
            *count += 1;
        }
        self.used.insert(name.clone());
        name
    }
}

/// A record or a named enumeration, once for all its like declarations.
struct Named {
    key: Key,
    /// The declared name, not yet unique.
    base: String,
    /// None if it could not be declared.
    ty: Option<Rc<Datatype>>,
    /// Its layout or its constants are known.
    done: bool,
    /// Records nested in it by value.
    level: u32,
}

/// The declarations and what relates them, without the type factory.
struct Graph<'p> {
    program: &'p Program<'p>,
    /// Steps left; the result is not to be used at 0.
    work: usize,
    /// Pairs already known to be the same type.
    equal: BTreeSet<(Key, Key)>,
    named: Vec<Named>,
    named_at: BTreeMap<Key, usize>,
    by_name: BTreeMap<String, Vec<usize>>,
}

impl<'p> Graph<'p> {
    fn at(&self, (module, index): Key) -> Option<&'p Type<'p>> {
        self.program.type_at(&self.program.modules[module], index)
    }

    fn spend(&mut self, steps: usize) {
        self.work = self.work.saturating_sub(steps);
    }

    fn members(&self, key: Key) -> &'p [Member<'p>] {
        match self.at(key) {
            Some(Type::Struct { members, .. } | Type::Union { members, .. }) => members,
            _ => &[],
        }
    }

    /// Find the records and enumerations that `keys` reach, in that order.
    fn survey(&mut self, keys: Vec<Key>) {
        let mut queue: VecDeque<(Key, Option<&'p [u8]>)> = keys.into_iter().map(|key| (key, None)).collect();
        let mut seen = BTreeSet::new();
        while let Some((key, alias)) = queue.pop_front() {
            if self.work == 0 {
                return;
            }
            if self.named_at.contains_key(&key) || !seen.insert(key) {
                continue;
            }
            self.spend(1);
            match self.at(key) {
                Some(&(Type::Pointer { target } | Type::Placed { target, .. } | Type::Array { element: target, .. })) => {
                    queue.push_back(((key.0, target), None));
                }
                // The typedef next to an unnamed type names it.
                Some(&Type::Typedef { name, target }) => queue.push_back(((key.0, target), Some(name))),
                Some(Type::Struct { name, .. }) => {
                    let base = declared_name(name, alias).unwrap_or_else(|| "anon_struct".to_string());
                    if self.classify(key, base) {
                        self.follow(key, &mut queue);
                    }
                }
                Some(Type::Union { name, .. }) => {
                    let base = declared_name(name, alias).unwrap_or_else(|| "anon_union".to_string());
                    if self.classify(key, base) {
                        self.follow(key, &mut queue);
                    }
                }
                Some(Type::Enum { name, .. }) => {
                    if let Some(base) = declared_name(name, alias) {
                        self.classify(key, base);
                    }
                }
                _ => {}
            }
        }
    }

    fn follow(&mut self, key: Key, queue: &mut VecDeque<(Key, Option<&'p [u8]>)>) {
        for member in self.members(key) {
            let member = (key.0, member.ty);
            self.spend(1 + self.chain(member));
            if self.work == 0 {
                return;
            }
            queue.push_back((member, None));
        }
    }

    /// Steps from a type to what it is made of. Building an object or a member
    /// takes them every time.
    fn chain(&self, (module, mut index): Key) -> usize {
        for steps in 0..=MAX_DEPTH {
            match self.at((module, index)) {
                Some(&(Type::Typedef { target, .. } | Type::Array { element: target, .. }
                    | Type::Pointer { target } | Type::Placed { target, .. })) => index = target,
                _ => return steps as usize,
            }
        }
        MAX_DEPTH as usize
    }

    /// Relate `key` to a like declaration of the same name, in any module, or
    /// take it as a new one. True if new.
    fn classify(&mut self, key: Key, base: String) -> bool {
        let namesakes = self.by_name.remove(&base).unwrap_or_default();
        let like = namesakes.iter().copied().find(|&n| self.same(self.named[n].key, key));
        let place = like.unwrap_or(self.named.len());
        self.named_at.insert(key, place);
        if like.is_none() {
            if place == MAX_NAMED {
                self.work = 0;
            }
            self.named.push(Named { key, base: base.clone(), ty: None, done: false, level: 0 });
        }
        let namesakes = self.by_name.entry(base).or_insert(namesakes);
        if like.is_none() {
            namesakes.push(place);
        }
        like.is_none()
    }

    /// The record an object of this type is or has as its elements.
    fn held(&self, (module, mut index): Key) -> Option<usize> {
        for _ in 0..=MAX_DEPTH {
            match *self.at((module, index))? {
                Type::Typedef { target, .. } | Type::Array { element: target, .. } => index = target,
                Type::Struct { .. } | Type::Union { .. } => return self.named_at.get(&(module, index)).copied(),
                _ => return None,
            }
        }
        None
    }

    /// Every record after those it holds. One that holds itself comes before
    /// some record it holds.
    fn order(&self) -> Vec<usize> {
        let mut reached = vec![false; self.named.len()];
        let mut order = Vec::with_capacity(self.named.len());
        for root in 0..self.named.len() {
            if std::mem::replace(&mut reached[root], true) {
                continue;
            }
            let mut open = vec![(root, 0)];
            while let Some((record, next)) = open.last_mut() {
                let (record, key) = (*record, self.named[*record].key);
                let Some(member) = self.members(key).get(*next) else {
                    order.push(record);
                    open.pop();
                    continue;
                };
                *next += 1;
                let held = self.held((key.0, member.ty));
                if let Some(held) = held.filter(|&held| !std::mem::replace(&mut reached[held], true)) {
                    open.push((held, 0));
                }
            }
        }
        order
    }

    /// A pointer must not restart the depth allowance for typedefs.
    fn strip(&self, (module, mut index): Key, depth: u32) -> Option<(Key, u32)> {
        for level in depth..=MAX_DEPTH {
            let Some(&Type::Typedef { target, .. }) = self.at((module, index)) else {
                return Some(((module, index), level));
            };
            index = target;
        }
        None
    }

    /// The producer stops at 50. A list that long can lack its first parameters.
    fn fixed(&self, key: Key) -> Option<(Id, &'p [Id])> {
        let Type::Function { result, parameters: Some(parameters), interrupt: false } = self.at(key)? else {
            return None;
        };
        (parameters.len() < 50).then_some((*result, parameters))
    }

    /// The extent of an object of this type in DATA words.
    fn words(&self, (module, mut index): Key) -> Option<u32> {
        let mut count = 1u32;
        for _ in 0..=MAX_DEPTH {
            let unit = match *self.at((module, index))? {
                Type::Typedef { target, .. } => {
                    index = target;
                    continue;
                }
                Type::Array { element, length } => {
                    count = count.checked_mul(length?).filter(|count| (1..=DATA_WORDS).contains(count))?;
                    index = element;
                    continue;
                }
                Type::Scalar(scalar) => scalar_words(scalar),
                Type::Pointer { target } => match *self.at((module, target))? {
                    Type::Placed { place, .. } => pointer_words(place)?,
                    _ => return None,
                },
                Type::Struct { size, .. } | Type::Union { size, .. } => size,
                Type::Enum { size, .. } => size.unwrap_or(1),
                Type::Unknown | Type::Void | Type::Placed { .. } | Type::Bits { .. } | Type::Function { .. } => {
                    return None;
                }
            };
            return count.checked_mul(unit).filter(|words| (1..=DATA_WORDS).contains(words));
        }
        None
    }

    fn same_name(&mut self, a: &[u8], b: &[u8]) -> bool {
        self.spend(1 + a.len() / NAME_STEP);
        self.work > 0 && a == b
    }

    /// Whether two types are declared alike throughout. References can be
    /// cyclic: a pair is the same unless something it reaches differs. Two
    /// references without a definition are alike: both build as `void`, and the
    /// producer kept no name to tell them apart. A pointer's space and address
    /// modifiers count; the producer does not write `const` or `volatile`.
    /// False when there is no work left: whatever has no fixed size is paid for
    /// before it is compared.
    fn same(&mut self, a: Key, b: Key) -> bool {
        let mut seen = BTreeSet::new();
        let mut work = vec![(a, b)];
        while let Some((a, b)) = work.pop() {
            self.spend(1);
            if self.work == 0 {
                return false;
            }
            if a == b || self.equal.contains(&(a, b)) || !seen.insert((a, b)) {
                continue;
            }
            let mut also = |x: Id, y: Id| work.push(((a.0, x), (b.0, y)));
            let alike = match (self.at(a), self.at(b)) {
                (None, None) => true,
                (Some(x), Some(y)) => match (x, y) {
                    (Type::Pointer { target: x }, Type::Pointer { target: y }) => {
                        also(*x, *y);
                        true
                    }
                    (Type::Placed { target: x, place: p }, Type::Placed { target: y, place: q }) => {
                        also(*x, *y);
                        p == q
                    }
                    (Type::Array { element: x, length: m }, Type::Array { element: y, length: n }) => {
                        also(*x, *y);
                        m == n
                    }
                    (Type::Typedef { name: m, target: x }, Type::Typedef { name: n, target: y }) => {
                        also(*x, *y);
                        self.same_name(m, n)
                    }
                    (Type::Struct { name: m, size: s, members: x }, Type::Struct { name: n, size: t, members: y })
                    | (Type::Union { name: m, size: s, members: x }, Type::Union { name: n, size: t, members: y }) => {
                        s == t && x.len() == y.len() && self.same_name(m, n)
                            && x.iter().zip(y).all(|(x, y)| {
                                also(x.ty, y.ty);
                                x.offset == y.offset && self.same_name(x.name, y.name)
                            })
                    }
                    (Type::Enum { name: m, size: s, values: x }, Type::Enum { name: n, size: t, values: y }) => {
                        s == t && x.len() == y.len() && self.same_name(m, n)
                            && x.iter().zip(y).all(|(x, y)| x.1 == y.1 && self.same_name(x.0, y.0))
                    }
                    (
                        Type::Function { result: x, parameters: m, interrupt: s },
                        Type::Function { result: y, parameters: n, interrupt: t },
                    ) => {
                        also(*x, *y);
                        let (p, q) = (m.as_deref().unwrap_or_default(), n.as_deref().unwrap_or_default());
                        s == t && m.is_some() == n.is_some() && p.len() == q.len()
                            && p.iter().zip(q).all(|(&x, &y)| {
                                also(x, y);
                                self.spend(1);
                                self.work > 0
                            })
                    }
                    // The rest have a fixed size.
                    _ => x == y,
                },
                _ => false,
            };
            if !alike {
                return false;
            }
        }
        self.equal.extend(seen);
        true
    }
}

fn scalar_words(scalar: Scalar) -> u32 {
    use Scalar::*;
    match scalar {
        Char | UnsignedChar | Short | UnsignedShort | Int | UnsignedInt | Fract => 1,
        Long | UnsignedLong | Float | LongFract | FastFloat => 2,
        FastDouble | Accum => 3,
        Double => 4,
    }
}

/// The width of a pointer into `place`. The compiler has no pointer to EXT or IO.
fn pointer_words(place: Place) -> Option<u32> {
    match place.space {
        Space::Code => Some(2),
        Space::Data if place.circular() => Some(2),
        Space::Data if place.circular_unaligned() => Some(3),
        Space::Data if place.reverse_carry() => Some(2),
        Space::Data => Some(1),
        Space::Ext | Space::Io => None,
    }
}

struct Builder<'p, 't> {
    graph: Graph<'p>,
    names: Names<'t>,
    word_size: uint4,
}

impl<'p> Builder<'p, '_> {
    fn base(&self, size: int4, meta: type_metatype) -> Option<Rc<Datatype>> {
        self.names.types.get_base_no_char(size, meta).ok()
    }

    /// Add the records and enumerations: every record by name first, for the
    /// pointers between them, then each layout after those it holds.
    fn install(&mut self) {
        for place in 0..self.graph.named.len() {
            let (key, base) = (self.graph.named[place].key, self.graph.named[place].base.clone());
            let ty = match self.graph.at(key) {
                Some(Type::Enum { size, values, .. }) => {
                    self.graph.named[place].done = true;
                    integer_size(*size).and_then(|size| {
                        self.enumeration(base, size, values).or_else(|| self.base(size, type_metatype::TYPE_INT))
                    })
                }
                declared => {
                    let name = self.names.claim(base, None, |_| false);
                    self.names.types.kuna_declare_record(&name, matches!(declared, Some(Type::Union { .. }))).ok()
                }
            };
            self.graph.named[place].ty = ty;
        }
        for place in self.graph.order() {
            if !self.graph.named[place].done {
                if let Some((ty, level)) = self.layout(place) {
                    let named = &mut self.graph.named[place];
                    (named.ty, named.level, named.done) = (Some(ty), level, true);
                }
            }
        }
    }

    fn named(&self, key: Key) -> Option<&Named> {
        self.graph.named_at.get(&key).map(|&place| &self.graph.named[place])
    }

    /// Only a fixed list of ordinary ABI values.
    fn signature(&self, key: Key) -> Option<PrototypePieces> {
        use type_metatype::{TYPE_FLOAT, TYPE_INT, TYPE_PTR, TYPE_UINT};
        let (result, parameters) = self.graph.fixed(key)?;
        let scalar = |ty| {
            let value = self.build((key.0, ty), 0)?;
            matches!(value.get_metatype(), TYPE_INT | TYPE_UINT | TYPE_FLOAT | TYPE_PTR).then_some(value)
        };
        let (output, _) = self.graph.strip((key.0, result), 0)?;
        let result = match self.graph.at(output)? {
            Type::Void => self.names.types.get_type_void().ok()?,
            _ => scalar(result)?,
        };
        let intypes = parameters.iter().copied().map(scalar).collect::<Option<Vec<_>>>()?;
        Some(PrototypePieces {
            outtype: Some(result), innames: vec![String::new(); intypes.len()], intypes,
            first_var_arg_slot: -1, ..Default::default()
        })
    }

    /// The type of an object or member.
    fn build(&self, key: Key, depth: u32) -> Option<Rc<Datatype>> {
        use type_metatype::{TYPE_FLOAT, TYPE_INT, TYPE_UINT, TYPE_UNKNOWN};
        if depth > MAX_DEPTH {
            return None;
        }
        let types = self.names.types;
        match self.graph.at(key)? {
            &Type::Scalar(scalar) => {
                let size = scalar_words(scalar) as int4 * WORD;
                match scalar {
                    Scalar::Char => types.get_type_char(size).ok(),
                    Scalar::Short | Scalar::Int | Scalar::Long => self.base(size, TYPE_INT),
                    Scalar::UnsignedChar | Scalar::UnsignedShort | Scalar::UnsignedInt | Scalar::UnsignedLong => {
                        self.base(size, TYPE_UINT)
                    }
                    Scalar::Float | Scalar::Double => self.base(size, TYPE_FLOAT),
                    Scalar::Fract | Scalar::LongFract | Scalar::FastFloat | Scalar::FastDouble | Scalar::Accum => {
                        self.base(size, TYPE_UNKNOWN)
                    }
                }
            }
            &Type::Pointer { target } => {
                let &Type::Placed { target, place } = self.graph.at((key.0, target))? else { return None };
                let size = pointer_words(place)? as int4 * WORD;
                let target = (key.0, target);
                match place.space {
                    Space::Data if size == WORD => {
                        let to = self.pointee(target, depth + 1)?;
                        types.get_type_pointer(size, to, self.word_size).ok()
                    }
                    Space::Code if self.is_function(target, depth + 1) => {
                        let (stored, unit) = types.get_code_pointer_org().filter(|org| org.0 == size)?;
                        types.get_type_pointer(stored, types.get_type_code().ok()?, unit).ok()
                    }
                    _ => self.base(size, TYPE_UNKNOWN),
                }
            }
            &Type::Array { element, length } => {
                let element = self.build((key.0, element), depth + 1)?;
                let bytes = u64::from(length?) * element.get_size() as u64;
                if bytes == 0 || bytes > u64::from(DATA_WORDS) * WORD as u64 {
                    return None;
                }
                let array = types.get_type_array(length? as int4, element).ok()?;
                (array.get_size() as u64 == bytes).then_some(array)
            }
            &Type::Typedef { target, .. } => self.build((key.0, target), depth + 1),
            Type::Struct { .. } | Type::Union { .. } => self.named(key).filter(|named| named.done)?.ty.clone(),
            Type::Enum { size, .. } => match self.named(key) {
                Some(named) => named.ty.clone(),
                None => self.base(integer_size(*size)?, TYPE_INT),
            },
            Type::Unknown | Type::Void | Type::Placed { .. } | Type::Bits { .. } | Type::Function { .. } => None,
        }
    }

    /// What a DATA pointer points at. A type that cannot be built leaves a
    /// `void *`, whose width is still known. So does an array of a record that
    /// has no layout yet, which only happens inside another record: unlike a
    /// record, an array cannot be completed later.
    fn pointee(&self, key: Key, depth: u32) -> Option<Rc<Datatype>> {
        let built = self.graph.strip(key, depth).and_then(|(end, depth)| match self.graph.at(end) {
            Some(Type::Struct { .. } | Type::Union { .. }) => self.named(end).and_then(|named| named.ty.clone()),
            _ => self.build(end, depth),
        });
        built.or_else(|| self.names.types.get_type_void().ok())
    }

    fn is_function(&self, key: Key, depth: u32) -> bool {
        self.graph.strip(key, depth).is_some_and(|(end, _)| matches!(self.graph.at(end), Some(Type::Function { .. })))
    }

    /// Install the declared layout, or nothing when a member is unknown, leaves
    /// the record or shares bits with another member of a structure.
    fn layout(&self, place: usize) -> Option<(Rc<Datatype>, u32)> {
        let Named { key, ref ty, .. } = self.graph.named[place];
        let shell = ty.as_ref()?;
        let (size, members, is_union): (u32, &'p [Member<'p>], bool) = match self.graph.at(key)? {
            Type::Struct { size, members, .. } => (*size, members, false),
            Type::Union { size, members, .. } => (*size, members, true),
            _ => return None,
        };
        if members.is_empty() || !(1..=DATA_WORDS).contains(&size) {
            return None;
        }
        let mut level = 0;
        let mut names = BTreeSet::new();
        let mut spans = Vec::with_capacity(members.len());
        let mut fields = Vec::with_capacity(members.len());
        let mut bits = Vec::new();
        for (index, member) in members.iter().enumerate() {
            let mut name = identifier(member.name);
            if self.names.is_word(&name) {
                name.push('_');
            }
            if member.name.is_empty() || !names.insert(name.clone()) || (is_union && member.offset != 0) {
                return None;
            }
            let bit_field = match self.graph.at((key.0, member.ty))? {
                // The position in a union is not stated.
                Type::Bits { .. } if is_union => return None,
                &Type::Bits { signed, width } => Some((signed, width)),
                _ => None,
            };
            let (start, width, ty) = match bit_field {
                Some((signed, width)) => {
                    if width == 0 || width > WORD_BITS || member.offset % WORD_BITS + width > WORD_BITS {
                        return None;
                    }
                    let meta = if signed { type_metatype::TYPE_INT } else { type_metatype::TYPE_UINT };
                    (u64::from(member.offset), width, self.base(WORD, meta)?)
                }
                None => {
                    let member_key = (key.0, member.ty);
                    if let Some(held) = self.graph.held(member_key) {
                        level = level.max(self.graph.named[held].level + 1);
                        if level > MAX_DEPTH {
                            return None;
                        }
                    }
                    let ty = self.build(member_key, 0)?;
                    (u64::from(member.offset) * u64::from(WORD_BITS), ty.get_size() as u32 * 8, ty)
                }
            };
            let end = start + u64::from(width);
            if end > u64::from(size) * u64::from(WORD_BITS) {
                return None;
            }
            spans.push((start, end));
            let offset = (start / u64::from(WORD_BITS)) as int4 * WORD;
            if bit_field.is_some() && width < WORD_BITS {
                let mut field = TypeBitField::new(offset, width as int4, false, name, ty);
                field.byte_offset = offset;
                field.byte_size = WORD;
                field.least_sig_bit = (start % u64::from(WORD_BITS)) as int4;
                bits.push(field);
            } else {
                let ident = if is_union { index as int4 } else { offset };
                fields.push(TypeField::new(ident, offset, name, ty));
            }
        }
        let types = self.names.types;
        let bytes = size as int4 * WORD;
        if is_union {
            return Some((types.set_fields_union_raw(shell, fields, bytes, WORD).ok()?, level));
        }
        spans.sort_unstable();
        if spans.windows(2).any(|pair| pair[0].1 > pair[1].0) {
            return None;
        }
        fields.sort_by_key(|field| field.offset);
        bits.sort_by_key(|field| (field.byte_offset, field.least_sig_bit));
        let extra = if bits.is_empty() { 0 } else { flags::has_bitfields };
        Some((types.set_fields_struct_raw(shell, fields, bits, bytes, WORD, extra).ok()?, level))
    }

    /// An enumeration, or none when its constants cannot be told from other names.
    fn enumeration(&mut self, name: String, size: int4, values: &[(&[u8], i32)]) -> Option<Rc<Datatype>> {
        let limit = 1i64 << (size * 8 - 1);
        let mask = (1u64 << (size * 8)) - 1;
        let mut constants = BTreeSet::new();
        let mut map = BTreeMap::new();
        for &(raw, value) in values {
            let constant = identifier(raw);
            if constant.as_bytes() != raw || !self.names.free(&constant) || !(-limit..limit).contains(&value.into()) {
                return None;
            }
            map.entry(value as u64 & mask).or_insert_with(|| constant.clone());
            if !constants.insert(constant) {
                return None;
            }
        }
        if map.is_empty() {
            return None;
        }
        self.names.used.extend(constants);
        let name = self.names.claim(name, None, |_| false);
        let types = self.names.types;
        let shell = types.get_type_enum_sized(&name, size, type_metatype::TYPE_ENUM_INT).ok()?;
        types.set_enum_values(&shell, map).ok()
    }
}

/// The bytes of an enumeration of `words`, one unless stated.
fn integer_size(words: Option<u32>) -> Option<int4> {
    let words = words.unwrap_or(1);
    (1..=2).contains(&words).then_some(words as int4 * WORD)
}

/// The tag, or the typedef of an unnamed type.
fn declared_name(tag: &[u8], alias: Option<&[u8]>) -> Option<String> {
    let raw = if tag.is_empty() { alias? } else { tag };
    (!raw.is_empty()).then(|| identifier(raw))
}

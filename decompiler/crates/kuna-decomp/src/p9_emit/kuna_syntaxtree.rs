//! (kuna `syntaxtree`) The syntax of each C function the printer renders as
//! plain text, kept on request.
//!
//! The printer builds every expression on its reverse-Polish stack
//! ([`PrintC::push_op`](crate::printc::PrintC::push_op) and
//! [`PrintC::push_atom`](crate::printc::PrintC::push_atom)), so the stack's own
//! nesting is the expression's tree: an operator's operands are the items pushed
//! after it until it completes. Everything else a document holds (keywords,
//! braces, declarations, labels and comments) the statement and block emitters
//! write directly. This module keeps both, against the text the render wrote:
//!
//! * a [`Node`] for each operator and leaf pushed on the stack, with the
//!   operator it is an operand of;
//! * an [`Event`] for each run of text the render wrote, naming the node whose
//!   token it is (none for a direct write) and the innermost operator still
//!   open around it, and for each group the render opened and closed: the
//!   function, the prototype, a declaration, a statement, a block, and an
//!   expression printed for one op;
//! * a [`Declared`] for each variable the render declares, a prototype
//!   parameter or a local, with its type's size and where it lives.
//!
//! A caller reads the structure off these: the nodes give each expression's
//! tree, the writes between them the statements around it. Text a direct write
//! puts inside an open operator belongs to no node, and the events say so, so
//! a reader can refuse a render it cannot account for instead of guessing.
//!
//! Nothing is kept unless a caller asked on this thread ([`keep`]), and then
//! only a plain-text C render, so no output changes. Each function keeps its
//! last render.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use kuna_num::opcodes::OpCode;

use kuna_base::address::Address;
use kuna_base::types::int4;

use crate::architecture::Architecture;
use crate::context::{HighVariableId, OpId, VarnodeId};
use crate::dtype::type_metatype;
use crate::funcdata::Funcdata;
use crate::kuna_variablekeys::VariableKey;
use crate::prettyprint::SyntaxHighlight;
use crate::printlanguage::{Atom, AtomData, IrKey, OpToken, TagType, TokenType};

/// One plain-text C render of a function, with its syntax.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    /// The function's entry, the offset of its `Funcdata` address.
    pub entry: u64,
    /// The text the render wrote, before any caller trims or edits it.
    pub text: String,
    /// Every operator and leaf pushed on the printer's stack, in push order,
    /// which is each expression's pre-order.
    pub nodes: Vec<Node>,
    /// The writes and groups, in the order the render made them.
    pub events: Vec<Event>,
    /// The ops that nodes and events name.
    pub ops: Vec<Op>,
    /// The variables the render declared, in the order it declared them:
    /// the prototype's parameters, then the locals.
    pub declared: Vec<Declared>,
}

/// A variable the render declares: a parameter of the function's prototype or
/// a local of its body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Declared {
    /// The name the C spells.
    pub name: String,
    /// The declared type as the C spells it, without the name.
    pub type_text: String,
    /// The size in bytes of the declared type, when the render had one.
    pub size: Option<u32>,
    /// The parameter's position in the prototype; `None` for a local.
    pub param: Option<u32>,
    /// Each storage the variable lives in: a parameter's own, or every home
    /// the printer's storage note lists for a local (one per distinct storage,
    /// a join's pieces folded into the join).
    pub homes: Vec<Home>,
    /// The key that names this variable and no other of the function, by its
    /// storage and first definition, or why none does (`kuna_variablekeys`).
    pub key: Result<VariableKey, String>,
}

/// A storage a variable lives in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Home {
    /// A register, by the processor's name for it, in lower case.
    Register(String),
    /// A stack slot, by its signed offset in the frame's space.
    Stack(i64),
    /// Storage of another kind, as the storage note spells it: a join of
    /// pieces (`rdx:rax`) or a memory space (`ram 0x1000`).
    Other(String),
}

/// An operator or a leaf of an expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    /// The operator this node is an operand of; `None` for an expression's root.
    pub parent: Option<u32>,
    /// What the node is.
    pub kind: NodeKind,
    /// The op the printer pushed it for, an index into [`Document::ops`].
    pub op: Option<u32>,
    /// The comparison `x != 0` that the printer spells by this node alone, as
    /// it does in a condition: an index into [`Document::ops`]. `None` where
    /// the node stands for its own value.
    pub tested: Option<u32>,
}

/// What a [`Node`] is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeKind {
    /// An operator token. Its operands are the nodes whose `parent` it is, in
    /// push order, which is the order they print in.
    Operator {
        /// The text printed before, or between, its operands.
        print1: &'static str,
        /// The text printed after its last operand, for a surround token.
        print2: &'static str,
        /// How the token sits among its operands.
        form: TokenType,
        /// How many operands it takes.
        operands: u32,
    },
    /// A leaf token.
    Leaf {
        /// The text the leaf prints.
        text: String,
        /// The leaf's kind.
        tag: TagType,
        /// Its highlight: a constant, a local, a parameter, a global and so on.
        highlight: SyntaxHighlight,
        /// The varnode it prints, when the printer named one.
        value: Option<Value>,
        /// A field leaf's byte offset in its structure, when the printer
        /// stated one.
        field_offset: Option<i32>,
    },
}

/// The value a leaf prints: a varnode, or a constant the printer formatted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Value {
    /// Its size in bytes.
    pub size: u32,
    /// Its value, when it is a constant: a float's encoding when `float`
    /// holds.
    pub constant: Option<u64>,
    /// Whether the type the op reading it sees is a pointer.
    pub pointer: bool,
    /// Whether the printer formatted the constant as a floating-point number.
    pub float: bool,
}

/// An op a node or event names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Op {
    /// Its opcode.
    pub opcode: OpCode,
    /// The address of the instruction it came from, when it has one.
    pub address: Option<u64>,
    /// The size of its output in bytes, when it has one.
    pub output_size: Option<u32>,
    /// A direct call's callee entry, from its call specification.
    pub callee: Option<u64>,
}

/// A run of text the render wrote, or a group it opened or closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// Bytes `start..end` of [`Document::text`], never whitespace alone.
    Write {
        /// The first byte.
        start: u32,
        /// One past the last byte.
        end: u32,
        /// Which emitter call wrote it.
        how: Write,
        /// The highlight the call gave it, for a call that takes one.
        highlight: Option<SyntaxHighlight>,
        /// The node whose token this is; `None` for a direct write.
        node: Option<u32>,
        /// The innermost operator open on the printer's stack when it was
        /// written.
        within: Option<u32>,
        /// The op the call's markup named, an index into [`Document::ops`].
        op: Option<u32>,
    },
    /// A group opens.
    Open {
        /// The group.
        group: Group,
        /// The op it is for, an index into [`Document::ops`].
        op: Option<u32>,
    },
    /// The innermost open group of this kind closes.
    Close {
        /// The group.
        group: Group,
    },
}

/// The emitter call behind a [`Event::Write`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Write {
    /// Untagged text (`print`).
    Text,
    /// A variable (`tag_variable`).
    Variable,
    /// An operator or keyword (`tag_op`).
    Operator,
    /// A function name (`tag_func_name`).
    FunctionName,
    /// A type (`tag_type`).
    Type,
    /// A field (`tag_field`, `tag_bit_field`).
    Field,
    /// A comment (`tag_comment`).
    Comment,
    /// A label (`tag_label`).
    Label,
    /// A case label (`tag_case_label`).
    CaseLabel,
    /// A parenthesis (`open_paren`, `close_paren`).
    Paren,
    /// A brace (`open_brace_indent`, `open_brace`, `close_brace_indent`).
    Brace,
    /// A line break, with any brace it released (`tag_line`, `emit_pending`).
    Line,
    /// Any other call.
    Other,
}

/// A group the render brackets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    /// The function (`begin_function`).
    Function,
    /// The prototype (`begin_func_proto`).
    Prototype,
    /// The return type (`begin_return_type`).
    ReturnType,
    /// A declaration (`begin_var_decl`).
    Declaration,
    /// A statement (`begin_statement`).
    Statement,
    /// A block (`begin_block`).
    Block,
    /// The expression printed for one op
    /// ([`PrintC::emit_expression_ir`](crate::printc::PrintC)).
    Expression,
}

/// An op as a render names it before it is resolved.
#[derive(Debug, Clone, Copy)]
enum RawOp {
    Key(IrKey),
    Time(u64),
}

#[derive(Debug)]
enum RawKind {
    Operator(&'static OpToken),
    Leaf {
        text: String,
        tag: TagType,
        highlight: SyntaxHighlight,
        vn: Option<IrKey>,
        /// The value the printer stated for the leaf, overriding its
        /// varnode's: `Some(None)` when the leaf prints no value of its own.
        constant: Option<Option<Value>>,
        field_offset: Option<i32>,
    },
}

#[derive(Debug)]
struct RawNode {
    parent: Option<u32>,
    kind: RawKind,
    op: Option<IrKey>,
    tested: Option<IrKey>,
}

#[derive(Debug)]
enum RawEvent {
    Write {
        start: u32,
        end: u32,
        how: Write,
        highlight: Option<SyntaxHighlight>,
        node: Option<u32>,
        within: Option<u32>,
        op: Option<RawOp>,
    },
    Open {
        group: Group,
        op: Option<RawOp>,
    },
    Close {
        group: Group,
    },
}

/// The render in progress.
#[derive(Debug)]
struct Render {
    entry: u64,
    /// The byte offsets of the fields that the leaves about to be pushed name:
    /// each leaf's text and op, and the offset. A push first prints the
    /// operands still waiting, which state their own, so the last stated is
    /// the first pushed.
    members: Vec<(String, IrKey, i32)>,
    nodes: Vec<RawNode>,
    events: Vec<RawEvent>,
    /// The node of each entry on the printer's stack, bottom first.
    stack: Vec<u32>,
    /// The node whose token is being written, while the printer writes one.
    owner: Option<u32>,
    /// The constants of the leaves about to be pushed, which the printer
    /// formatted itself: each leaf's text and op, and the value, or none when
    /// the leaf prints no value of its own. A push first prints the operands
    /// still waiting, which state their own, so the last stated is the first
    /// pushed.
    constants: Vec<(String, IrKey, Option<Value>)>,
    declared: Vec<Declared>,
}

thread_local! {
    static KEEP: Cell<bool> = const { Cell::new(false) };
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
    static RENDER: RefCell<Option<Render>> = const { RefCell::new(None) };
    static KEPT: RefCell<BTreeMap<u64, Document>> = const { RefCell::new(BTreeMap::new()) };
}

/// Keep the syntax of each plain-text C render this thread makes, or stop.
/// Stopping drops a render in progress; what was kept stays for [`take`].
pub fn keep(on: bool) {
    KEEP.with(|keep| keep.set(on));
    if !on {
        abandon();
    }
}

/// Every render kept since the last call, by function entry, each function's
/// last.
pub fn take() -> BTreeMap<u64, Document> {
    KEPT.with(|kept| std::mem::take(&mut *kept.borrow_mut()))
}

/// Whether a render is being kept now: hooks return at once otherwise.
#[inline]
pub(crate) fn active() -> bool {
    ACTIVE.with(Cell::get)
}

/// A render of the function at `entry` begins. It is kept only when `plain_c`
/// holds: the back-end is the plain-text one and the language C.
pub(crate) fn begin(entry: u64, plain_c: bool) {
    let keep = KEEP.with(Cell::get) && plain_c;
    RENDER.with(|render| {
        *render.borrow_mut() = keep.then(|| Render {
            entry,
            members: Vec::new(),
            nodes: Vec::new(),
            events: Vec::new(),
            stack: Vec::new(),
            owner: None,
            constants: Vec::new(),
            declared: Vec::new(),
        });
    });
    ACTIVE.with(|active| active.set(keep));
}

/// Drop the render in progress, as the printer drops its own state when a
/// render fails.
pub(crate) fn abandon() {
    RENDER.with(|render| *render.borrow_mut() = None);
    ACTIVE.with(|active| active.set(false));
}

fn with_render<T>(f: impl FnOnce(&mut Render) -> T) -> Option<T> {
    if !active() {
        return None;
    }
    RENDER.with(|render| render.borrow_mut().as_mut().map(f))
}

/// An operator is pushed: its node, an operand of the operator on top of the
/// stack. [`pushed`] follows once it is on the stack.
pub(crate) fn operator(tok: &'static OpToken, op: Option<IrKey>) -> Option<u32> {
    with_render(|r| {
        let id = r.nodes.len() as u32;
        r.nodes.push(RawNode { parent: r.stack.last().copied(), kind: RawKind::Operator(tok), op, tested: None });
        id
    })
}

/// The operator `node` is now on top of the printer's stack.
pub(crate) fn pushed(node: Option<u32>) {
    if let Some(node) = node {
        with_render(|r| r.stack.push(node));
    }
}

/// The printer popped its top operator.
pub(crate) fn popped() {
    with_render(|r| {
        r.stack.pop();
    });
}

/// The printer emptied its stack.
pub(crate) fn cleared() {
    with_render(|r| r.stack.clear());
}

/// The leaf the printer pushes next with `text` for `op` prints the constant
/// `value` of `size` bytes, an integer or, when `float` holds, a float's
/// encoding.
pub(crate) fn constant(text: &str, op: IrKey, value: u64, size: i32, float: bool) {
    with_render(|r| {
        let value = Value { size: u32::try_from(size).unwrap_or(0), constant: Some(value), pointer: false, float };
        r.constants.push((text.to_owned(), op, Some(value)));
    });
}

/// The leaf the printer pushes next with `text` for `op` prints no value of
/// its own, though it names a constant's varnode: one of the names an
/// enumeration constant is spelled with.
pub(crate) fn opaque(text: &str, op: IrKey) {
    with_render(|r| r.constants.push((text.to_owned(), op, None)));
}

/// The leaf the printer pushes next with `text` for `op` names an object whose
/// varnode is the object's offset in its space, not its value. The leaf prints
/// the object's address, of `size` bytes, where `address` holds one, and
/// otherwise the object.
pub(crate) fn object(text: &str, op: IrKey, address: Option<u64>, size: i32) {
    with_render(|r| {
        let size = u32::try_from(size).unwrap_or(0);
        let value = address.map(|address| Value { size, constant: Some(address), pointer: true, float: false });
        r.constants.push((text.to_owned(), op, value));
    });
}

/// The constant the printer pushed last is a pointer's value: the printer
/// read it at a pointer type.
pub(crate) fn last_constant_is_pointer() {
    with_render(|r| {
        if let Some(RawNode { kind: RawKind::Leaf { constant: Some(Some(value)), .. }, .. }) = r.nodes.last_mut() {
            value.pointer = true;
        }
    });
}

/// A leaf is pushed: its node, an operand of the operator on top of the stack.
pub(crate) fn leaf(atom: &Atom) -> Option<u32> {
    with_render(|r| {
        let id = r.nodes.len() as u32;
        let constant = r
            .constants
            .pop_if(|(text, op, _)| *text == atom.name && Some(*op) == atom.op)
            .map(|(_, _, value)| value);
        let vn = match atom.data {
            AtomData::Vn(vn) => Some(vn),
            _ => None,
        };
        let field_offset = r
            .members
            .pop_if(|(text, op, _)| *text == atom.name && Some(*op) == atom.op)
            .map(|(_, _, offset)| offset);
        r.nodes.push(RawNode {
            parent: r.stack.last().copied(),
            kind: RawKind::Leaf {
                text: atom.name.clone(),
                tag: atom.tag,
                highlight: crate::printc::to_emit_hl(atom.highlight),
                vn,
                constant,
                field_offset,
            },
            op: atom.op,
            tested: None,
        });
        id
    })
}

/// The field leaf the printer pushes next with `text` for `op` names the field
/// at byte `offset` of its structure. The token itself carries the field's
/// `ident`, which is an ordinal in a union and in a structure kuna made.
pub(crate) fn member(text: &str, op: IrKey, offset: i32) {
    with_render(|r| r.members.push((text.to_owned(), op, offset)));
}

/// The node the printer pushes next: the root of the operand it is about to
/// push.
pub(crate) fn next() -> Option<u32> {
    with_render(|r| r.nodes.len() as u32)
}

/// The printer spelled the comparison `op` of the operand rooted at `root`
/// with zero, an `x != 0`, as the operand alone. Where the operand is itself
/// such a comparison, its own stays the node's: each is true when the other is.
pub(crate) fn tested(root: Option<u32>, op: IrKey) {
    with_render(|r| {
        if let Some(node) = root.and_then(|root| r.nodes.get_mut(root as usize)) {
            node.tested.get_or_insert(op);
        }
    });
}

/// The render declared the variable `declared`.
pub(crate) fn declare(declared: Declared) {
    with_render(|r| r.declared.push(declared));
}

/// Where `size` bytes at `address` live: a parameter's storage.
pub(crate) fn home(fd: &Funcdata, arch: &Architecture, address: &Address, size: int4) -> Option<Home> {
    let space = address.get_space()?;
    let stack = fd.get_arch().manage().get_stack_space();
    if stack.is_some_and(|stack| stack.get_index() == space.get_index()) {
        let bits = space.get_addr_size() as int4 * 8 - 1;
        return Some(Home::Stack(kuna_base::address::sign_extend(address.get_offset() as i64, bits)));
    }
    let (text, _, _) = crate::kuna_varsources::storage_comment(fd, arch, address, size)?;
    let register = arch.translate().get_register_name(space, address.get_offset(), size);
    Some(if !register.is_empty() { Home::Register(text) } else { Home::Other(text) })
}

/// Every home of the local declared for `highs` (the declared high and the
/// highs that print as it), as the storage note lists them: one per distinct
/// storage, a join's pieces folded into the join.
pub(crate) fn homes(fd: &Funcdata, arch: &Architecture, highs: &[HighVariableId]) -> Vec<Home> {
    let mut all = BTreeMap::new();
    for &high in highs {
        if let Some((homes, _)) = crate::kuna_varsources::high_homes(fd, arch, high) {
            for (text, place) in homes {
                all.entry(text).or_insert(place);
            }
        }
    }
    let pieces: Vec<String> = all
        .keys()
        .filter(|text| text.contains(':'))
        .flat_map(|text| text.split(':').map(str::to_string))
        .collect();
    for piece in pieces {
        all.remove(&piece);
    }
    let stack = fd.get_arch().manage().get_stack_space();
    all.into_iter()
        .map(|(text, (space, offset))| {
            if stack.as_ref().is_some_and(|stack| stack.get_index() == space.get_index()) {
                let bits = space.get_addr_size() as int4 * 8 - 1;
                Home::Stack(kuna_base::address::sign_extend(offset as i64, bits))
            } else if text.contains(':') || text == format!("{} 0x{offset:x}", space.get_name()) {
                Home::Other(text)
            } else {
                Home::Register(text)
            }
        })
        .collect()
}

/// The node on top of the printer's stack.
pub(crate) fn top() -> Option<u32> {
    with_render(|r| r.stack.last().copied()).flatten()
}

/// Name the node whose token the printer writes next (`None`: a direct write).
/// Returns the one named before, to restore.
pub(crate) fn own(node: Option<u32>) -> Option<u32> {
    with_render(|r| std::mem::replace(&mut r.owner, node)).flatten()
}

/// The render wrote bytes `start..end` of its text through `how`.
pub(crate) fn wrote(
    text: &str,
    start: usize,
    how: Write,
    highlight: Option<SyntaxHighlight>,
    opref: Option<u64>,
) {
    let end = text.len();
    if end <= start || text[start..].chars().all(char::is_whitespace) {
        return;
    }
    with_render(|r| {
        r.events.push(RawEvent::Write {
            start: start as u32,
            end: end as u32,
            how,
            highlight,
            node: r.owner,
            within: r.stack.last().copied(),
            op: opref.map(RawOp::Time),
        });
    });
}

/// The render opened `group`, for the op of markup time `opref`.
pub(crate) fn open(group: Group, opref: Option<u64>) {
    with_render(|r| r.events.push(RawEvent::Open { group, op: opref.map(RawOp::Time) }));
}

/// The render opens the expression it prints for `op`.
pub(crate) fn open_expression(op: IrKey) {
    with_render(|r| r.events.push(RawEvent::Open { group: Group::Expression, op: Some(RawOp::Key(op)) }));
}

/// The render closed its innermost open `group`.
pub(crate) fn close(group: Group) {
    with_render(|r| r.events.push(RawEvent::Close { group }));
}

/// The render of `fd` finished with `text`: resolve what it named against
/// `fd` and keep it.
pub(crate) fn finish(fd: &Funcdata, text: &str) {
    finish_with(Some(fd), text);
}

/// [`finish`], resolving nothing without a `fd`: a test drives the printer
/// with no function behind it.
fn finish_with(fd: Option<&Funcdata>, text: &str) {
    if !active() {
        return;
    }
    let Some(render) = RENDER.with(|render| render.borrow_mut().take()) else {
        return;
    };
    ACTIVE.with(|active| active.set(false));
    let mut ops = Ops::new(fd);
    let nodes = render
        .nodes
        .into_iter()
        .map(|node| {
            let op_id = node.op.map(op_of);
            let kind = match node.kind {
                RawKind::Operator(tok) => NodeKind::Operator {
                    print1: tok.print1,
                    print2: tok.print2,
                    form: tok.token_type,
                    operands: tok.stage.max(0) as u32,
                },
                RawKind::Leaf { text, tag, highlight, vn, constant, field_offset } => NodeKind::Leaf {
                    text,
                    tag,
                    highlight,
                    value: match constant {
                        Some(stated) => stated,
                        None => fd.zip(vn).and_then(|(fd, vn)| value_of(fd, vn_of(vn), op_id)),
                    },
                    field_offset,
                },
            };
            let op = op_id.and_then(|op| ops.index(op));
            let tested = node.tested.and_then(|op| ops.index(op_of(op)));
            Node { parent: node.parent, kind, op, tested }
        })
        .collect();
    let events = render
        .events
        .into_iter()
        .map(|event| match event {
            RawEvent::Write { start, end, how, highlight, node, within, op } => Event::Write {
                start,
                end,
                how,
                highlight,
                node,
                within,
                op: op.and_then(|op| ops.raw(op)),
            },
            RawEvent::Open { group, op } => Event::Open { group, op: op.and_then(|op| ops.raw(op)) },
            RawEvent::Close { group } => Event::Close { group },
        })
        .collect();
    let document = Document {
        entry: render.entry,
        text: text.to_string(),
        nodes,
        events,
        ops: ops.list,
        declared: render.declared,
    };
    KEPT.with(|kept| kept.borrow_mut().insert(document.entry, document));
}

fn op_of(key: IrKey) -> OpId {
    OpId::from(slotmap::KeyData::from_ffi(key))
}

fn vn_of(key: IrKey) -> VarnodeId {
    VarnodeId::from(slotmap::KeyData::from_ffi(key))
}

fn value_of(fd: &Funcdata, vn: VarnodeId, op: Option<OpId>) -> Option<Value> {
    let v = fd.vbank().get(vn)?;
    let constant = v.is_constant().then(|| v.get_offset());
    let pointer = op.filter(|&op| fd.obank().get(op).is_some()).is_some_and(|op| {
        matches!(
            fd.vn_type_read_facing(vn, op).get_metatype(),
            type_metatype::TYPE_PTR | type_metatype::TYPE_PTRREL
        )
    });
    Some(Value { size: u32::try_from(v.get_size()).unwrap_or(0), constant, pointer, float: false })
}

/// The ops a document names, each once.
struct Ops<'a> {
    fd: Option<&'a Funcdata>,
    list: Vec<Op>,
    index: BTreeMap<OpId, u32>,
    by_time: Option<BTreeMap<u64, OpId>>,
}

impl<'a> Ops<'a> {
    fn new(fd: Option<&'a Funcdata>) -> Self {
        Ops { fd, list: Vec::new(), index: BTreeMap::new(), by_time: None }
    }

    fn raw(&mut self, op: RawOp) -> Option<u32> {
        match op {
            RawOp::Key(key) => self.index(op_of(key)),
            RawOp::Time(time) => {
                let fd = self.fd?;
                let by_time = self.by_time.get_or_insert_with(|| {
                    fd.obank()
                        .iter_all()
                        .filter_map(|(_, id)| fd.obank().get(id).map(|op| (op.get_time() as u64, id)))
                        .collect()
                });
                let id = *by_time.get(&time)?;
                self.index(id)
            }
        }
    }

    fn index(&mut self, id: OpId) -> Option<u32> {
        if let Some(&i) = self.index.get(&id) {
            return Some(i);
        }
        let fd = self.fd?;
        let op = fd.obank().get(id)?;
        let address = op.get_addr().get_space().is_some().then(|| op.get_addr().get_offset());
        let output_size = op
            .get_out()
            .and_then(|out| fd.vbank().get(out))
            .and_then(|out| u32::try_from(out.get_size()).ok());
        let callee = (op.code() == OpCode::CPUI_CALL)
            .then(|| fd.get_call_specs_index(id))
            .flatten()
            .map(|i| fd.get_call_specs(i).get_entry_address())
            .filter(|entry| entry.get_space().is_some())
            .map(|entry| entry.get_offset());
        let i = self.list.len() as u32;
        self.list.push(Op { opcode: op.code(), address, output_size, callee });
        self.index.insert(id, i);
        Some(i)
    }
}

#[cfg(test)]
mod tests;

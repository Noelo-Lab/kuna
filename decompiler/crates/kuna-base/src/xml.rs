//! Port of `decompiler/cpp/xml.hh` + `xml.cc` (generated from `xml.y`) — the
//! lightweight (and incomplete) XML parser used for marshaling data to and
//! from the decompiler (W1, item `w1-base-xml`).
//!
//! Per LOSS-006 (`docs/rust-port/losses.md`) the bison-generated automaton is
//! replaced by a hand-written parser that reproduces the *grammar semantics*
//! of `xml.y` exactly — the same accepted language (including the quirks
//! below), the same scanner-mode protocol, the same SAX callback sequence,
//! and the same error strings:
//!
//! - The scanner (`XmlScan`) is a line-for-line transcription, including
//!   the 4-byte lookahead, the synthetic `'\n'` injected at end of stream, a
//!   NUL byte acting as end of stream, and the **signed-char** semantics of
//!   the oracle platform (bytes >= 0x80 become negative lookahead values, so
//!   they fail `isChar` in comments/CDATA, and byte 0xFF is indistinguishable
//!   from end of stream — exactly as on x86-64 g++).
//! - bison maps any token value <= 0 to `$end`; the hand parser does too.
//! - The 8 declared shift/reduce conflicts (`%expect 8`) all resolve as
//!   shifts: whitespace runs are absorbed greedily, and `<?x` at the very
//!   start of the document is committed to the `<?xml ...?>` declaration.
//! - Quirks preserved deliberately: processing instructions are rejected
//!   ("Processing instructions are not supported"), DTDs are rejected
//!   ("DTD's not supported") — but a `<!DOCTYPE` as the *first* thing in the
//!   document is a plain "syntax error" because `doctypepro` only follows a
//!   non-empty `prologpre`; a closing tag's name is **not** checked against
//!   its opening tag (`xml.y:191` discards it); the document grammar accepts
//!   exactly one trailing `Misc` after the root element, so a trailing
//!   comment can never parse (the synthetic `'\n'` always follows it);
//!   unknown entity references decode to byte 0xFF (`(char)-1`); character
//!   references append only the **low byte** of the converted value.
//! - Content and attribute values are **byte strings** (`Vec<u8>`), exactly
//!   like the C++ `std::string`: datatest `<bytechunk>` payloads and
//!   reference-decoded bytes (e.g. `&#xc2;&#xa3;`) round-trip byte-for-byte
//!   and need not be valid UTF-8.  Element and attribute *names* are
//!   scanner-restricted to ASCII and exposed as `&str`.
//! - All-whitespace content runs go to `ContentHandler::ignorable_whitespace`
//!   (which the DOM builder drops), mirroring `print_content` in `xml.y`.
//!
//! Deliberate API departures (all invisible to the C++ oracle's tests):
//!
//! - Input is `&[u8]` instead of `std::istream` (callers read files/strings
//!   into memory first; `DocumentStorage::open_document` does the read).
//! - `Element::getParent` is not ported: the Rust DOM is an owned tree
//!   (children held as `Rc<Element>` so `DocumentStorage::register_tag` can
//!   alias into it).  No vendored C++ outside `xml.cc` calls `getParent`.
//! - `ContentHandler::setDocumentLocator` is not ported (`Locator` is a
//!   `void*` placeholder upstream and the parser never invokes it).
//! - `xml_parse`'s `dbg` parameter (bison's `yydebug` trace) is dropped.
//! - `DecoderError` is [`KunaError::Decoder`] (see `error.rs`): it stays
//!   *outside* the C++ `LowlevelError` hierarchy.
//!
//! Nesting depth note (LOSS-010): bison's parse stack grows on the heap up
//! to a hard cap (`YYMAXDEPTH` 10000, xml.cc:971), so the C++ parser rejects
//! deeply nested documents cleanly — element nesting to depth 4997 parses,
//! depth >= 4998 fails with "memory exhausted" and `xml_parse` returns 2
//! (xml.cc:2042-2043).  The hand parser is *iterative* over element nesting
//! (an explicit open-element stack) and does **not** emulate the cap:
//! arbitrarily deep documents are accepted, a documented accept/reject
//! divergence on pathological input (`docs/rust-port/losses.md` LOSS-010).
//! Teardown is likewise non-recursive ([`Element`]'s worklist `Drop`), so
//! neither parsing nor dropping a deep DOM can overflow the Rust call stack.

use std::collections::BTreeMap;
use std::rc::Rc;

use crate::error::{KunaError, KunaResult};
use crate::types::Wrap;

// ---------------------------------------------------------------------------
// Token codes (XmlScan::token, xml.y:45-53). Values <= 255 are byte values.
// ---------------------------------------------------------------------------

const CHARDATA_TOK: i32 = 258;
const CDATA_TOK: i32 = 259;
const ATTVALUE_TOK: i32 = 260;
const COMMENT_TOK: i32 = 261;
const CHARREF_TOK: i32 = 262;
const NAME_TOK: i32 = 263;
const SNAME_TOK: i32 = 264;
const ELEMBRACE_TOK: i32 = 265;
const COMMBRACE_TOK: i32 = 266;
/// bison `$end`: every token value `<= 0` is normalized to this (the
/// generated parser does `if (yychar <= YYEOF) yytoken = YYEOF`).
const TOK_EOF: i32 = 0;

/// The error message bison emits for any plain parse error
/// (`YYERROR_VERBOSE` is 0 in the generated `xml.cc`).
const SYNTAX_ERROR: &str = "syntax error";

/// `Attributes::bogus_uri` — placeholder namespace URI (`xml.y:31`).
pub const BOGUS_URI: &str = "http://unused.uri";

#[inline]
const fn ch(c: u8) -> i32 {
    c as i32
}

#[inline]
fn is_whitespace_tok(t: i32) -> bool {
    // grammar `whitespace: ' ' | '\n' | '\r' | '\t'` (xml.y:143-146)
    t == ch(b' ') || t == ch(b'\n') || t == ch(b'\r') || t == ch(b'\t')
}

// ---------------------------------------------------------------------------
// Attributes
// ---------------------------------------------------------------------------

/// The \e attributes for a single XML element.
///
/// A container for name/value pairs for the formal attributes, as collected
/// during parsing.  This object is used to initialize the [`Element`] object
/// but is not part of the final, in-memory DOM model.  Attribute *values* are
/// byte strings (see module docs).
pub struct Attributes {
    /// The name of the XML element
    elementname: String,
    /// List of names for each formal XML attribute
    name: Vec<String>,
    /// List of values for each formal XML attribute
    value: Vec<Vec<u8>>,
}

impl Attributes {
    /// Construct from element name (C++ `Attributes(string *el)`).
    pub fn new(el: String) -> Self {
        Attributes { elementname: el, name: Vec::new(), value: Vec::new() }
    }

    /// Get the namespace URI associated with this element (always the
    /// placeholder [`BOGUS_URI`], as in C++).
    pub fn get_elem_uri(&self) -> &str {
        BOGUS_URI
    }

    /// Get the name of this element.
    pub fn get_elem_name(&self) -> &str {
        &self.elementname
    }

    /// Add a formal attribute.
    pub fn add_attribute(&mut self, nm: String, vl: Vec<u8>) {
        self.name.push(nm);
        self.value.push(vl);
    }

    // The official SAX interface

    /// Get the number of attributes associated with the element.
    pub fn get_length(&self) -> i32 {
        // cast: size_t -> int4 narrowing, as the C++ `getLength` return
        self.name.len() as i32
    }

    /// Get the namespace URI associated with the i-th attribute (always the
    /// placeholder [`BOGUS_URI`], as in C++).
    pub fn get_uri(&self, _i: i32) -> &str {
        BOGUS_URI
    }

    /// Get the local name of the i-th attribute.
    pub fn get_local_name(&self, i: i32) -> &str {
        &self.name[i as usize]
    }

    /// Get the qualified name of the i-th attribute.
    pub fn get_qname(&self, i: i32) -> &str {
        &self.name[i as usize]
    }

    /// Get the value of the i-th attribute.
    pub fn get_value(&self, i: i32) -> &[u8] {
        &self.value[i as usize]
    }

    /// Get the value of the attribute with the given qualified name.
    ///
    /// C++ quirk preserved: a missing attribute returns the *bogus URI*
    /// string, not an error (`xml.hh:73-77`).
    pub fn get_value_by_name(&self, qualified_name: &str) -> &[u8] {
        for i in 0..self.name.len() {
            if self.name[i] == qualified_name {
                return &self.value[i];
            }
        }
        BOGUS_URI.as_bytes()
    }
}

// ---------------------------------------------------------------------------
// ContentHandler (the SAX interface)
// ---------------------------------------------------------------------------

/// The SAX interface for parsing XML documents.
///
/// This is the formal interface for handling the low-level string pieces of
/// an XML document as they are scanned by the parser.  All methods are
/// required, mirroring the C++ pure-virtual interface.  Methods that the
/// parser never invokes (`start_prefix_mapping`, `end_prefix_mapping`,
/// `processing_instruction`, `skipped_entity`) are retained for interface
/// parity; `setDocumentLocator` is not ported (see module docs).
pub trait ContentHandler {
    /// Start processing a new XML document.
    fn start_document(&mut self);
    /// End processing for the current XML document.
    fn end_document(&mut self);
    /// Start a new prefix to namespace URI mapping (never invoked).
    fn start_prefix_mapping(&mut self, prefix: &str, uri: &str);
    /// Finish the current prefix (never invoked).
    fn end_prefix_mapping(&mut self, prefix: &str);
    /// Callback indicating a new XML element has started.
    fn start_element(
        &mut self,
        namespace_uri: &str,
        local_name: &str,
        qualified_name: &str,
        atts: &Attributes,
    );
    /// Callback indicating parsing of the current XML element is finished.
    fn end_element(&mut self, namespace_uri: &str, local_name: &str, qualified_name: &str);
    /// Callback with raw characters to be inserted in the current XML element
    /// (`text[start..start+length]`, indices as C++ `int4`).
    fn characters(&mut self, text: &[u8], start: i32, length: i32);
    /// Callback with whitespace character data for the current XML element.
    fn ignorable_whitespace(&mut self, text: &[u8], start: i32, length: i32);
    /// Set the XML version as specified by the current document.
    fn set_version(&mut self, version: &[u8]);
    /// Set the character encoding as specified by the current document.
    fn set_encoding(&mut self, encoding: &[u8]);
    /// Callback for a formal \e processing \e instruction (never invoked:
    /// the grammar rejects processing instructions).
    fn processing_instruction(&mut self, target: &str, data: &str);
    /// Callback for an XML entity skipped by the parser (never invoked).
    fn skipped_entity(&mut self, name: &str);
    /// Callback for handling an error condition during XML parsing.
    fn set_error(&mut self, errmsg: &str);
}

// ---------------------------------------------------------------------------
// Element / Document
// ---------------------------------------------------------------------------

/// A list of XML elements (C++ `typedef vector<Element *> List`).
pub type List = Vec<Rc<Element>>;

/// An XML element.  A node in the DOM tree.
///
/// This is the main node for the in-memory representation of the XML (DOM)
/// tree.  Unlike C++ there is no parent pointer (see module docs): the tree
/// is owned top-down, children shared via `Rc` so [`DocumentStorage`] can
/// register elements by name.
#[derive(Debug, Default)]
pub struct Element {
    /// The (local) name of the element
    name: String,
    /// Character content of the element (byte string)
    content: Vec<u8>,
    /// A list of attribute names for \b this element
    attr: Vec<String>,
    /// A (corresponding) list of attribute values for \b this element
    value: Vec<Vec<u8>>,
    /// A list of child Element objects
    children: List,
}

impl Element {
    /// Construct an empty element (C++ `Element(Element *par)`; the parent
    /// link is not ported).
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the local name of the element.
    pub fn set_name(&mut self, nm: &str) {
        self.name = nm.to_string();
    }

    /// Append new character content to \b this element:
    /// `str[start..start+length]` (C++ `addContent`).
    pub fn add_content(&mut self, str_: &[u8], start: i32, length: i32) {
        self.content.extend_from_slice(&str_[start as usize..(start + length) as usize]);
    }

    /// Add a new child Element to the model, with \b this as the parent.
    pub fn add_child(&mut self, child: Rc<Element>) {
        self.children.push(child);
    }

    /// Add a new name/value attribute pair to \b this element.
    pub fn add_attribute(&mut self, nm: &str, vl: &[u8]) {
        self.attr.push(nm.to_string());
        self.value.push(vl.to_vec());
    }

    /// Get the local name of \b this element.
    pub fn get_name(&self) -> &str {
        &self.name
    }

    /// Get the list of child elements.
    pub fn get_children(&self) -> &List {
        &self.children
    }

    /// Get the character content of \b this element (byte string; see
    /// module docs for why this is not guaranteed UTF-8).
    pub fn get_content(&self) -> &[u8] {
        &self.content
    }

    /// Get an attribute value by name.
    ///
    /// Look up the value for the given attribute name and return it (the
    /// *first* match, as in C++).  `Err(KunaError::Decoder)` with explain
    /// `"Unknown attribute: <nm>"` if the attribute does not exist
    /// (C++ throws `DecoderError`).
    pub fn get_attribute_value(&self, nm: &str) -> KunaResult<&[u8]> {
        for i in 0..self.attr.len() {
            if self.attr[i] == nm {
                return Ok(&self.value[i]);
            }
        }
        Err(KunaError::decoder(format!("Unknown attribute: {nm}")))
    }

    /// Get the number of attributes for \b this element.
    pub fn get_num_attributes(&self) -> i32 {
        // cast: size_t -> int4 narrowing, as the C++ `getNumAttributes` return
        self.attr.len() as i32
    }

    /// Get the name of the i-th attribute.
    pub fn get_attribute_name(&self, i: i32) -> &str {
        &self.attr[i as usize]
    }

    /// Get the value of the i-th attribute (C++ `getAttributeValue(int4)`).
    pub fn get_attribute_value_at(&self, i: i32) -> &[u8] {
        &self.value[i as usize]
    }
}

/// Non-recursive teardown.  The C++ `Element::~Element` (xml.cc:2417-2424)
/// deletes its children recursively — safe there only because bison's
/// `YYMAXDEPTH` cap bounds the DOM depth below ~5000.  The Rust parser
/// accepts unbounded nesting (LOSS-010), so the default (recursive) drop
/// glue could overflow the call stack on a deep DOM; instead the subtree is
/// drained iteratively through a worklist.
impl Drop for Element {
    fn drop(&mut self) {
        let mut worklist: List = std::mem::take(&mut self.children);
        while let Some(child) = worklist.pop() {
            if let Ok(mut el) = Rc::try_unwrap(child) {
                // Sole owner: steal the grandchildren so `el` drops at the
                // end of this iteration with empty `children` (its own Drop
                // then has nothing left to walk).
                worklist.append(&mut el.children);
            }
            // else: the child is shared (e.g. registered in
            // `DocumentStorage::tagmap`); dropping the handle only
            // decrements the strong count, and the surviving owner tears
            // the subtree down the same way later.
        }
    }
}

/// A complete in-memory XML document.
///
/// This is actually just an [`Element`] object itself (`Deref` mirrors the
/// C++ inheritance for read access), with the document's \e root element as
/// its only child.
#[derive(Debug, Default)]
pub struct Document {
    element: Element,
}

impl Document {
    /// Construct an (empty) document.
    pub fn new() -> Self {
        Self::default()
    }

    /// Get the root Element of the document.
    ///
    /// Panics if the document has no root (C++ dereferences
    /// `*children.begin()` — undefined behavior — only reachable through a
    /// successfully parsed document, which always has a root).
    pub fn get_root(&self) -> &Rc<Element> {
        self.element
            .children
            .first()
            .expect("Document::get_root: document has no root element")
    }
}

impl std::ops::Deref for Document {
    type Target = Element;
    fn deref(&self) -> &Element {
        &self.element
    }
}

// ---------------------------------------------------------------------------
// TreeHandler
// ---------------------------------------------------------------------------

/// A SAX interface implementation for constructing an in-memory DOM model.
///
/// This implementation builds a DOM model of the XML stream being parsed,
/// creating an [`Element`] object for each XML element tag in the stream.
/// Where the C++ handler mutates elements through parent pointers, this one
/// keeps the open elements on an explicit stack (`stack[0]` is the
/// document-level element, the top is C++ `cur`) and links each element into
/// its parent when it *ends* — child order is identical because a parent
/// acquires no other children while one child is open.
pub struct TreeHandler {
    /// Open elements: `[0]` = document element, last = the \e current element
    stack: Vec<Element>,
    /// The last error condition returned by the parser (if not empty)
    error: String,
}

impl TreeHandler {
    /// Constructor (owns the document-level element; cf. C++
    /// `TreeHandler(Element *rt)`).
    pub fn new() -> Self {
        TreeHandler { stack: vec![Element::new()], error: String::new() }
    }

    /// Get the current error message.
    pub fn get_error(&self) -> &str {
        &self.error
    }

    /// Yield the finished document element (only meaningful after a
    /// successful parse).
    fn into_document(mut self) -> Document {
        let element = self
            .stack
            .pop()
            .expect("TreeHandler invariant: document element missing");
        Document { element }
    }
}

impl Default for TreeHandler {
    fn default() -> Self {
        Self::new()
    }
}

impl ContentHandler for TreeHandler {
    fn start_document(&mut self) {}
    fn end_document(&mut self) {}
    fn start_prefix_mapping(&mut self, _prefix: &str, _uri: &str) {}
    fn end_prefix_mapping(&mut self, _prefix: &str) {}

    fn start_element(
        &mut self,
        _namespace_uri: &str,
        local_name: &str,
        _qualified_name: &str,
        atts: &Attributes,
    ) {
        let mut newel = Element::new();
        newel.set_name(local_name);
        for i in 0..atts.get_length() {
            newel.add_attribute(atts.get_local_name(i), atts.get_value(i));
        }
        self.stack.push(newel);
    }

    fn end_element(&mut self, _namespace_uri: &str, _local_name: &str, _qualified_name: &str) {
        let el = self
            .stack
            .pop()
            .expect("TreeHandler invariant: endElement without startElement");
        self.stack
            .last_mut()
            .expect("TreeHandler invariant: document element missing")
            .add_child(Rc::new(el));
    }

    fn characters(&mut self, text: &[u8], start: i32, length: i32) {
        self.stack
            .last_mut()
            .expect("TreeHandler invariant: document element missing")
            .add_content(text, start, length);
    }

    fn ignorable_whitespace(&mut self, _text: &[u8], _start: i32, _length: i32) {}
    fn processing_instruction(&mut self, _target: &str, _data: &str) {}
    fn set_version(&mut self, _val: &[u8]) {}
    fn set_encoding(&mut self, _val: &[u8]) {}
    fn skipped_entity(&mut self, _name: &str) {}

    fn set_error(&mut self, errmsg: &str) {
        self.error = errmsg.to_string();
    }
}

// ---------------------------------------------------------------------------
// DocumentStorage
// ---------------------------------------------------------------------------

/// A container for parsed XML documents.
///
/// This holds multiple XML documents that have already been parsed.
/// Documents can be put in this container, either by handing it raw bytes
/// via [`DocumentStorage::parse_document`] or a filename via
/// [`DocumentStorage::open_document`].  If they are explicitly registered,
/// specific XML Elements can be looked up by name via
/// [`DocumentStorage::get_tag`].
#[derive(Default)]
pub struct DocumentStorage {
    /// The list of documents held by this container
    doclist: Vec<Document>,
    /// The map from name to registered XML elements
    tagmap: BTreeMap<String, Rc<Element>>,
}

impl DocumentStorage {
    /// Construct an empty container.
    pub fn new() -> Self {
        Self::default()
    }

    /// Parse an XML document from the given bytes.
    ///
    /// Parsing starts immediately, attempting to make an in-memory DOM tree.
    /// `Err(KunaError::Decoder)` for any parsing error (C++ throws an
    /// "XmlException", i.e. `DecoderError`).  On error nothing is added to
    /// the storage (the C++ version leaves an inert null slot in `doclist`).
    pub fn parse_document(&mut self, s: &[u8]) -> KunaResult<&Document> {
        let doc = xml_tree(s)?;
        self.doclist.push(doc);
        Ok(self.doclist.last().expect("just pushed"))
    }

    /// Open and parse an XML file.
    ///
    /// The given filename is opened on the local filesystem and an attempt is
    /// made to parse its contents into an in-memory DOM tree.
    /// `Err(KunaError::Decoder)` with explain
    /// `"Unable to open xml document <filename>"` if the file cannot be read.
    pub fn open_document(&mut self, filename: &str) -> KunaResult<&Document> {
        let bytes = std::fs::read(filename)
            .map_err(|_| KunaError::decoder(format!("Unable to open xml document {filename}")))?;
        self.parse_document(&bytes)
    }

    /// Register the given XML Element object under its tag name.
    ///
    /// Only one Element can be stored on \b this object per tag name (a
    /// later registration replaces the earlier, as the C++ `map` assignment
    /// does).
    pub fn register_tag(&mut self, el: &Rc<Element>) {
        self.tagmap.insert(el.get_name().to_string(), Rc::clone(el));
    }

    /// Retrieve a registered XML Element by name; `None` if there is no
    /// matching registered element (C++ returns a null pointer).
    pub fn get_tag(&self, nm: &str) -> Option<&Element> {
        self.tagmap.get(nm).map(|rc| rc.as_ref())
    }
}

// ---------------------------------------------------------------------------
// XmlScan — the XML character scanner (xml.y:33-104, 222-449)
// ---------------------------------------------------------------------------

/// Modes of the scanner (`XmlScan::mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    CharData,
    CData,
    AttValueSingle,
    AttValueDouble,
    Comment,
    CharRef,
    Name,
    SName,
    Single,
}

/// The XML character scanner.
///
/// Tokenize a byte stream suitably for the main XML parser.  The scanner
/// expects an ASCII or UTF-8 encoding.  Characters in XML tag and attribute
/// names are restricted to ASCII "letters", but extended UTF-8 characters can
/// be used in any other character data: attribute values, content, comments.
///
/// Transcription notes: the C++ scanner reads `char` (signed on the oracle
/// platform) into an `int4` lookahead, so bytes >= 0x80 appear as *negative*
/// values; `getxmlchar` injects a synthetic `'\n'` when the stream ends (or
/// when a NUL byte is read) and `-1` thereafter.  Both behaviors are
/// reproduced exactly.
struct XmlScan<'a> {
    /// The current scanning mode
    curmode: Mode,
    /// The bytes being scanned (replaces the C++ `istream`)
    input: &'a [u8],
    /// Index of the next byte to pull from `input`
    inpos: usize,
    /// Lookahead into the byte stream
    lookahead: [i32; 4],
    /// Current position in the lookahead buffer
    pos: usize,
    /// Has end of stream been reached
    endofstream: bool,
}

/// A scanned token: the token code (byte value, or one of the `*_TOK`
/// constants) plus the token string for codes > 255 (C++ `yylval.str`).
type ScanToken = (i32, Option<Vec<u8>>);

impl<'a> XmlScan<'a> {
    /// Construct scanner given the input bytes.
    fn new(input: &'a [u8]) -> Self {
        let mut scan = XmlScan {
            curmode: Mode::Single,
            input,
            inpos: 0,
            lookahead: [0; 4],
            pos: 0,
            endofstream: false,
        };
        // Fill lookahead buffer (return values discarded, as in C++)
        scan.getxmlchar();
        scan.getxmlchar();
        scan.getxmlchar();
        scan.getxmlchar();
        scan
    }

    /// Set the scanning mode.
    fn setmode(&mut self, m: Mode) {
        self.curmode = m;
    }

    /// Get the next byte in the stream.
    ///
    /// Maintain a lookahead of 4 bytes at all times so that we can check for
    /// special XML character sequences without consuming.
    fn getxmlchar(&mut self) -> i32 {
        let ret = self.lookahead[self.pos];
        if !self.endofstream {
            match self.input.get(self.inpos) {
                // C++ reads into a (signed) char: s.get(c); eof or '\0' ends
                // the stream with a synthetic '\n', otherwise the *signed*
                // value is buffered.
                Some(&b) if b != 0 => {
                    self.lookahead[self.pos] = i32::from(b as i8); // signed char semantics
                    self.inpos += 1;
                }
                _ => {
                    self.endofstream = true;
                    self.lookahead[self.pos] = ch(b'\n');
                }
            }
        } else {
            self.lookahead[self.pos] = -1;
        }
        self.pos = (self.pos + 1) & 3;
        ret
    }

    /// Peek at the next (i-th) byte without consuming.
    fn next(&self, i: usize) -> i32 {
        self.lookahead[(self.pos + i) & 3]
    }

    /// Is the given byte a \e letter.
    fn is_letter(val: i32) -> bool {
        (0x41..=0x5a).contains(&val) || (0x61..=0x7a).contains(&val)
    }

    /// Is the given byte/character the valid start of an XML name.
    fn is_initial_name_char(val: i32) -> bool {
        Self::is_letter(val) || val == ch(b'_') || val == ch(b':')
    }

    /// Is the given byte/character valid for an XML name.
    fn is_name_char(val: i32) -> bool {
        Self::is_letter(val)
            || (ch(b'0')..=ch(b'9')).contains(&val)
            || val == ch(b'.')
            || val == ch(b'-')
            || val == ch(b'_')
            || val == ch(b':')
    }

    /// Is the given byte/character valid as an XML character.
    fn is_char(val: i32) -> bool {
        // Negative values (bytes >= 0x80 under signed char, or end of
        // stream) fail this test, exactly as in the C++ oracle build.
        val >= 0x20 || val == 0xd || val == 0xa || val == 0x9
    }

    /// Scan for the next token in Single Character mode.
    fn scan_single(&mut self) -> ScanToken {
        let res = self.getxmlchar();
        if res == ch(b'<') {
            if Self::is_initial_name_char(self.next(0)) {
                return (ELEMBRACE_TOK, None);
            }
            return (COMMBRACE_TOK, None);
        }
        (res, None)
    }

    /// Scan for the next token in Character Data mode.
    fn scan_char_data(&mut self) -> ScanToken {
        let mut lvalue: Vec<u8> = Vec::new();

        while self.next(0) != -1 {
            // look for '<' '&' or ']]>'
            if self.next(0) == ch(b'<') {
                break;
            }
            if self.next(0) == ch(b'&') {
                break;
            }
            if self.next(0) == ch(b']') && self.next(1) == ch(b']') && self.next(2) == ch(b'>') {
                break;
            }
            lvalue.push(self.getxmlchar() as u8); // (char) low byte, as C++ string +=
        }
        if lvalue.is_empty() {
            return self.scan_single();
        }
        (CHARDATA_TOK, Some(lvalue))
    }

    /// Scan for the next token in CDATA mode.
    fn scan_cdata(&mut self) -> ScanToken {
        let mut lvalue: Vec<u8> = Vec::new();

        while self.next(0) != -1 {
            // Look for "]]>" and non-Char
            if self.next(0) == ch(b']') && self.next(1) == ch(b']') && self.next(2) == ch(b'>') {
                break;
            }
            if !Self::is_char(self.next(0)) {
                break;
            }
            lvalue.push(self.getxmlchar() as u8); // cast: (char) low byte, as C++ string +=
        }
        (CDATA_TOK, Some(lvalue)) // CData can be empty
    }

    /// Scan for the next token in Character Reference mode.
    fn scan_char_ref(&mut self) -> ScanToken {
        let mut lvalue: Vec<u8> = Vec::new();
        if self.next(0) == ch(b'x') {
            lvalue.push(self.getxmlchar() as u8); // cast: (char) low byte, as C++ string +=
            while self.next(0) != -1 {
                let v = self.next(0);
                if v < ch(b'0') {
                    break;
                }
                if v > ch(b'9') && v < ch(b'A') {
                    break;
                }
                if v > ch(b'F') && v < ch(b'a') {
                    break;
                }
                if v > ch(b'f') {
                    break;
                }
                lvalue.push(self.getxmlchar() as u8); // cast: (char) low byte, as C++ string +=
            }
            if lvalue.len() == 1 {
                return (ch(b'x'), None); // Must be at least 1 hex digit
            }
        } else {
            while self.next(0) != -1 {
                let v = self.next(0);
                if v < ch(b'0') {
                    break;
                }
                if v > ch(b'9') {
                    break;
                }
                lvalue.push(self.getxmlchar() as u8); // cast: (char) low byte, as C++ string +=
            }
            if lvalue.is_empty() {
                return self.scan_single();
            }
        }
        (CHARREF_TOK, Some(lvalue))
    }

    /// Scan for the next token in Attribute Value mode.
    fn scan_att_value(&mut self, quote: i32) -> ScanToken {
        let mut lvalue: Vec<u8> = Vec::new();
        while self.next(0) != -1 {
            if self.next(0) == quote {
                break;
            }
            if self.next(0) == ch(b'<') {
                break;
            }
            if self.next(0) == ch(b'&') {
                break;
            }
            lvalue.push(self.getxmlchar() as u8); // cast: (char) low byte, as C++ string +=
        }
        if lvalue.is_empty() {
            return self.scan_single();
        }
        (ATTVALUE_TOK, Some(lvalue))
    }

    /// Scan for the next token in Comment mode.
    fn scan_comment(&mut self) -> ScanToken {
        let mut lvalue: Vec<u8> = Vec::new();

        while self.next(0) != -1 {
            if self.next(0) == ch(b'-') && self.next(1) == ch(b'-') {
                break;
            }
            if !Self::is_char(self.next(0)) {
                break;
            }
            lvalue.push(self.getxmlchar() as u8); // cast: (char) low byte, as C++ string +=
        }
        (COMMENT_TOK, Some(lvalue))
    }

    /// Scan a Name or return single non-name character.
    fn scan_name(&mut self) -> ScanToken {
        if !Self::is_initial_name_char(self.next(0)) {
            return self.scan_single();
        }
        // cast: (char) low byte, as C++ string +=
        let mut lvalue: Vec<u8> = vec![self.getxmlchar() as u8];
        while self.next(0) != -1 {
            if !Self::is_name_char(self.next(0)) {
                break;
            }
            lvalue.push(self.getxmlchar() as u8); // cast: (char) low byte, as C++ string +=
        }
        (NAME_TOK, Some(lvalue))
    }

    /// Scan Name, allow white space before.
    fn scan_sname(&mut self) -> ScanToken {
        let mut whitecount = 0;
        while is_whitespace_tok(self.next(0)) {
            whitecount += 1;
            self.getxmlchar();
        }
        if !Self::is_initial_name_char(self.next(0)) {
            // First non-whitespace is not Name char
            if whitecount > 0 {
                return (ch(b' '), None);
            }
            return self.scan_single();
        }
        // cast: (char) low byte, as C++ string +=
        let mut lvalue: Vec<u8> = vec![self.getxmlchar() as u8];
        while self.next(0) != -1 {
            if !Self::is_name_char(self.next(0)) {
                break;
            }
            lvalue.push(self.getxmlchar() as u8); // cast: (char) low byte, as C++ string +=
        }
        if whitecount > 0 {
            return (SNAME_TOK, Some(lvalue));
        }
        (NAME_TOK, Some(lvalue))
    }

    /// Get the next token.  The mode resets to `Single` before every scan
    /// unless an action re-arms it, exactly as `XmlScan::nexttoken`.
    fn nexttoken(&mut self) -> ScanToken {
        let mymode = self.curmode;
        self.curmode = Mode::Single;
        match mymode {
            Mode::CharData => self.scan_char_data(),
            Mode::CData => self.scan_cdata(),
            Mode::AttValueSingle => self.scan_att_value(ch(b'\'')),
            Mode::AttValueDouble => self.scan_att_value(ch(b'"')),
            Mode::Comment => self.scan_comment(),
            Mode::CharRef => self.scan_char_ref(),
            Mode::Name => self.scan_name(),
            Mode::SName => self.scan_sname(),
            Mode::Single => self.scan_single(),
        }
    }
}

// ---------------------------------------------------------------------------
// Grammar action helpers (xml.y:451-502)
// ---------------------------------------------------------------------------

/// Send character data to the ContentHandler (`print_content`, xml.y:451):
/// an all-whitespace run is reported as ignorable whitespace.
fn print_content(handler: &mut dyn ContentHandler, s: &[u8]) {
    let mut i = 0usize;
    while i < s.len() {
        match s[i] {
            b' ' | b'\n' | b'\r' | b'\t' => i += 1,
            _ => break,
        }
    }
    // cast: size_t -> int4, as the C++ `str.size()` call arguments
    if i == s.len() {
        handler.ignorable_whitespace(s, 0, s.len() as i32);
    } else {
        handler.characters(s, 0, s.len() as i32);
    }
}

/// Convert an XML entity to its equivalent character (`convertEntityRef`).
/// Unknown entities yield -1, which the actions append as byte 0xFF.
fn convert_entity_ref(r: &[u8]) -> i32 {
    match r {
        b"lt" => ch(b'<'),
        b"amp" => ch(b'&'),
        b"gt" => ch(b'>'),
        b"quot" => ch(b'"'),
        b"apos" => ch(b'\''),
        _ => -1,
    }
}

/// Convert an XML character reference to its equivalent character
/// (`convertCharRef`).  The C++ accumulates into an `int4` with no overflow
/// guard; transcribed with wrapping ops per ADR 0003.
fn convert_char_ref(r: &[u8]) -> i32 {
    let (start, mult): (usize, i32) = if r[0] == b'x' { (1, 16) } else { (0, 10) };
    let mut val: i32 = 0;
    for &b in &r[start..] {
        // C++ reads the (signed) char; the scanner restricts these bytes to
        // ASCII [0-9A-Fa-f] so sign extension cannot trigger here.
        let c = i32::from(b as i8);
        let cur = if c <= ch(b'9') {
            c - ch(b'0')
        } else if c <= ch(b'F') {
            10 + c - ch(b'A')
        } else {
            10 + c - ch(b'a')
        };
        val = val.wmul(mult).wadd(cur);
    }
    val
}

// ---------------------------------------------------------------------------
// The parser — hand-written replacement for the bison automaton (LOSS-006)
// ---------------------------------------------------------------------------
//
// Faithfulness notes: the bison grammar arms the scanner mode inside
// reduction actions that all fire as *default reductions* (no lookahead is
// fetched first), so a recursive parser that sets the mode immediately
// before each fetch consumes the byte stream identically.  The shift/reduce
// conflicts (`%expect 8`) resolve as shifts: whitespace runs extend `S`
// greedily, and `<?` followed by `x` at the very start of the document is
// committed to the XML declaration.  bison normalizes any token <= 0 to
// `$end`, which `fetch` reproduces.

struct Parser<'a, 'b> {
    scan: XmlScan<'a>,
    handler: &'b mut dyn ContentHandler,
}

impl Parser<'_, '_> {
    /// Pull the next token, applying bison's `yychar <= YYEOF` => `$end`
    /// normalization (a raw 0xFF byte scans as -1 and is likewise `$end`).
    fn fetch(&mut self) -> ScanToken {
        let (tok, lval) = self.scan.nexttoken();
        if tok <= 0 {
            return (TOK_EOF, None);
        }
        (tok, lval)
    }

    /// Require the next token to be the single character `c`.
    fn expect_char(&mut self, c: u8) -> Result<(), String> {
        let (t, _) = self.fetch();
        if t != ch(c) {
            return Err(SYNTAX_ERROR.to_string());
        }
        Ok(())
    }

    /// `document: element Misc | prolog element Misc` (xml.y:141-142).
    fn parse(&mut self) -> Result<(), String> {
        // --- prolog: prologpre [doctypepro] (xml.y:166-188) ---
        // have_prologpre: at least one prologpre item (XMLDecl or Misc) seen.
        // The XML declaration is only derivable as the *first* prologpre
        // item, and doctypedecl only *after* a prologpre.
        let mut have_prologpre = false;
        let mut tok = self.fetch();
        loop {
            let t = tok.0;
            if t == ELEMBRACE_TOK {
                break; // the root element begins
            }
            if is_whitespace_tok(t) {
                // Misc: S (whitespace absorbed greedily — the shift-preferred
                // resolution of the S conflicts)
                have_prologpre = true;
                tok = self.fetch();
                continue;
            }
            if t == COMMBRACE_TOK {
                let (t2, _) = self.fetch();
                if t2 == ch(b'!') {
                    let (t3, _) = self.fetch();
                    if t3 == ch(b'-') {
                        // commentstart: COMMBRACE '!' '-' '-' (xml.y:159)
                        self.expect_char(b'-')?;
                        self.parse_comment_tail()?;
                        have_prologpre = true;
                        tok = self.fetch();
                        continue;
                    }
                    if t3 == ch(b'D') && have_prologpre {
                        // doctypedecl: COMMBRACE '!' 'D' 'O' 'C' 'T' 'Y' 'P' 'E'
                        // (xml.y:174) — reachable only after a prologpre;
                        // a leading <!DOCTYPE is a plain syntax error.
                        for &c in b"OCTYPE" {
                            self.expect_char(c)?;
                        }
                        return Err("DTD's not supported".to_string());
                    }
                    return Err(SYNTAX_ERROR.to_string());
                }
                if t2 == ch(b'?') {
                    if !have_prologpre {
                        // Initial position: xmldeclstart vs PI — the bison
                        // shift/reduce conflict resolves as shift on 'x'.
                        let (t3, _) = self.fetch();
                        if t3 == ch(b'x') {
                            // xmldeclstart: COMMBRACE '?' 'x' 'm' 'l' VersionInfo
                            self.expect_char(b'm')?;
                            self.expect_char(b'l')?;
                            self.parse_xmldecl_tail()?;
                            have_prologpre = true;
                            tok = self.fetch();
                            continue;
                        }
                    }
                    // PI: COMMBRACE '?' { yyerror(...); YYERROR; } (xml.y:161)
                    return Err("Processing instructions are not supported".to_string());
                }
                return Err(SYNTAX_ERROR.to_string());
            }
            return Err(SYNTAX_ERROR.to_string());
        }

        // --- the root element (ELEMBRACE consumed) ---
        self.parse_element()?;

        // --- exactly ONE trailing Misc, then $end (document: element Misc).
        // The scanner's synthetic '\n' guarantees at least one whitespace
        // token after the last real byte, so a document ending in a comment
        // can never be accepted (faithful upstream quirk). ---
        let (t, _) = self.fetch();
        if is_whitespace_tok(t) {
            let mut t2 = self.fetch().0;
            while is_whitespace_tok(t2) {
                t2 = self.fetch().0;
            }
            if t2 != TOK_EOF {
                return Err(SYNTAX_ERROR.to_string());
            }
        } else if t == COMMBRACE_TOK {
            let (t2, _) = self.fetch();
            if t2 == ch(b'?') {
                return Err("Processing instructions are not supported".to_string());
            }
            if t2 != ch(b'!') {
                return Err(SYNTAX_ERROR.to_string());
            }
            self.expect_char(b'-')?;
            self.expect_char(b'-')?;
            self.parse_comment_tail()?;
            if self.fetch().0 != TOK_EOF {
                return Err(SYNTAX_ERROR.to_string());
            }
        } else {
            return Err(SYNTAX_ERROR.to_string());
        }
        Ok(())
    }

    /// `Comment: commentstart COMMENT '-' '-' '>'` with `commentstart`
    /// already consumed; the comment text is discarded (xml.y:160).
    fn parse_comment_tail(&mut self) -> Result<(), String> {
        // commentstart action: setmode(CommentMode)
        self.scan.setmode(Mode::Comment);
        let (t, _lval) = self.fetch();
        if t != COMMENT_TOK {
            return Err(SYNTAX_ERROR.to_string());
        }
        self.expect_char(b'-')?;
        self.expect_char(b'-')?;
        self.expect_char(b'>')?;
        Ok(())
    }

    /// Rest of the XML declaration after `<?xml`:
    /// `VersionInfo [EncodingDecl] [S] '?' '>'` (xml.y:182-188).
    fn parse_xmldecl_tail(&mut self) -> Result<(), String> {
        // VersionInfo: S 'v' 'e' 'r' 's' 'i' 'o' 'n' Eq AttValue (xml.y:182)
        let mut t = self.fetch().0;
        if !is_whitespace_tok(t) {
            return Err(SYNTAX_ERROR.to_string());
        }
        while is_whitespace_tok(t) {
            t = self.fetch().0;
        }
        if t != ch(b'v') {
            return Err(SYNTAX_ERROR.to_string());
        }
        for &c in b"ersion" {
            self.expect_char(c)?;
        }
        let q = self.parse_eq()?;
        let version = self.parse_att_value(q)?;
        self.handler.set_version(&version);

        // XMLDecl: xmldeclstart ['?' '>' | S '?' '>' | EncodingDecl '?' '>'
        //          | EncodingDecl S '?' '>'] (xml.y:185-188)
        let mut t = self.fetch().0;
        let mut had_ws = false;
        while is_whitespace_tok(t) {
            had_ws = true;
            t = self.fetch().0;
        }
        if had_ws && t == ch(b'e') {
            // EncodingDecl: S 'e' 'n' 'c' 'o' 'd' 'i' 'n' 'g' Eq AttValue
            // (xml.y:183) — the leading S is required.
            for &c in b"ncoding" {
                self.expect_char(c)?;
            }
            let q = self.parse_eq()?;
            let encoding = self.parse_att_value(q)?;
            self.handler.set_encoding(&encoding);
            t = self.fetch().0;
            while is_whitespace_tok(t) {
                t = self.fetch().0;
            }
        }
        if t != ch(b'?') {
            return Err(SYNTAX_ERROR.to_string());
        }
        self.expect_char(b'>')?;
        Ok(())
    }

    /// `Eq: '=' | S '=' | Eq S` (xml.y:175-177): whitespace around `=`,
    /// absorbed greedily (shift-preferred).  Returns the first token *after*
    /// the Eq — the attribute-value opening quote in valid input.
    fn parse_eq(&mut self) -> Result<i32, String> {
        let mut t = self.fetch().0;
        while is_whitespace_tok(t) {
            t = self.fetch().0;
        }
        if t != ch(b'=') {
            return Err(SYNTAX_ERROR.to_string());
        }
        t = self.fetch().0;
        while is_whitespace_tok(t) {
            t = self.fetch().0;
        }
        Ok(t)
    }

    /// `AttValue: attsinglemid '\'' | attdoublemid '"'` (xml.y:150-157).
    /// `open_tok` is the (already consumed) opening quote token.
    fn parse_att_value(&mut self, open_tok: i32) -> Result<Vec<u8>, String> {
        let mode = if open_tok == ch(b'\'') {
            Mode::AttValueSingle
        } else if open_tok == ch(b'"') {
            Mode::AttValueDouble
        } else {
            return Err(SYNTAX_ERROR.to_string());
        };
        let mut buf: Vec<u8> = Vec::new();
        loop {
            // each attsinglemid/attdoublemid action re-arms the value mode
            self.scan.setmode(mode);
            let (t, lval) = self.fetch();
            if t == ATTVALUE_TOK {
                buf.extend_from_slice(&lval.expect("scanner invariant: ATTVALUE carries lvalue"));
            } else if t == open_tok {
                return Ok(buf);
            } else if t == ch(b'&') {
                let v = self.parse_reference()?;
                // C++ `*$$ += $2`: int4 -> char truncation keeps the low byte
                buf.push(v as u8);
            } else {
                // raw '<' (scanned as a brace token), EOF, ... — all invalid
                return Err(SYNTAX_ERROR.to_string());
            }
        }
    }

    /// `Reference: EntityRef | CharRef` (xml.y:213-219); the leading `&` is
    /// already consumed.  Returns the converted character value as C++
    /// `int4` (-1 for an unknown entity).
    fn parse_reference(&mut self) -> Result<i32, String> {
        // refstart action: setmode(NameMode) (xml.y:216)
        self.scan.setmode(Mode::Name);
        let (t, lval) = self.fetch();
        if t == NAME_TOK {
            // EntityRef: refstart NAME ';' (xml.y:219)
            self.expect_char(b';')?;
            Ok(convert_entity_ref(
                &lval.expect("scanner invariant: NAME carries lvalue"),
            ))
        } else if t == ch(b'#') {
            // charrefstart: refstart '#' { setmode(CharRefMode) } (xml.y:217)
            self.scan.setmode(Mode::CharRef);
            let (t2, lv2) = self.fetch();
            if t2 != CHARREF_TOK {
                return Err(SYNTAX_ERROR.to_string());
            }
            // CharRef: charrefstart CHARREF ';' (xml.y:218)
            self.expect_char(b';')?;
            Ok(convert_char_ref(
                &lv2.expect("scanner invariant: CHARREF carries lvalue"),
            ))
        } else {
            Err(SYNTAX_ERROR.to_string())
        }
    }

    /// Parse one complete element (the leading ELEMBRACE already consumed),
    /// iteratively over nesting via an explicit open-element stack.
    fn parse_element(&mut self) -> Result<(), String> {
        // Names of the currently open (STag'd but not yet ETag'd) elements.
        // C++ keeps the equivalent state as Attributes* on the bison value
        // stack; only the element name survives until endElement.
        let mut open: Vec<String> = Vec::new();
        'new_element: loop {
            // elemstart: ELEMBRACE { setmode(NameMode) } (xml.y:158)
            self.scan.setmode(Mode::Name);
            let (t, lval) = self.fetch();
            if t != NAME_TOK {
                return Err(SYNTAX_ERROR.to_string());
            }
            let name_bytes = lval.expect("scanner invariant: NAME carries lvalue");
            let name = String::from_utf8(name_bytes)
                .expect("scanner invariant: XML names are ASCII");
            let mut atts = Attributes::new(name);

            // stagstart: elemstart NAME | stagstart SAttribute (xml.y:198-199)
            // — SNameMode is armed before every token in this loop.
            let empty_elem: bool;
            loop {
                self.scan.setmode(Mode::SName);
                let (t, lval) = self.fetch();
                if t == SNAME_TOK {
                    // SAttribute: SNAME Eq AttValue (xml.y:200)
                    let aname_bytes = lval.expect("scanner invariant: SNAME carries lvalue");
                    let aname = String::from_utf8(aname_bytes)
                        .expect("scanner invariant: XML names are ASCII");
                    let q = self.parse_eq()?;
                    let aval = self.parse_att_value(q)?;
                    atts.add_attribute(aname, aval);
                } else if t == ch(b'>') {
                    // STag: stagstart '>' (xml.y:193)
                    empty_elem = false;
                    break;
                } else if t == ch(b'/') {
                    // EmptyElemTag: stagstart '/' '>' (xml.y:195)
                    self.expect_char(b'>')?;
                    empty_elem = true;
                    break;
                } else if t == ch(b' ') {
                    // scanSName consumed a whole whitespace run followed by a
                    // non-name character: grammar S in STag/EmptyElemTag.
                    // The next character is non-whitespace by construction.
                    let (t2, _) = self.fetch();
                    if t2 == ch(b'>') {
                        empty_elem = false; // STag: stagstart S '>'
                        break;
                    }
                    if t2 == ch(b'/') {
                        self.expect_char(b'>')?; // EmptyElemTag: stagstart S '/' '>'
                        empty_elem = true;
                        break;
                    }
                    return Err(SYNTAX_ERROR.to_string());
                } else {
                    // includes NAME: an attribute without preceding
                    // whitespace is a syntax error, as in bison
                    return Err(SYNTAX_ERROR.to_string());
                }
            }

            // STag/EmptyElemTag action: handler->startElement (xml.y:193-196)
            self.handler.start_element(
                BOGUS_URI,
                atts.get_elem_name(),
                atts.get_elem_name(),
                &atts,
            );
            if empty_elem {
                // element: EmptyElemTag { handler->endElement } (xml.y:190)
                self.handler
                    .end_element(BOGUS_URI, atts.get_elem_name(), atts.get_elem_name());
                if open.is_empty() {
                    return Ok(()); // the root element was empty
                }
                // fall through into the enclosing element's content loop
            } else {
                open.push(atts.elementname);
            }

            // content loop of the innermost open element (xml.y:205-211);
            // every content action re-arms CharDataMode before the next token
            loop {
                self.scan.setmode(Mode::CharData);
                let (t, lval) = self.fetch();
                if t == CHARDATA_TOK {
                    // content CHARDATA { print_content($2) } (xml.y:206)
                    print_content(
                        &mut *self.handler,
                        &lval.expect("scanner invariant: CHARDATA carries lvalue"),
                    );
                } else if t == ELEMBRACE_TOK {
                    // content element (xml.y:207)
                    continue 'new_element;
                } else if t == ch(b'&') {
                    // content Reference: a single converted char (xml.y:208)
                    let v = self.parse_reference()?;
                    print_content(&mut *self.handler, &[v as u8]);
                } else if t == COMMBRACE_TOK {
                    let (t2, _) = self.fetch();
                    if t2 == ch(b'/') {
                        // etagbrace: COMMBRACE '/' { setmode(NameMode) } (xml.y:201)
                        self.scan.setmode(Mode::Name);
                        let (t3, _etag_name) = self.fetch();
                        if t3 != NAME_TOK {
                            return Err(SYNTAX_ERROR.to_string());
                        }
                        // NOTE: the closing tag's name is NOT compared with
                        // the opening tag's (xml.y:191 discards $3).
                        // ETag: etagbrace NAME ['S'] '>' (xml.y:202-203)
                        let mut t4 = self.fetch().0;
                        while is_whitespace_tok(t4) {
                            t4 = self.fetch().0;
                        }
                        if t4 != ch(b'>') {
                            return Err(SYNTAX_ERROR.to_string());
                        }
                        let nm = open
                            .pop()
                            .expect("parser invariant: ETag with no open element");
                        self.handler.end_element(BOGUS_URI, &nm, &nm);
                        if open.is_empty() {
                            return Ok(()); // the root element is closed
                        }
                        // now in the parent's content loop
                    } else if t2 == ch(b'!') {
                        let (t3, _) = self.fetch();
                        if t3 == ch(b'-') {
                            // content Comment (xml.y:211)
                            self.expect_char(b'-')?;
                            self.parse_comment_tail()?;
                        } else if t3 == ch(b'[') {
                            // CDStart: COMMBRACE '!' '[' 'C' 'D' 'A' 'T' 'A' '['
                            // (xml.y:163)
                            for &c in b"CDATA[" {
                                self.expect_char(c)?;
                            }
                            self.scan.setmode(Mode::CData);
                            let (t4, lv4) = self.fetch();
                            if t4 != CDATA_TOK {
                                return Err(SYNTAX_ERROR.to_string());
                            }
                            // CDEnd: ']' ']' '>' (xml.y:164)
                            self.expect_char(b']')?;
                            self.expect_char(b']')?;
                            self.expect_char(b'>')?;
                            // content CDSect { print_content($2) } (xml.y:209)
                            print_content(
                                &mut *self.handler,
                                &lv4.expect("scanner invariant: CDATA carries lvalue"),
                            );
                        } else {
                            return Err(SYNTAX_ERROR.to_string());
                        }
                    } else if t2 == ch(b'?') {
                        // content PI -> always an error (xml.y:161)
                        return Err("Processing instructions are not supported".to_string());
                    } else {
                        return Err(SYNTAX_ERROR.to_string());
                    }
                } else {
                    // ']' (a stray "]]>" in content), EOF, ... — all invalid
                    return Err(SYNTAX_ERROR.to_string());
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Public parse entry points
// ---------------------------------------------------------------------------

/// Start-up the XML parser given input bytes and a handler.
///
/// This runs the low-level XML parser.  Returns 0 if there is no error
/// during parsing or a (non-zero) error condition (in which case the error
/// message was delivered to [`ContentHandler::set_error`]), matching the C++
/// `xml_parse` / bison `yyparse` contract.  (The C++ `dbg` trace parameter
/// is not ported.)
pub fn xml_parse(input: &[u8], handler: &mut dyn ContentHandler) -> i32 {
    let mut parser = Parser { scan: XmlScan::new(input), handler };
    parser.handler.start_document();
    match parser.parse() {
        Ok(()) => {
            parser.handler.end_document();
            0
        }
        Err(msg) => {
            parser.handler.set_error(&msg);
            1
        }
    }
}

/// Parse the given XML bytes into an in-memory document.
///
/// The input is parsed using the standard [`TreeHandler`] for producing an
/// in-memory DOM representation of the XML document.
/// `Err(KunaError::Decoder)` carrying the parser's error message on failure
/// (C++ throws `DecoderError`).
pub fn xml_tree(input: &[u8]) -> KunaResult<Document> {
    let mut handle = TreeHandler::new();
    if 0 != xml_parse(input, &mut handle) {
        return Err(KunaError::decoder(handle.get_error()));
    }
    Ok(handle.into_document())
}

/// Send the given bytes to a stream, escaping characters with special XML
/// meaning (`xml_escape`).
///
/// This makes the following character substitutions:
///   - `<` => `&lt;`
///   - `>` => `&gt;`
///   - `&` => `&amp;`
///   - `"` => `&quot;`
///   - `'` => `&apos;`
///
/// (The C++ version stops at a NUL terminator; the slice length is the
/// boundary here.)
pub fn xml_escape(s: &mut Vec<u8>, str_: &[u8]) {
    for &b in str_ {
        match b {
            b'<' => s.extend_from_slice(b"&lt;"),
            b'>' => s.extend_from_slice(b"&gt;"),
            b'&' => s.extend_from_slice(b"&amp;"),
            b'"' => s.extend_from_slice(b"&quot;"),
            b'\'' => s.extend_from_slice(b"&apos;"),
            _ => s.push(b),
        }
    }
}

// Some helper functions for writing XML documents directly to a stream

/// Output an XML attribute name/value pair to stream (`a_v`).
pub fn a_v(s: &mut Vec<u8>, attr: &str, val: &[u8]) {
    s.push(b' ');
    s.extend_from_slice(attr.as_bytes());
    s.extend_from_slice(b"=\"");
    xml_escape(s, val);
    s.push(b'"');
}

/// Output the given signed integer (decimal) as an XML attribute value
/// (`a_v_i`; C++ `intb` -> `i64`).
pub fn a_v_i(s: &mut Vec<u8>, attr: &str, val: i64) {
    s.push(b' ');
    s.extend_from_slice(attr.as_bytes());
    s.extend_from_slice(b"=\"");
    s.extend_from_slice(format!("{val}").as_bytes());
    s.push(b'"');
}

/// Output the given unsigned integer (`0x` hex) as an XML attribute value
/// (`a_v_u`; C++ `uintb` -> `u64`).
pub fn a_v_u(s: &mut Vec<u8>, attr: &str, val: u64) {
    s.push(b' ');
    s.extend_from_slice(attr.as_bytes());
    s.extend_from_slice(b"=\"0x");
    s.extend_from_slice(format!("{val:x}").as_bytes());
    s.push(b'"');
}

/// Output the given boolean value as an XML attribute (`a_v_b`).
pub fn a_v_b(s: &mut Vec<u8>, attr: &str, val: bool) {
    s.push(b' ');
    s.extend_from_slice(attr.as_bytes());
    s.extend_from_slice(b"=\"");
    s.extend_from_slice(if val { b"true".as_slice() } else { b"false".as_slice() });
    s.push(b'"');
}

/// Read an XML attribute value as a boolean (`xml_readbool`).
///
/// This method is intended to recognize the strings "true", "yes", and "1"
/// as a \b true value.  Anything else is returned as \b false.
pub fn xml_readbool(attr: &[u8]) -> bool {
    if attr.is_empty() {
        return false;
    }
    let firstc = attr[0];
    if firstc == b't' {
        return true;
    }
    if firstc == b'1' {
        return true;
    }
    if firstc == b'y' {
        return true; // For backward compatibility
    }
    false
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../..")
            .canonicalize()
            .expect("repo root")
    }

    /// Parse and unwrap a well-formed document.
    fn parse_ok(input: &str) -> Document {
        xml_tree(input.as_bytes()).unwrap_or_else(|e| panic!("expected Ok, got: {e}"))
    }

    /// Parse expecting failure; return the DecoderError explain string.
    fn parse_err(input: &[u8]) -> String {
        match xml_tree(input) {
            Err(KunaError::Decoder { explain }) => explain,
            Err(other) => panic!("expected KunaError::Decoder, got {other:?}"),
            Ok(doc) => panic!(
                "expected parse failure, got document with root <{}>",
                doc.get_root().get_name()
            ),
        }
    }

    /// Extract the root tag name straight from the raw bytes (skipping the
    /// XML declaration and comments), independently of the parser under test.
    fn raw_root_tag(bytes: &[u8]) -> String {
        let mut i = 0usize;
        loop {
            assert!(i < bytes.len(), "no root tag found in raw bytes");
            let b = bytes[i];
            if b.is_ascii_whitespace() {
                i += 1;
            } else if bytes[i..].starts_with(b"<!--") {
                let end = find_sub(bytes, b"-->", i).expect("unterminated comment");
                i = end + 3;
            } else if bytes[i..].starts_with(b"<?") {
                let end = find_sub(bytes, b"?>", i).expect("unterminated decl");
                i = end + 2;
            } else if b == b'<' {
                let mut j = i + 1;
                while j < bytes.len()
                    && (bytes[j].is_ascii_alphanumeric() || b"._:-".contains(&bytes[j]))
                {
                    j += 1;
                }
                return String::from_utf8(bytes[i + 1..j].to_vec()).unwrap();
            } else {
                panic!("unexpected raw byte {b:#x} before root tag");
            }
        }
    }

    fn find_sub(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
        haystack[from..]
            .windows(needle.len())
            .position(|w| w == needle)
            .map(|p| p + from)
    }

    // -- (a) corpus ---------------------------------------------------------

    #[test]
    fn test_xml_corpus_datatests_and_stage_tests() {
        let root = repo_root();
        let mut count = 0usize;
        for dir in ["tests/datatests", "tests/stages"] {
            let mut paths: Vec<PathBuf> = std::fs::read_dir(root.join(dir))
                .unwrap_or_else(|e| panic!("read_dir {dir}: {e}"))
                .map(|e| e.unwrap().path())
                .filter(|p| p.extension().is_some_and(|x| x == "xml"))
                .collect();
            paths.sort();
            for path in paths {
                let bytes = std::fs::read(&path).unwrap();
                let doc = xml_tree(&bytes)
                    .unwrap_or_else(|e| panic!("{}: parse failed: {e}", path.display()));
                // every kuna datatest / stage test has root <decompilertest>
                assert_eq!(
                    doc.get_root().get_name(),
                    "decompilertest",
                    "{}",
                    path.display()
                );
                assert_eq!(
                    doc.get_root().get_name(),
                    raw_root_tag(&bytes),
                    "{}",
                    path.display()
                );
                count += 1;
            }
        }
        // 83 datatests + 104 stage testcases (incl. ghangr-dd-argmatch-to-argument-noea / gotoreduce,
        // ghangr-missing-function-call-1101b1, ghangr-tee-o2-tail-jumps-4a1f49 / tailcalljump,
        // branchflip-negated-guard / branchflip,
        // regionstructure-seq + regionstructure-loop + regionstructure-switch +
        // regionstructure-shortcircuit / regionstructure,
        // regionstructure-loop-refine / regionlooprefine,
        // regionstructure-edgeorder / regionedgeorder (SAILR P2 H2/dominance edge-virtualization ordering),
        // ghangr-ifelseflatten / ifelseflatten,
        // switchsharedcase-b2sum / switchsharedcase,
        // ghangr-who-condensing-opt-reversion-72e518 / crossjumprevert,
        // ghangr-morton-my-message-callback-bfd2fa / gotoreduce on (return tail with a call),
        // ghangr-true-1804-dedup-ite-tail-8a690c / dedupitetail (the INVERSE of gotoreduce:
        // merge a duplicated if/else leaf prefix/suffix),
        // ghangr-setlocale-rettype / DIV-11,
        // ghangr-noreturn_extern / noreturn_extern, angr test_tail_tail_bytes_ret_dup,
        // ghangr-incorrect-duplication-chcon-a0e113 / noreturn_externmatch, DIV-13,
        // and ghangr-switchmultipred-memmove / switchmultipred, angr
        // test_decompiling_abnormal_switch_case_case3,
        // and ghangr-optimized-memcpy-6301a9 / unrolledguard, angr
        // test_decompiling_optimized_memcpy,
        // and ghdec-whiledo-complex / decbench F3 whiledo isComplex parity,
        // and ghangr-returndup / returndup (angr SAILR gotoless ReturnDuplicatorHigh:
        // duplicate a shared bare-epilogue return into each predecessor so the classic
        // guard shape structures as early returns; decbench F4),
        // and ghangr-noreturn-error / noreturn_error, decbench F2 error(nonzero,...) wrappers,
        // and ghangr-iteregion / iteregion, angr ITERegionConverter assignment-diamond
        // -> `?:` ternary, decbench F5 O0-iproute2-ip-print_link_flags,
        // and ghangr-switchreturn / switchreturn, the continuation of earlyreturn to the
        // WIDE multi-way switch-phi return, O0-libedit-tty__getcharindex,
        // and modes-aggressive / the `mode reliable|aggressive` preset axis
        // (Architecture::apply_mode; returndup-only warning as the discriminator),
        // and ghangr-iteexpr / the `iteexpr` computed-arm ?: extension of iteregion
        // (angr ITERegionConverter over computed arms; ternary in the on-pass only),
        // and the THREE `condfold` witnesses for the short-circuit fold across a
        // COMPLEX sibling (angr Phoenix MultiStatementExpression relaxation),
        // whose admission predicate is the UNION of two rules:
        // ghangr-condfold / Rule A, the bounded prefix (crossing goto in the
        // off-pass, comma-expression operand in the on-pass),
        // ghangr-condfold-newbury / the guard-cascade shape, goto+label in the
        // off-pass and neither at `wide` (it folds through Rule A), and
        // ghangr-condfold-ruleb / Rule B ISOLATED, a guard whose two
        // statement-root calls put it outside Rule A's call cap at every level,
        // and kuna-cnorm-protogap / the DIV-34 brace-placement default flip
        // (no blank line between a prototype and `{`; braceformat restores),
        // and kuna-cnorm-nullprint / the DIV-35 NULL-token default flip
        // (zero pointer constants render NULL; nullprinting off restores),
        // and kuna-cnorm-compoundassign / the DIV-36 emitInplaceOp port
        // (out = out OP y renders out OP= y; inplaceops off restores),
        // and kuna-cnorm-truthycond / the DIV-37 truthy condition option
        // (if (x != 0) renders if (x), if (p == 0) renders if (!p)),
        // and kuna-cnorm-braceelide / the DIV-38 single-statement if-body
        // brace elision (braceless indented statement; braceelide off restores),
        // and kuna-cnorm-warnstyle / the DIV-39 terse end-of-line warning slugs
        // (usage(1); // no-return; warnstyle banner restores the WARNING lines)
        // and ghdec-fast-funcdisc / the bounded fast-project inventory
        // (old fast omits a direct callee; default fast emits its real body),
        // and ghdec-spacebase-unnamed / the symbol-less spacebase PTRSUB leaf
        // (internal PTRSUB(ESP,8) p-code out, &Stack00000008 storage leaf in),
        // and ghdec-opcode-seam / the total opcode -> TypeOp seam
        // (a rule-produced INT_SRIGHT used to panic the whole function away),
        // and ghdec-isamode-inject / the ARM jump-table callotherfixup drain
        // (no setISAMode statement survives into the emitted C),
        // and ghdec-realtypes-pointee / the realtypes unknown-pointee size
        // (void *a3 alongside a3[1] out, unsigned long *a3 in),
        // and ghdec-stalejumptable / a JumpTable outliving its swept BRANCHIND
        // (loweredswitch stranded a real jump table and the model walk panicked),
        // and ghdec-finalorder-entryfirst / BlockGraph::orderBlocks (the entry
        // component printed after an unconditional goto, i.e. as dead code)
        // and ghdec-callsitestackargs / stack-passed call argument recovery
        // and ghdec-inputtile-overlap / renaming over guardInput's leftover
        // input pieces (gnulib rpl_fcntl at -O2 produced no body at all)
        // and ghdec-iteboolean / short-circuit 0/1 select re-rolling
        // (option off leaves the explicit `if (a && b) v = 1; else v = 0;` diamond)
        // and ghdec-symbol-keyed-local-decls / one declaration per ScopeLocal
        // Symbol (one stack slot declared twice under one name, two types)
        // and ghdec-funcptralign / the cspec-declared function-pointer alignment
        // (every ARM/Thumb indirect call carried an invented & 0xfffffffe)
        // and ghdec-paramcopyhoist / the entry-block anchor for an unmodified
        // parameter's trim COPY (option off sinks `v2 = a1;` below the first guard)
        // and ghdec-subright / non-least-significant truncation lowering
        // (the raw SUBnn p-code operator leaked into the C body)
        // and ghdec-returncopysplit / the read-only output gate on a datatype
        // copy split (a cloned heritage return-copy printed per-element stores
        // into a .rodata string literal)
        // and ghdec-peimportcall / PE import-call binding (a `call [IAT slot]` is
        // named and carries the import's no-return effect)
        // and ghdec-itecondlist / the ITE condition-list tolerance (a run of N
        // identical assignment diamonds re-rolls N, not ceil(N/2))
        // and ghdec-undefname / no `$$undef` placeholder survives the naming pass
        // (an identifier containing `$$`, and one stack Symbol split across two names)
        // and ghdec-cspecprotos / the cspec's named prototype models are registered
        // (`option defaultprototype __thiscall` recovers the ECX this-pointer)
        // and gh271-x86-maxlen-nop / a 15-byte instruction decodes (the parser's
        // masked-off tail read past the 16-byte buffer no longer aborts the decode)
        // and funcboundflow / a fall-through into a known function entry is truncated
        // instead of decoding the next function's body into the current one
        // and ghdec-branchflip-armswap / a swapped `if` arm keeps its whole body
        // (the else-if collapse hoisted the arm's tail statement out of the arm)
        // and ghdec-guardarm / the ruleBlockIfNoExit arm tie-break resolves by layout
        // and ghdec-loopcondhoist / the deferred ifNoExit scan passes over a loop head
        // and ghdec-calloverlap / the two partial-range call-overlap guards
        // (a whole-width PXOR write hides the SysV entry inside the XMM0 range)
        // and ghdec-orchain / returndup must not split the operand chain of a
        // short-circuit (the folded condition, not the guard cascade)
        // and kuna-evalcurrentproto / the compiler spec's <eval_current_prototype>
        // model recovers a __fastcall function's ECX/EDX arguments
        // and kuna-msvcftol / the MSVC __ftol call-fixup recovers the x87 (ST0)
        // argument an argument-less `__ftol()` call had dropped
        // and kuna-ctypes / valid per-architecture C spelling of the core types
        // (option off = the Ghidra vocabulary, on = the target's own C names)
        // and gh180-implied-cover-scarry / overflow guards read the PRE-add
        // operands (implied-marking dirties the operand Covers, so the
        // pre-add/post-add merge is illegal and the guard keeps its own value)
        // and gh181-snipreads-indirect / the snipReads INDIRECT carve-out plus
        // the foldcallret indirect-read barrier (an out-parameter copy printed
        // above the call that fills it, so freecon consumed the pre-call NULL)
        // and gh182-loadguardrange / the ValueSet refinement of indexed-stack
        // guards sizes a stack array by its real index bound
        // and gh275-spillargtrial / caller-save spill tolerance in input-trial
        // scoring (option off drops the first atan2 call's second argument to
        // the `movapd [rsp+0x20],xmm1` spill, on recovers it)
        // and oxidizer-securitycheck / rustc bounds-check panic-branch stripping
        // (option off = the `if (idx >= len) panic_bounds_check()` guard, on = the
        // guarded load alone)
        // and oxidizer-cleanupcode / the Rust drop/deallocate call sites are
        // deleted in the pre-SSA window, so the drop glue AND the argument setup
        // that only fed it are both gone (option off = both calls plus both
        // argument constants come back)
        // and kuna-retinputhalf / a returned register half that is an input
        // parameter the function moved there is kept, so the parameter stays in
        // the signature
        // and kuna-symbolnamerepair / C++ anonymous namespaces survive the
        // name-only demangling (the load used to fail outright)
        // and kuna-noreturn-discstrict / the discovered-no-return tally counts
        // only positive evidence, so a decode gap can no longer forge a no-return
        // verdict (wiring-only on the XML path -- the Listing is real-ELF only)
        // and kuna-symbolnamechars / a symbol name's raw bytes no longer
        // restructure the C document they are printed into (option off = a `*/`
        // closes the header comment, a newline splits the declaration, and two
        // non-UTF-8 names collapse onto one)
        // and kuna-symbolnamebound / a 200-component qualified symbol name folds
        // to the bounded scope path instead of nesting one ~1.5 KB Scope per
        // component (GH-338), and still resolves by either spelling
        // and kuna-arraysubfield / a partial access into an array symbol reports
        // the size it touches, so an 8-byte write into a char[16] is `._0_8_`
        // and a genuine one-byte element access keeps its `[3]` subscript
        // and kuna-msvcfpconst / MSVC `__real@` FP-constant COMDATs are decoded
        // from their mangled names (option off = every operand a dat_<addr>)
        // and kuna-cortexmpriv / the Cortex-M `isCurrentModePrivileged()` guard
        // around every MRS/MSR folds away (option off = the guard block survives)
        // and kuna-unmappedentry / the Listing walk's function worklist refuses a
        // CALL target its own instruction worklist would not decode (wiring-only
        // on the XML path -- the Listing is real-object only, like
        // kuna-listing-flag)
        // and kuna-linuxsyscall / a 32-bit Linux `int 0x80` names the syscall the
        // constant in EAX selects and takes the ABI registers as its arguments
        // (option off = two `(*(code *)swi(0x80))()` indirect calls with every
        // argument dead-coded away)
        // and kuna-entrymainproto / a PE's main, wmain and WinMain take the declaration
        // the C runtime calls them with, and a register main leaves alone is not an
        // argument of its first call
        // and kuna-switchselector / a lowered-switch cascade whose selector the
        // install cannot re-read is declined, so the compiler's if/else-if chain
        // over the real parameter survives (option off = `switch(0)`, every case
        // unreachable and the parameter absent from the prototype)
        // and gh403-funcboundflow-cfg / the funcboundflow truncation of a
        // CONDITIONAL branch's fall-through starts its own basic block, so the
        // branch no longer self-edges (invalid `} while ;`, or a collapsed single
        // out-edge the two-way block readers index off the end of)
        // and kuna-fastfailnoreturn / a Windows `int 0x29` (`__fastfail`) ends the
        // flow instead of raising the stack pointer by 8 and degenerating the frame
        // and kuna-arraycoverwidth / a sixteen-byte transfer through a `char[16]`
        // VM register bank rendered `v2[0] = v3[0]`, a one-byte lvalue
        // and kuna-msvcstackguard / the MSVC /GS frame-cookie shape the glibc
        // stackguard matcher cannot see (GH-468)
        // and kuna-pdb-sidecar / a Windows PE whose matching `.pdb` sits beside it
        // is named from that sidecar with no option and no environment variable
        // and kuna-calleearityscratch / a boundary register the caller only used
        // as scratch bounds a cut callee-body argument run (repipe r9)
        // and kuna-declaredlibcproto / a DECLARED function name is answered out of
        // the built-in libc signature tables (repipe r10)
        // and gh510-phiopflags / the phi's op-property triple carries `special`, so
        // the raw-stack-pointer PTRSUB placeholder cannot land inside a leading phi
        // run and strand a phi with more inputs than its block has in-edges
        // and kuna-paramrefdecl / an address-taken parameter is not declared a
        // second time as a body local (repipe r10)
        // and kuna-calltrampoline / a call whose callee discards the pushed return
        // address is flowed through instead of decoding a junk fall-through at the
        // unreachable return address (repipe r11)
        // and ghdec-zeroidiomuse / the x86 register-clearing idiom no longer
        // vetoes a looped call's input trials (repipe r12)
        // and kuna-x64syscall / the x86-64 SYSCALL user-op carries the Linux ABI's
        // register effects instead of reading and writing nothing (option off =
        // syscall() with empty parens and a wrapper returning its own syscall
        // number) (repipe r12)
        // and kuna-splitstorekeep / a 31-byte stack-to-stack copy whose middle
        // two 8-byte stores overlap keeps them (repipe r12)
        // and kuna-entrythumbflow / bounded Thumb context from a TE entry
        // and kuna-callretpair / a call whose cspec output rule asked for a
        // register pair gets that pair (repipe r12)
        // and kuna-msvcstackguard-return / an exact `/GS` checker restart keeps
        // both caller return definitions across a shared epilogue (repipe r6)
        // and kuna-short-utf16-window / caller data replaces an exact-address
        // analysis mapping while adjacent wide and ASCII literals stay stable
        // and kuna-entryretdispatch / an entry stack-directed RET chain is
        // recovered while its ordinary-return control remains unchanged
        // and kuna-declaring-double-score-return / a locked-void checker keeps
        // only ABI floating return storage without deleting the call (repipe r5)
        // and ghdec-unsigned-byte-vm-selector / lowered-switch labels retain the
        // signedness proved by the comparison cascade across restart/install
        // and kuna-cancelbytearithmetic / exact low-byte cancellation
        // and kuna-pebnames / kuna-pebnames-x86 type the Windows TEB segment
        // base on x86-64 (GS) and x86 (FS) (GH-468)
        // and kuna-mappedflowboundary ends ELF x86 flow at the mapped image end
        // and gh468-nulterminator / a stack char array keeps its adjacent NUL
        // terminator element
        // and kuna-endptrbound / a pointer walk's end bound names its own buffer
        // and kuna-msvcstrappend / inlined MSVC std::string appends collapse to
        // one call each (GH-468)
        // and kuna-tiedphitrim / loop-head aliased-read trim
        // and kuna-floatgrouping / float * and + keep their grouping
        // and kuna-elfmain / the ELF libc-start main is named and declared
        // and kuna-argclobber / kuna-argclobber-guards / kuna-argclobber-armreturn
        // / kuna-argclobber-forward / a trailing clobber argument and the three
        // clauses that keep a real one
        // and kuna-libctypes / named libc/POSIX aggregate pointers in the
        // built-in prototype tables
        // and kuna-foldcallretphi / a call's own INDIRECT effect no longer
        // blocks folding its single-use result
        // and kuna-ptrfromuse / a dereferenced-only parameter becomes a pointer
        // and kuna-structdefs / the definitions of the composites a function
        // references, printed above it
        // and kuna-indirectonly / inputs used only through INDIRECTs
        // and kuna-indirectonly-escape / the counterexample that keeps
        // `indirectonly` off by default
        // and kuna-foldcallret-barrier / a call stays ahead of a write to the
        // global it reads (GH-657)
        // and kuna-structsynth-param-struct / kuna-structsynth-overlap-layout /
        // kuna-structsynth-hole-member / a struct synthesized from the
        // constant-offset dereferences of a pointer parameter, the interior
        // access that is not a field, and the hole the body names anyway
        // and kuna-hideshadow / a redundant copy of one value collapses
        // and kuna-signedness / an integer local declared at the signedness its
        // operations ask for, plus its int16 sibling pinning the promotion-width
        // guard on a target whose own `int` is 2 bytes
        // and kuna-boolbyte / a byte whose every read is a truth test is a bool
        // and mulblob-wide-multiply-operands / a widened multiply operand is a
        // value, not a 16-byte aggregate
        // and kuna-truncarg / a narrowed call argument keeps its truncation
        // and kuna-charbyte / a byte read through a char pointer stays char
        // and kuna-foldcallretphi-join / an i386 eax output that may be the low
        // half of edx:eax keeps its spill
        // and kuna-foldcallret-shortcircuit / a call never folds into the
        // right-hand operand of && or || (GH-684)
        // and structsynth-shared-layout / two readers of one record share a name
        // and structsynth-unclaimed-bytes / a shared layout keeps a load ahead
        // of the store that overwrites it
        // and kuna-aliasoverlap / a load stays ahead of a store into its bytes
        // and kuna-formatstring-static / printf/scanf varargs typed from the
        // format constant the LOAD-TIME resolver read out of the image
        // and structsynth-locals / a record a call returned, and a text buffer
        // that is not one, and calleevote, and structmerge / the union of two
        // readers' claims, and structheadless / a record read past its start
        // only in a closed function
        // and kuna-libcwiden / a wrapper around an *at import stops spelling its
        // path argument as an integer
        // and kuna-callplaceholder / a call to a declared callee stops taking
        // the return-address slot as a trailing argument
        // and kuna-castsign / a stack index the body only compares signed is
        // declared signed
        // and kuna-pemain / a stripped PE names the function its CRT startup
        // calls `main`
        // and powerpc-isa-hint / a failed generic PowerPC64 isel decode
        // suggests an explicit ISA target
        // and cortus-aps3-constructors / inv with an immediate negates, extb.cc
        // sign-extends, and an indirect call keeps its target
        // and kuna-jumptablemax / a four-case switch is refused under
        // `option jumptablemax 2`
        // and kuna-callbacktype / a callback takes the prototype of the slot
        // it is passed to
        // and kuna-callrettype / a call returns the type its callee states
        // (the single-function negative control)
        // and kuna-castobject / an out-parameter local is declared at the type
        // its callee declares when every reader agrees
        // and kuna-castwiden / a 64-bit widening C performs by itself keeps no cast
        // and kuna-elemptr / a pointer used only as an array is declared a
        // pointer to its element
        // and kuna-returnpiece / a value built in one return register keeps
        // both halves and every argument that feeds it
        // and kuna-narrowload / a narrow read is never printed as a wider read
        // and kuna-condexeret / a return register written under a condition and
        // tested on the same condition again keeps its return value (GH-747)
        // and kuna-calleenamedlocals / two locals named after one callee
        // parameter stay two variables
        // and kuna-fieldtype / a synthesized field the program uses as a
        // pointer is declared as that pointer
        // and kuna-ppc-nested-operands + kuna-parisc-nested-operands /
        // nested SLEIGH operand expressions evaluate
        // and kuna-elfaliasnames / an ELF name sharing its address with an
        // earlier symbol still selects that function
        // and kuna-arm-volatile-loads / every read of a volatile LDM survives
        // and kuna-arm-float-return / an ARM hard-float function returns its
        // whole VFP result
        // and kuna-address-only-local + kuna-address-split-local / an
        // address-only local takes its object's type unless a split neighbour
        // lies inside the address width
        // and kuna-bit-reinterpret-declared / a float constant stored to a float
        // global stays a float literal and a register move reinterprets once
        // and kuna-labelstmt-arm + kuna-labelstmt-x64 / a label never ends a
        // compound statement (GH-783)
        // and kuna-arm-float-arguments / ARM hard-float inputs keep their VFP
        // widths and caller/callee storage
        // and kuna-ownreturn / an argument moved back into its own register
        // across a call stays a returned half and a parameter
        // and kuna-veneer-tailcall / a veneer to another function's entry is a
        // tail call when its prototype is stated or it lies outside the extent
        // (GH-781)
        // and kuna-globalpointee / a pointer stored to a global is dereferenced
        // through its own variable, not through the global
        // and kuna-zextpair / a 64-bit return whose high register is zero keeps
        // its zero-extension
        // and kuna-stackstoreguard / a byte copied into an initialized stack
        // buffer through a walking pointer still reaches the later test and call
        // and kuna-globalvalue / a value a sign-sensitive op reads keeps its own
        // variable instead of merging into a global it is stored to
        // and kuna-narrowext / a narrow RISC-V argument or return value is
        // extended by the sign of its type (GH-816)
        // and kuna-floatret / a value returned in a float register is a float
        // and kuna-retcallhalf / a caller that changes only the high word of a
        // callee's 64-bit result returns all eight bytes
        // and kuna-syscallregs-{arm,aarch64,riscv,mips,ppc,cortexm} / an inline
        // system call writes its result register (GH-812)
        // and kuna-flowmode / a blx selects Thumb for its own target only
        // and kuna-storealias / a global read back after a store through a
        // pointer prints as the global (GH-792)
        // and kuna-globalloadguard / a store to a global before a pointer load
        // is kept when the global is stored again (GH-825)
        // and kuna-calleeprotostack-homeslot / a store into the caller's home
        // slot survives a declared callee that is passed its address
        // and kuna-protoranges-homeslot / a prototype's <localrange> makes the
        // Win64 home area a local, so its address prints by name
        // and kuna-bejoin + kuna-bejoin-sparc + kuna-bejoin-sparc64 +
        // kuna-bejoin-mips + kuna-bejoin-avr / a two-register value is joined
        // in the ABI's order when its low word is returned on purpose
        // and gh840-varargbits-x86 + gh840-varargbits-a64 / an integer passed
        // in a variadic float register prints as a reinterpretation
        // and kuna-stackguard-tailcall / a canary checked right before a tail
        // call loses its entry-side load with the check (GH-866)
        // and gh876-varargupper-x86 / an int forwarded in its own register to a
        // variadic call drops the undeclared upper half (GH-876)
        // and kuna-zextword / a zero-extended word return keeps its register
        // where every 32-bit return is sign-extended (GH-865)
        // and kuna-sparc-callreturn + kuna-sparc64-callreturn / a SPARC call's
        // result is its output, not the argument register (#862)
        // and kuna-calltargettype + kuna-calltargettype-a64 +
        // kuna-calltargettype-armhf / an indirect call's target takes the
        // function-pointer type the call states (GH-869)
        // and kuna-ilp32long-mips + kuna-ilp32long-ppc / long is 4 bytes on
        // the ILP32 MIPS and PowerPC compiler specs
        // and kuna-floatparam / a parameter passed in a float register is a
        // float of its width (GH-888)
        // and gh854-hiddenretarg-a64 + -a64apple + -a64win / a value left in
        // the AArch64 hidden-return register x8 is no call argument (GH-854)
        // and kuna-callretpairhalf / a caller that reads only the high word of
        // a callee's 64-bit result gets the pair from the call (#851)
        // and kuna-constptrdeclared-{riscv,x86,msp430} / a constant in a
        // declared non-pointer return or argument is not inferred as a pointer
        // (GH-846)
        // and kuna-condexeretuse / a use a re-tested condition rules out does
        // not reject an ARM return value (GH-874)
        // and kuna-calleeretpreserves-mips + -mipsbe / a pointer gcc keeps in
        // $v1 across a callee that never writes it survives the call (GH-878)
        // and kuna-calleereadarg + -arm + -a64 / a call argument the
        // caller also tests is kept when the callee reads it (GH-881)
        // and kuna-retsysreg + -a64 + -mips / a register set for a system
        // register is not the high word of the return (GH-885)
        // and gh831-riscv-fpmove + gh831-riscv32-fpmove / RISC-V fmv.x.* and
        // fcvt.w* read and write the real registers (GH-831)
        // and kuna-condstmts / a folded condition operand prints at most the
        // capped number of statements before its test
        // and gh873-zerofillreturn-a64 / the zero fill above a returned
        // AArch64 vector lane is no part of the value (GH-873)
        // and kuna-floatglobals / a float parameter stored into a global the
        // program only moves through float registers is a float (GH-888)
        // and kuna-arrayextent / an indexed stack array covers the slots its
        // index reaches past four elements (GH-867)
        // and kuna-pointer-arguments / standalone printing has no batch contract
        // and kuna-floatbits / a float helper that only works on the bits of
        // its float-register input is a float on both sides (GH-890)
        // and kuna-indexedstoreguard / an indexed stack store of any width
        // keeps a later read of a slot it may overwrite from seeing the
        // slot's earlier value
        // and kuna-zeroloopfield / a field stored after the loop that zeroes
        // its request prints after that loop
        // and kuna-indexedstoreguard-a64 / the guarded slots of an AArch64
        // long or int array past four elements stay elements of the array
        // and kuna-syscallregs-mips-a3 + -ppc-cr0 / the MIPS a3 and PowerPC
        // cr0 error flag a system call leaves (GH-857)
        // and kuna-widestrings32 / a 4-byte wide literal argument prints as
        // L"..." (GH-845)
        // and gh839-reloadarg + -a64 / a register popped from a slot that holds
        // the caller's incoming rax is no argument of the call after it, and
        // a saved frame pointer read from the frame still is (GH-839)
        // and gh841-varargsharedfloat-ppc / a 32-bit PowerPC -O0 variadic
        // double that also feeds an earlier argument (GH-841)
        // and kuna-floateq / an integer == or != on the bits of a float
        // compares the bits, not the float values (GH-890)
        // and kuna-pointerwalk-budget-mips / a pointer built through nested
        // choices does not stall the stack-store guard's walks
        // and kuna-pointerwalk-memo / those walks give what an exhaustive
        // walk gives
        // and kuna-ucomiss-unordered / an x86 float compare flag read by
        // seta/setae/setbe/setb keeps its unordered case
        // and kuna-conditional-register / an unused guarded path does not emit
        // a transfer from a call-clobbered register
        // and kuna-arm-conditional-switch / a guarded A32 PC table retains its
        // bounded case bodies after positive-domain narrowing
        // and kuna-arm-constant-shift / a signed fixed ARM LSL is defined in C
        // and kuna-thunkentry / the target of a jmp thunk is a function entry
        // and kuna-armwalkmode / a bl target keeps A32 after a blx to Thumb
        // and kuna-sparc-zeropair / a SPARC int's return 0 is not the second
        // argument shifted into the high word (#796)
        // and kuna-msvcsig / an MSVC-mangled import gets its declared prototype
        // and kuna-rust-switch-labels / a Rust match arm is signed by its
        // scrutinee's type (GH-883)
        // and kuna-aifbracket / an AIF candidate that rejoins the function around
        // it is not a function (GH-299)
        // and kuna-aifnoppad / no AIF entry starts on nop padding (GH-299)
        // and gh847-zerocallregs / a register a -fzero-call-used-regs epilogue
        // clears is not returned (GH-847)
        // and kuna-signed-float-trunc{,64} / signed float conversions remain signed
        // before assignments to unsigned merged variables
        // and kuna-globalarrayanchor{,-a64} / a negative element bias keeps the mapped array base
        // and kuna-switchguardreload / kuna-switchunrolledsense: a guarded
        // relative table is not read past its guard (GH-1028)
        // and kuna-addrtakenentry / code whose address the program takes is a
        // function entry (GH-1039)
        // and kuna-condcall / a predicated call's fall-through is not a function
        // (GH-299)
        // and kuna-thumbswitch / the Listing walk reads a Thumb tbb/tbh switch
        // table (GH-299)
        // and kuna-aifpoolslide / no AIF entry starts on a literal-pool word
        // (GH-299)
        // and kuna-pushpadread / a register a callee only pushes above a call's
        // stack arguments is no argument it reads
        // and kuna-declorder / locals print in natural number order
        // and kuna-elfmain-named / an executable's own `main` gets the C runtime's
        // declaration, as far as its own analysis recovers its parameters
        // and kuna-bejoin-evidence, -sparc, -armeb / a big-endian pair joins
        // high word first on proof (GH-904)
        // and kuna-strlenscan / an inline repnz scasb length prints as strlen
        // and kuna-libcnames / a local takes the name of the library call it meets
        // and kuna-register-pair-call-args / overwritten register-pair argument slots
        // and kuna-rettriangle / a one-block if keeps one return
        // and kuna-narrow-register-inputs / mixed-width reads do not span known inputs
        // and kuna-indirect-value-arguments / declared aggregate value arguments
        // and guarded/preloaded local read controls on SPARC and x86
        // and kuna-global-aggregate-store / kuna-global-array-member-store
        // and kuna-float-storage-truncation / integer extraction preserves float bits
        // and kuna-fpu-trunc-views / separate logical integers from floating storage
        // and kuna-arm-frame-inventory / validated A32 frames join the default inventory
        // and kuna-arraysize / an escaped stack buffer ends at its call's stated count
        // and kuna-narrowret, -x86 / a single-function decompile states no narrow call result
        // and kuna-bodyreads / a self-call keeps the register its own body reads
        // and kuna-regsigned / a register local at the width its values are sign extended from
        // and kuna-armfloat-preset / ARM hard-float VFP contracts in the aggressive preset
        // and kuna-pointer-storage-literal / typed pointer byte-copy initializers
        // and kuna-sparc-register-pair / an ldd-loaded SPARC register pair whose
        // registers then hold two 32-bit values keeps them apart (option off = one
        // 64-bit local updated with CONCAT44)
        // and kuna-prefersplit / the compiler spec's split registers reach heritage pass 0
        // and kuna-gomorestack / the Go stack-growth entry guard folds (option gomorestack)
        // and kuna-fatstr / a read-only (ptr,len) constant pair prints as a bounded literal
        // and kuna-gobool / a Go boolean return narrows out of its stale-high concatenation
        // and kuna-variantnames / variant-part discriminants print as variant names
        // and kuna-gowritebarrier / the Go GC write-barrier diamond folds (option gowritebarrier)
        // and kuna-ppc-lwarx-reservation / PowerPC lwarx sets the reservation its stwcx. checks
        // and kuna-ppc64-ldarx-encoding / generic PowerPC ldx and ldarx decode at their own opcodes
        // and kuna-sparc-delay-condition / a flag-writing delay slot cannot change its branch
        // and kuna-stacksolver-unsolved / a 16-bit stack solution of 65535 is solved once
        // and kuna-bejoin-evidence-pairs / a long long loaded or carried across a call joins
        // high word first (option bejoin off = swapped)
        // and kuna-prunedssa / heritage markers only where a range is live (option readonlycalls)
        // and kuna-lanedivide-terminator / a terminating SUBPIECE of an upper-lane piece
        // and kuna-x86-16-real-rel16 + kuna-x86-16-protected-rel16 / 16-bit near branches keep their segment
        // and kuna-segmentize / x86 real-mode accesses go through the segment op
        // and kuna-calleepop-x86-16 / a near call is credited the two bytes it stores
        // and kuna-returnglobal-sparc / a global in %o1 is not joined into an int's return
        // and kuna-segmentize-z80 / a Z80 table with a row outside the image is still followed
        // and kuna-loadguardreads / LOAD guards read while renaming
        // and kuna-dedup-goto-arm / a goto into an arm unwrapped by a suffix hoist keeps a live target
        // and kuna-bejoin-callers / a long long whose callers read both registers joins
        // high word first (option bejoin evidence = swapped)
        // and kuna-x86-16-fpuemu / the 8087 emulator's INT 34h-3Dh decode as x87 (option fpuemu)
        // and kuna-retsplitlimit / a return block too costly to clone keeps its gotos (option retsplitlimit)
        // and kuna-deadwaves / a pass after a removal-only pass visits only what it touched
        // and kuna-earlyrestart / a pass stops at a dead-code delay bump and restarts at once
        // and kuna-duplabels / two copies of one block print distinct labels
        // and kuna-pltlocal / a call through a bound PLT stub takes the definition's prototype
        // and kuna-floatstore / a float stored into unknown bytes is a float store
        // and kuna-haltloopguard / a store before a loop the function never leaves is kept
        // and kuna-lanedivide-freefanout / a lane split giving a free varnode two readers is refused, not fatal
        // and kuna-octeon-core / explicit Octeon integer variants
        // and kuna-truncptrflow / pointer flow on a truncated address space
        // and kuna-retcopyclone / a cloned return block does not store a global a second time
        // and kuna-switchrunon / an unguarded jump table stops where its rows leave the function
        // and kuna-revisitrefine / refining a range a later heritage pass revisited
        // and kuna-wrapsplit + kuna-wrapsplit-be / accesses that run past the top of their space
        // and kuna-relocobj-ppc-mips / PowerPC and MIPS relocatable objects' calls and addresses
        // and kuna-bejoin-mipspic / MIPS PIC callers and unaligned loads (option bejoin callers)
        // and kuna-funcstart-symbolextent / no pattern or gap start inside a sized function symbol
        // and kuna-relocrebase-be / a big-endian object's analysis facts at its load addresses
        // and kuna-bejoin-mipsclang / a proven pair whose low word feeds its high word stays whole
        // and kuna-mipsgot-local / MIPS GOT slots of what the image defines
        // and kuna-funcstart-symbolextent / no pattern or gap start inside a sized function symbol
        // and kuna-mipsunaligned / a MIPS unaligned pair lifts as one access
        // and ghangr-rust-null-pointer / Rust null-constructor expressions
        // and ghangr-joined-callback-return / a callback's joined return components
        // and kuna-bejoinpass / a big-endian pair a call hands back is one value (option bejoinpass)
        // and kuna-gottailcall / a one-destination jump through an extern's slot is a tail call
        // and kuna-persistcalls / a persistent global's guards next to its accesses (option persistcalls)
        // and kuna-dyldcrossrefs / a dyld shared cache image names its calls into other images
        // and kuna-cfstrings / a Mach-O __cfstring reference renders its string literal
        // and kuna-dedupitetail-gototarget / a goto into an unwrapped if clause keeps its target
        // and kuna-dedupitetail-switchgoto / a switch case goto into an unwrapped if clause keeps its target
        // and kuna-unwindstarts / a stripped Mach-O's __unwind_info starts join the inventory
        // and kuna-objcrefs / ObjC selector, class and super reference slots and `__objc_stubs` named and folded
        // and kuna-objcmeta / ObjC categories, protocols and ivar structs (option objcivars)
        // and kuna-objcsdk / ObjC method signatures read from SDK headers (option objcsdk)
        // and kuna-objctypes / ObjC getters, setters and ivars typed by the class their property names
        // and kuna-swiftdemangle / Swift symbols and ObjC runtime class names demangle
        // and kuna-importdata / a data read through an import slot renders as the import
        // and kuna-elfgotimports / an ELF GOT data import renders as the import
        // and kuna-ptrauthtrap / arm64e pointer-auth failure checks dropped
        // and kuna-authptrcall / arm64e calls through __auth_ptr named
        // and kuna-swiftmetadata / stripped Swift functions named from the swift5_* metadata
        // and kuna-swiftcall / Swift methods take self and throwing calls keep their error
        // and kuna-kernelcache / IMG4 + MH_FILESET kernelcache loading
        // and kuna-ppc64-toc-reload-switch / an ELFv1 TOC reload keeps a jump table's base (option callmechanisms)
        // and kuna-elf-unwind-pcread / a PowerPC PC read keeps its FDE-owned body
        // and kuna-e500-call-slots / e500 scalar call slots inside 64-bit registers (option calloverlap)
        // and kuna-deadcascade / dead-op removal takes a dead chain out at once (option deadcascade)
        // and kuna-copywaves / copy propagations seed rule-pool waves
        // and kuna-stubtailcall / a loader-proven lazy-binding stub flowed as a tail call
        // and kuna-gotimportproto / a type-only declaration bound at a MIPS GOT import call
        // and kuna-aggregatefields / declared records kept whole until their fields are named
        // and kuna-bejoin-residue / -O0 reloads, a pair passed to a 64-bit runtime routine, a whole wrapper's sign test (option bejoin)
        // and kuna-armderef / the ARM pointer-access xref rule is inert on the console path
        // and kuna-copywaves / copy propagations seed rule-pool waves
        // and kuna-deadcascade / dead-op removal takes a dead chain out at once (option deadcascade)
        // and kuna-armpltslot, -armcondskip / the ARM xref rules are inert on the
        // console path
        // and kuna-gowbphi / shared and phi-feeding barrier arms fold post-SSA (same option)
        // and kuna-poolfallthru / a call followed by its literal pool does not return (option funcboundflow)
        // and kuna-stackpointerretype / a retyped pointer into a re-laid frame keeps its readers
        // and kuna-opaquepointerretype / a retype to a pointer to a bodiless record keeps its local
        // and kuna-prefixed-noreturn / a <prefix>__<runtime name> stub is no-return (option noreturn_known)
        // and kuna-octeon-atomics-n32 + kuna-octeon-atomics-n64 / Octeon atomic, reservation and barrier effects retained
        // and kuna-octeoneffects / Octeon memory effects are controlled by option octeoneffects
        // and kuna-mipsreloc-chains / composed MIPS relocation expressions
        // and kuna-swiftstrobj / a Swift string object prints as an address, not
        // as the literal 32 bytes before it
        // and kuna-msvcftolsig / stripped MSVC __ftol helpers recognized by their bytes
        // and kuna-iltentry / an MSVC incremental-link table's stubs and bodies are entries
        // and kuna-x87intrinsics / the MSVC x87 one-operand intrinsics take their operand in ST0
        // and kuna-calleereginputs / an x86-32 callee's register inputs read off its own code
        // and kuna-chkstkdarwin / the Darwin AArch64 stack probe keeps the
        // argument registers it preserves (option chkstkdarwin)
        // and kuna-brktrap / an AArch64 compiler trap ends the flow
        // and kuna-calleepurge / an x86-32 callee's stack purge read off its own returns
        // and kuna-calleeargs / an x86-32 callee's own code bounds its stack arguments
        // and kuna-fcvtround-a64 / AArch64 FCVT and FRINT round in their own mode
        // and kuna-pacflow-a64 / a hidden AArch64 pac*/aut*/xpac* passes its register through
        // and kuna-repframecopy / a by-value argument copied with rep movs reaches its call
        // and kuna-libcnames-win32 / a local takes the name of the Win32 call it meets
        // and kuna-libcnames-addr / a stack object takes the name of the library parameter its address meets
        // and kuna-sparc64-or-masked-spill / a spill read through an OR-masked frame address is kept
        // and kuna-sparc64-hiddenret-slot-locals / a SPARC64 local in the unused hidden-return slot keeps its symbol
        // and kuna-ppc64le-elfv2-stack-args / an ELFv2 stack argument follows the 32-byte header
        // and kuna-stackchklocal / __stack_chk_fail_local takes no arguments and never returns
        // and kuna-mipsgot-weak / unresolved weak GOT entries retain import-slot identity
        // and kuna-stackcookie / the MSVC frame cookie is no call's argument
        // and kuna-x86-directalias / a call keeps an argument a later direct stack store sits below
        // and kuna-x86-directalias-freed / and does so after an earlier call stops taking that pointer
        // and kuna-itaniumvfunc / an Itanium virtual method named after the function, not its vtable
        // and kuna-itaniumctors / Itanium constructors and destructors named from their vptr stores
        // and kuna-switchselfloop / a switch that heads its own loop keeps the loop
        // and kuna-wide-shifts / armconstshift all shifts a signed 64-bit operand unsigned
        // and kuna-sharedpush / a push above a branch is the argument of the call on each arm
        // and kuna-ebpf-elf-map-reloc / an EM_BPF object loads and its map and subprogram relocations land in imm
        // and kuna-riscv-zcmp / RISC-V Zcmp push/pop decode under the Zcmp language variant
        // and gh1627-x86-senduipi-gatherpf / SENDUIPI is not RDRAND and VGATHERPF indexes with a ZMM register
        // and gh1628-x86-vmx-decode-flags / VMREAD/VMWRITE decode without REX.W and VMX instructions set CF/ZF
        // and kuna-kernelbug / a Linux kernel __bug_table trap prints as __WARN(file,line) or BUG()
        // and kuna-kernelcacheboot / an Auxiliary kernel collection resolved against its boot collection (option kernelcache-boot)
        // and gh1674-subpiece-shadow-wide-const / a subpiece shadow 8 bytes into a 16-byte constant reads 0
        // and kuna-wrapadd / wrapadd wraps a widened four-byte sum before its extension
        // and kuna-rustversion-commit / a Rust image without .comment gets its release from /rustc/<commit>/ paths
        // and kuna-sharedpush-regparm / a declared list its callee's register reads contradict shares no push
        // and kuna-acleintrinsics / AArch64 MTE tag instructions and barriers print as ACLE intrinsics
        // and kuna-assert-callee / a stated destination makes an indirect call direct
        // and kuna-assert-format-isolate / a constant's format set by its instruction, and an isolated local
        // and kuna-callproto / one call through a pointer is given its own prototype
        // and kuna-dyldcacheobjc / a dyld shared cache image's ObjC metadata is read through the cache
        // and kuna-dyldimage-merge / dyldimage A+B loads two dyld shared cache images as one program
        // and kuna-blobs / an embedded PNG, GIF, JPEG, zip or gzip is returned by name
        // and kuna-repstring, kuna-repstring-i386 / x86 rep movs/stos/cmpsb print as copy, fill and compare builtins
        // and kuna-reentereddispatch / a re-entered dispatch keeps every step's store
        // and kuna-dispatch-values / dispatcher return values survive narrowing and copies
        // and ghangr-go-paniccheck-return / a returning Go panic check keeps its continuation
        // and ghangr-go-aarch64-stack-stride / adjacent eight-byte spills keep their declared inputs
        // and ghangr-go-mcall-resumption / a scheduler switch preserves its caller's continuation
        // and kuna-restart-warnings / a restart drops the warnings of the pass it discards
        // and kuna-narrowed-call-input / a call argument narrowed before its prototype is forced stays valid
        // and kuna-extrapop-function / option extrapop <n> <name> sets a named function's extrapop
        // and kuna-condexe-heritage / condexe removes a re-test whose block holds unread ops
        // and kuna-dwarf-addrx / a DWARF 5 DW_OP_addrx global takes its name on both byte orders
        // and kuna-pacmodifier-arg-a64e / a hidden signing's modifier is not a call argument
        // and kuna-objcdirect / an Objective-C direct method's receiver is its class
        // and kuna-itaniumrtti-macho / Itanium RTTI on a Mach-O through chained-fixup binds
        // and kuna-itaniumrtti-macho-classic / and through classic LC_DYLD_INFO binds
        // and kuna-typeorder / distinct types order by id and shape before heap address
        // and kuna-loopcontinue-while / a jump to a do-while's own test prints as continue
        // and kuna-switchsingle / a jump table whose entries all name one block is a direct branch
        // and kuna-protoorder-tailcallees / a single decompile states its tail callees' prototypes first
        // and kuna-typevote / a variable left undefinedN takes the type its ops vote for (option typevote)
        // and kuna-gotonext / a goto to the statement that runs next is left out, a loop or switch exit prints break (option gotonext)
        // and kuna-loweredswitch-linear / loweredswitch linear re-rolls a linear equality chain
        // and kuna-loweredswitch-tree / loweredswitch tree re-rolls a twenty-case compare tree
        // and kuna-maxlinewidth / option maxlinewidth breaks plain-text lines
        // and kuna-postinc / a pointer step after its dereference prints *p++
        // and kuna-returndupcalls / gcc -Os cross-jumped call tails split per path
        // and kuna-panicloc / a Rust panic Location record is typed and named after its position (option panicloc)
        // and kuna-gotypenames / Go type descriptors and itabs named as the linker spells them, go1.16 on
        // and kuna-opaquepredicate / a comparison constant for every input folds under opaquepredicate
        // and kuna-stubbinds / a stripped Mach-O stub is named from the chained bind on its slot (option stubbinds)
        // and kuna-calleefilledarg / an objc_msgSend$ selector stub keeps the arguments staged after x1 (option calleefilledarg)
        // and kuna-calleefilledarg-ctramp / a C trampoline that fills rsi keeps the positional rule
        // and kuna-switchextent-a64 / an unchecked AArch64 table ends at the function's next table (option switchextent)
        // and kuna-switchnext-a64 / a byte-masked last table ends at the next function's table (option switchextent)
        // and kuna-objcforin / an SDK struct pointer parameter types the stack object passed to it (option objcsdk)
        // and kuna-switchnextcsel-a64 / a csel-picked next table still ends a byte-masked last table (option switchextent)
        // and kuna-switchmerge / a search tree of jump tables prints as one switch (option switchmerge)
        // and kuna-switchmerge-values / a hole the default code sends to the same place prints no label, and a 1100-entry table is a switch
        // and kuna-switchmerge-split / a range split between two switches, and an == test heading default, print as one switch
        // and kuna-jumptableslots / a guarded table indexed by x >> 8 past jumptablemax stays a computed call
        // and kuna-cachereturn / a lazy accessor returns the value of its cache cell (option cachereturn)
        // and kuna-thunknames / a placeholder jump thunk is named after its target (option thunknames)
        // and kuna-swifthelpers / Swift instantiation helpers and lazy witness table accessors (option swifthelpers)
        // and kuna-aif-slot-edges / inferred entries start a complete section-relative slot
        // and kuna-powerpc-isel / explicit language and call recovery
        // and kuna-mips-o64-calls / O64 stack arguments and Octeon conditional calls
        // and kuna-mips-kscratch / Octeon kernel scratch transfers preserve both selectors across calls
        // and kuna-mips-kscratch3 / Octeon III additional kernel scratch registers
        // and kuna-piecepathology / a call's declared int is the return, not the clobbered rest of its register
        // and kuna-returnhintcaller / a callee return hint keeps the argument passed in the return register
        // and kuna-boundschecked / an Annex K bounds-checked call keeps every declared argument
        // and kuna-declaredpop / a declared import pop is the stack solver's equation
        // and kuna-fcmp-unordered / ARM and AArch64 float conditions keep their unordered case
        // and kuna-bytestorewidth / a constant word store into a byte array keeps its width (bytestorewidth)
        // and kuna-calleefloatreads / a call passes the float register its unstated callee reads
        // and kuna-calleepreservesargs / a register a leaf callee leaves alone carries a value to the next call
        // and kuna-framepublish-seh / a published SEH record holds only the frame writes at or above it
        // and kuna-switcharmorder / default and no-return switch arms print last, no default: return; at a void tail
        // and kuna-loweredswitch-small / small compare-lowered switches re-roll by default (option loweredswitch)
        // and kuna-thumb-stmia-writeback / Thumb stmia writes its base back when the base is in the list
        // and kuna-varargsave / the x86-64 System V variadic register-save prologue
        // and kuna-boolbranch, kuna-boolbranch-thumb / a branch instruction selecting 1 or 0 keeps its if
        // and kuna-wsignload-a64 / AArch64 W-register sign-extending loads zero bits 63:32
        // and kuna-thumb2-logical-carry / Thumb-2 ands/bics/movs/mvns set C from the shifter
        // and kuna-ppc32picimports-abi-isolation / one file's load-time option never reaches the next file's loads
        // and kuna-tailform-noreturn / a call that does not return prints as the if body before the return
        // and kuna-expandload-opsize / a widened AND flag test keeps its op sizes
        // and kuna-switchcond / a folded switch is never printed where a condition belongs
        // and kuna-guardauto / the guardarm layout tie-break applies by default only to unoptimized code
        // and kuna-stated-jump / caller-stated computed branch destinations
        // and kuna-passthroughslot / forwarded registers fill their slots ahead of a loaded argument
        // and kuna-passthroughslot-arm / an ARM pad or a register the callee does not take is no filled slot
        // and gh1916-stackpadarg-x86 / a stack slot's pushed pad is not part of its int argument
        // and kuna-tailform-model / saved weights choose the function-tail form
        // and kuna-tailform-voidreturn / a void tail if drops the return the function end repeats
        // and kuna-calloverlap-floatret / a call's float result inside a wider XMM range
        // and gh1922-declared-caller-readarg-thumb / a declared fixed caller's pushed r3 is no va-save
        // and kuna-stated-jump-placement / stated destinations a segment, a narrow offset or a DOS load cannot label
        // and kuna-stated-jump-owners / stated destinations stay in the declared function that holds the jump
        // and kuna-armshiftguard / an ARM register LSL prints no range guard unless a lowered 64-bit shift relies on it
        // and gh1922-pushpad-caller-readarg-thumb / r3 pushed beneath lr is no va-save
        // and kuna-retvalue / a result its callers read is returned though stored or loaded through
        // and kuna-rex-before-prefix / an x86-64 REX prefix that a legacy prefix follows is ignored
        // and kuna-returndup-auto / an unoptimized function keeps the returns its binary records
        // and kuna-iteregion-auto / an unoptimized function keeps the ?: or if/else its binary records
        // and kuna-glibcvoidimport / a glibc-versioned MIPS void import receives its arguments
        // and kuna-vcmp-carry / ARM vcmp sets the carry for unordered operands
        // and kuna-loweredswitch-auto / an unoptimized function keeps the switch or if-chain its tests record
        // and kuna-ppc64-plt-stubs / every PPC64 ELFv2 linker stub form names its import
        // and kuna-ppc32picimports-aggressive / the aggressive preset names PPC32 PIC imports
        // and kuna-loopcontinue-auto(-thumb) / an unoptimized function keeps the continue/break tests its binary records
        // and kuna-looptest-zerotrip / a guard drops when its skip path is the loop's exit path run zero times
        // and kuna-looptest-entry / an empty body, a frame counter, a reused or recomputed value test at the top
        // and kuna-loopcondhoist / the test that is a loop's condition is the loop's exit
        // and kuna-latchjoin / a loop latch the compiler copied into each path is joined into one
        // and kuna-sdivpow2(-thumb) / a signed power-of-two division corrected by a conditional add
        // and kuna-boolret(-thumb) / a function that only tests a short-circuit condition returns it
        // and kuna-elfv1-symbolextent / a descriptor symbol's size bounds the code behind it
        // and kuna-rangetest(-thumb) / a merged range test prints as its two comparisons, a switch bound check keeps it
        // and kuna-jump-as-call-liveness / only a reachable fallback call keeps its warning
        // and kuna-scalar-stack-pointer / a locked integer SP projects its value; ordinary frames keep locals
        // and kuna-mips-octeon-elf32-o64 / an Octeon ELF32 image declaring O64 or no ABI loads as Octeon O64
        // and kuna-word-index-scalar / a word index matching a global stays numeric without pointer evidence
        // and kuna-sparc-trap-resume / a branch after a delay-slot trap is the trap's resume
        // and kuna-ptrfromuse-faroffset / a parameter read only at field offsets of 0x1000 or more is a pointer
        // and kuna-homespill-win64 / a Windows x64 argument register spilled to its home slot is a parameter
        // and gh1883-quotientreturn-x64 / a div quotient beside a float computed from its remainder is no return
        // and kuna-epiloguepop(-sysv, -x87) / a register the epilogue pops is not the return beside a float
        // and gh1793-outparam-argslot / an address-taken incoming slot no parameter claims is one local
        // and kuna-bytemap-noguard / a two-stage table with no bound on its map's index ends at the map
        // and kuna-devirtualize / a VM-protected entry stub devirtualized (deobfuscate devirtualize)
        // and kuna-devirtualize-sound / a devirtualized body says nothing false about its program
        // and kuna-devirtualize-interp / an in-function bytecode interpreter devirtualized (deobfuscate devirtualize)
        // and kuna-devirtualize-frame / a read through a computed frame address stays ahead of a direct write it may read
        // and kuna-spillptr-loadguard / a LOAD through a spilled stack pointer is guarded
        // and kuna-piececover / a byte saved across a wider write of its slot keeps its old value
        // and kuna-regionedgeorder-preset / mode aggressive leaves regionedgeorder off
        // and kuna-cxxalloc / the C++ allocation operators keep their arguments and are __cdecl on i386
        // and kuna-narrow-word-compare / a 16-bit sum keeps its wrap before == on a two-byte-int target
        // and kuna-passthrough-filegap(-arm) / a float-register gap keeps the core registers a wrapper forwards
        // and kuna-arm-stored-double / an ARM hard-float double stored only to a global is a parameter
        // and kuna-arm-opaque-double / an ARM hard-float double written for an opaque callee is its argument
        // and kuna-passthroughfwdstack / a forwarder's call with a stack argument takes the target's whole run
        // and kuna-gotoreduce-auto / an unoptimized function keeps the goto statements it was written with
        // and kuna-wholeinputarg / a stated parameter the caller hands on whole is passed whole
        // and kuna-wholeinputarg-be / its big-endian twin
        // and kuna-arm-variadic-double / an ARM hard-float double handed on in a core pair is a parameter
        // and kuna-sve-xor-three / the destructive SVE2 XOR reaches its vector store
        // and kuna-ptradd-absolute-index / an index on an absolute base is an unsigned pointer-width offset
        // and kuna-iteregion-chain / an unoptimized function keeps the ?: over a short-circuit test or a shared test
        // and kuna-o0detect / an epilogue's register zeroing and a frame pointer setup mean unoptimized code
        // and kuna-returndup-switch-default / a switch with no default or guard keeps its shared return
        // and kuna-sve-scalar-counts / scalar counts overwrite their destination
        // and kuna-casp-pairs / kuna-casp-pairs-be / AArch64 compare-and-swap register pairs
        // and kuna-sve-whilelo / predicate generation supplies the following condition
        // and kuna-sve-ld1w / contiguous zeroing word loads overwrite their destination
        // and kuna-import-result / forward a declared call result through its wrapper
        // and kuna-elfv1-exportroots / an ELFv1 export's code is walked, and the fill between functions is no start
        // and kuna-chainassoc / a same-operator right operand of && / || prints without its parentheses
        // and kuna-copiedconst / a constant an undeclared import takes twice keeps its later register
        // and kuna-loweredswitch-bits / an unoptimized range check and mask bit test re-roll into their switch
        // and kuna-nestand / an if whose whole body is another if prints one && condition
        // and kuna-dropjump / a null test in front of a switch whose arms all continue or leave keeps its jump
        // and kuna-selectarith / arithmetic over one comparison prints as the choice it computes
        // and kuna-callkeep / a value gcc keeps in EAX across a void local callee stays the caller's
        // and kuna-argkeep / an argument register kept across a local callee reaches the later call that reads it
        // and kuna-bytestoreruns / a constant write into a byte array keeps its width unless a recovery needs its bytes
        // and kuna-recordlayout / a record keeps the layout its _Alignas, aligned and packed decorations set
        // and kuna-framereload / a float reloaded from the frame and returned in xmm0 is a float
        // and kuna-framereload-a64 / the same in s0, and integers stored through bfi addresses keep their type
        // and kuna-indexedfloat / a float loaded by index through a parameter and returned in xmm0 is a float
        // and kuna-indexedfloat-a64 / the same in s0
        // and kuna-arm-stack-vararg-double / an ARM hard-float double a variadic call takes on the stack is a double
        // and kuna-floatlane / a float returned in the low lane of xmm0 is that lane, not the register half
        // and kuna-conditional-tail-stub / an unbounded function's conditional jump to an import stub calls it
        // and kuna-framerecord / an AArch64 frame record alone does not make a function unoptimized
        // and kuna-mips-weak-data / a MIPS object's nullable weak data pointer word is named ptr_<symbol>
        // and kuna-sparc-call-continuation / a delayed call has one function target
        // and kuna-sparc64-large-frame / an untrained, corroborated SPARC64 gap entry
        // and kuna-sparc32-call-gap / a speculative caller does not absorb the following entry
        // and kuna-mips-float-arguments / MIPS N32, R6 O32 and O64 arguments take their GCC registers and slots
        // and kuna-gotslotimports / a call through an import's GOT slot takes the import's prototype and no-return
        // and kuna-itaniumclasses / an Itanium class's members take a typed this
        // and kuna-itaniumrtti-gotslot / an ARM32 GOT slot holding a typeinfo address is no vtable
        // and kuna-slotdeindirect / an import called through a register loaded from its slot takes its declaration
        // and kuna-tailcycle-intreturn / a declared int beside a partner's result is a 4-byte return
        // and kuna-tailcycle-pairreturn / a declared register-pair return beside another call's stays whole
        // and kuna-wordreturn / a constant word returned in the 64-bit return register is the returned int
        // and kuna-guardrunjoin / the join of a call's refined input goes in front of the call's guard run
        // and kuna-devirtualize-slot / a value stays out of a frame slot a computed read may still see
        // and kuna-typemerge / typemerge off keeps two same-typed values apart, evident an -O0 frame slot whole
        // and structheadless-any / a record read past its start in any function, a comparator's kept void *
        // and kuna-ptrptr / an array of pointers is a pointer to a pointer
        // and kuna-flexarray / a struct ending in a flexible array member is declared and its member read
        // and kuna-relocobj-arm-thumb / Thumb ET_REL literals, addresses and branches reach their targets
        // and kuna-normalize-branches / a complemented jump-table bound keeps its dispatch edge
        // and kuna-prefixed-unsized / a <prefix>__<runtime name> stub whose symbol states no size is no-return
        // and kuna-riscv64-int-float-struct, kuna-riscv32-int-float-struct / an integer + float struct in a0 + fa0
        // and kuna-riscv-narrow-float-struct / a soft- or single-float RISC-V image keeps the integer convention for them
        // and kuna-udtrap / an x86 ud2 or ud1 compiler trap ends the flow
        // and kuna-importslotvalues / an import's address read from its own ELF GOT slot is the import (option importdata)
        // and kuna-vcallthis, kuna-vcallthis-a64 / an indirect call through its object's table passes the object (option vcallthis)
        // and kuna-globalref-views / an address read at two types is named once and read through casts
        // and elf-export-jumps / dynamic exports and PLT stubs sharing a GOT slot
        // and kuna-passthrough-narrowret / a parameter forwarded to a call whose narrower result is returned keeps its register's width
        // and kuna-passthrough-byteret / the same behind a one-byte result, in both byte orders and in a four-byte register
        // and kuna-gotslotnoreturn / a wrapper of a no-return import called through its GOT slot is no-return
        // and kuna-preparedreturn / a value prepared for the return is no argument of a callee that takes none
        // and kuna-tailmerge / the copies of a tail call made per path are one call (option tailmerge)
        // and kuna-mipsimportdecl / a linked MIPS call site identifies its import's declaration
        // and kuna-loopexitcond / the exit tests that open a loop print as its condition (option loopexitcond)
        // and kuna-nullelse / a null default set before a test prints as its else arm (option nullelse)
        // and the N64 and N32 Octeon exception PC regressions
        // and kuna-guardfold / a computed limit test joins the identical-return guard before it (option guardfold)
        // and kuna-stackalloc / a runtime stack reservation lowers to __builtin_alloca under stackalloc on
        // and kuna-storesink / a store sunk below an if/else prints in both arms when the function returns after it (option storesink)
        // and kuna-smodpow2-thumb / gcc's Thumb conditional-negate signed remainder by a power of two
        // and kuna-stackalignbuf / a buffer rounded up inside the frame keeps its rounding
        // and kuna-stackalignbuf-i386, kuna-stackalignbuf-thumb / a frame realigned through a register or mixed with the caller's frame keeps its locals
        // and kuna-stackalignbuf-jump / a block only a jump enters rounds from the body's stack pointer
        // and kuna-stackalignbuf-ppc / PowerPC's frame realigned by taking off the stack pointer's low bits keeps its locals
        // and kuna-x86-vector-extract / the VEX and EVEX element extracts write the register and element they name
        // and kuna-dwarfpop / a MinGW DWARF-declared callee pops what its returns prove
        // and kuna-dwarfpopsettle / that pop stays only where every pop in the function is exact
        // and kuna-varargstale / a variadic call's tail slot is an argument only when written for it
        // and ghangr-go-string-args / a validated Go string argument is one string parameter (option gostringargs)
        // and kuna-macho-rust-names / a Mach-O image's `__R` v0 Rust names demangle
        // and kuna-x86-evex-gpr-broadcast / an EVEX broadcast reads its general register
        // and kuna-sehthiscall / a callee that calls an import pops what the import's declaration states
        // and kuna-c-pragma-pack / a record a _Pragma("pack(N)") lays out, and a zero-length array member
        // and kuna-x86-high-bits-ignored-32/-compat32 / VEX/EVEX register bits 8-31 are ignored outside 64-bit mode
        // and kuna-framepointee-alias64, -alloca32, -elements64, -mix32 / a frame buffer's element type stays off pointers it is only compared with or below (option framepointee)
        // and kuna-c-bitfield-layout / a struct with bitfields is laid out as GCC and Clang lay it out
        // and kuna-x86-evex-masked-store-blend / EVEX stores and blends follow their opmask
        // and kuna-x86-vsib-index/-32/-compat32 / gathers and scatters index with a vector register in every mode
        // and kuna-x86-evex-compress-cvtps2ph / a compress packs its selected elements, VCVTPS2PH writes every half
        // and kuna-passthrough-overstated-arm / a callee's overstated list leaves its core registers to its body
        // and kuna-passthroughretcall / a wrapper returns the result of a callee it passes a stack argument
        // and kuna-passthroughstrstack-arm / ARM stack arguments stored from registers count
        // and kuna-returnfilledslot-arm / a frame slot a call fills is a computed return
        // and kuna-passthroughstrstack-ppc / a PowerPC local's store is no stack argument of a short callee
        // and kuna-x86-evex-scatter-store / a scatter stores each selected element at its own address
        // and gh2180-data-symbol-demangle / data objects print under their demangled names
        // and kuna-libmprotos / an x86 or AArch64 call to a <math.h> import or difftime passes its declared arguments
        // and kuna-switchcount / a `cmp $4; jae` jump table is read as four cases
        // and kuna-regionite-falseclause / a false-edge if-then prints one guard with option regionfalseclause off and on
        // and kuna-gscookie / the x86 /GS cookie check takes only the cookie
        // and kuna-loopcontinue-head / -O0 continues into a while test stay apart with loopcontinue auto
        // and kuna-valuechain / a size or count in && / || keeps its zero comparison (truthycond valuechain)
        // and kuna-loopexittail / the exit tests that end an unoptimized do loop print as its condition (option loopexitcond tail)
        // and kuna-looptest-wrapend / a wrapped end index &p[(ulong)(n - 1) + 1] lets the loop guard go
        // and kuna-looptest-locator / a __ctype_b_loc() call before a loop lets the loop guard go
        // and kuna-latchthread / a latch test the compiler jumped past is put back
        // and kuna-boolrettree-thumb / an optimized tail of guards returning 0/1 returns one && expression
        // and kuna-tailform-claimed / a tail holding a dropped loop guard is rewritten like any other
        // and kuna-looptest-split / a loop guard folded into a short-circuit condition drops
        // and kuna-exitjoin / a loop's exits keep one return block, so the loop prints its test
        // and kuna-iteexpr-samevar / computed-arm if/else assigning one variable in two registers prints as ?:
        // and kuna-stdiomacro / glibc's inlined putc_unlocked and getc_unlocked fast paths print as the call
        // and kuna-errtail / a cross-jumped error tail splits back into one per guard (option errtail)
        // and kuna-armtail / a nested block's last constant guard wraps the statements after it (option armtail)
        // and kuna-calleereadarg-zeroing / a zeroing idiom in the entry block is no vector-register count
        // and kuna-calleereadarg-calleepad-thumb / gcc's alignment pad in a callee's entry is no register save
        // and kuna-thumb-function-names / a re-homed Thumb function symbol keeps its demangled name
        // and kuna-varargsave-a64 / an AArch64 va_start folds its register save area only where every store and read is proven
        // and kuna-importslot / an import's address slot is never decoded as code
        // and gh1883-laneglue-x64 / a float cvtdq2ps leaves in xmm0's low lane is the return
        // and kuna-signmask / a float negated or masked by a read-only sign mask returns a float
        // and structmerge-flow / the merge through calls leaves single-function decompiles and the shape rule alone
        // and kuna-heaprodatastring / heap-destination wide/overlapping rodata STORE copies collapse
        // and kuna-heaprodatastring-be / a big-endian immediate tail of a heap rodata copy reads in address order
        // and kuna-heaprodatastring-escape / no byte a call may change, and a read before the copy stays before it
        // and kuna-revisitcalls / a revisit keeps a call's narrower creations, joined after the call
        // and kuna-voidtailloop / a loop exit to a void function's end prints as break (voidtailreturn break)
        // and kuna-looptest-init / a rotated loop's skip-path value prints as an initial assignment
        // and kuna-loadchain / a byte read from memory in a loop test keeps its zero comparison (truthycond loadchain)
        // and kuna-busywait / a do loop of one call read only by its test prints as a busy wait (option loopexitcond)
        // and kuna-libcslot / a libc record keeps a shared slot only where a call takes it by name
        // and kuna-testjoin / a test gcc copied in front of a loop joins its copy with option testjoin on and off
        // and kuna-looptest-count / a guard-pinned end prints as a scaled or recast count
        // and structmerge-flow-members / a member is followed only after a whole-program batch
        // and kuna-headsink / a loop's pipelined first load runs at the loop top (option headsink)
        // and kuna-looplead / the test opening a void function's last while( true ) prints as its condition (loopexitcond)
        // and kuna-gotimportcalls / a call through an import's GOT slot is a call to that import
        // and kuna-countedstoreguard / a counted loop's bit store into a zeroed stack array reaches the copy after it
        // and kuna-formatstring-register / a format pointer copied from a callee-saved register is resolved at load
        // and kuna-looptest-bodyvar / a bound the body reloads, tested by the guard by name, prints at the top
        // and kuna-prototype-calls-win64 / a declared Windows x64 callee governs its calls; a forwarder takes what it hands on
        // and gh2193-postloop-stackstore / a register stored into an array stays on the binary's side of a loop or call that may write it
        // and kuna-thumb-versioned-names / a re-homed Thumb function keeps the loader's version-stripped name
        // and kuna-outline-report / each inlined copy of a helper names its out-of-line twin (outline report)
        // and kuna-forstep / a top-tested loop's step prints as the for update (option forstep)
        // and kuna-compactc / option compactc leaves out storage comments and structuring notes and shortens union puns
        // and kuna-framelesshome / a frameless -O0 function homes its parameter (option framelesshome)
        // and kuna-teststep / a latch test of a count before its step tests the stepped value (testsink step)
        // and kuna-nesteddo / a retry of one call in two nested do loops prints as one do-while joined by || (option loopexitcond)
        // and kuna-threadguard / a loop guard's skip edge threaded past the post-loop test goes back through it
        // and kuna-repframe / a rep fill or copy into the function's own frame is a builtin (repstring frame)
        // and kuna-condstmts-nest / a call ahead of a later && test starts a nested if (condstmts nest)
        // and kuna-vftableshape / a /GR- PE names the vftables its constructors store (option vftableshape)
        // and kuna-testjoin-entry / a loop entered at its bottom test gets one entry (testjoin entry)
        // and kuna-retarms / a merged return splits per arm beside a one-block if (option retarms)
        // and kuna-latchthread-inner / an inner loop sharing its outer loop's head stays an inner loop
        // and kuna-exitthread / a loop exit sent past the code after the loop goes back through it
        // and kuna-tailelse / a function-tail if/else whose arms gcc gave their own returns (option tailelse)
        // and kuna-loopcalltail / an optimized do loop's exit test right after a call prints in its condition (option loopexitcond calltail)
        // and kuna-nestedexit / a nested loop leaves through its other exit when its first is the enclosing loop's head
        // and kuna-flaghoist / a flag cleared on each failed test prints one clear before one && test (option flaghoist)
        // and kuna-deadtail / a return tail copied to its gotos is not printed again after a return
        // and kuna-tailjoin / a function tail gcc copied into a returning if arm prints once (option tailjoin)
        // and kuna-retbranch / an unoptimized branch whose two edges reach one exit keeps its if (option retbranch)
        // and kuna-guardwin / a slot past four elements read after an unbounded indexed frame store reads the array
        // and kuna-statedwrite / a slot inside the bytes a call states it writes past the gap is the buffer's
        // and kuna-wintypes / Windows library calls carry the SDK's parameters, typedef names and structures (option wintypes)
        // and kuna-varhomes / a local's comment names the one location it lives in (option varhomes)
        // and kuna-stringcalls / the string routines MSVC inlines print as calls (option stringcalls)
        // and kuna-divnarrow / a division at the width of its operands, not of the divide instruction
        // and kuna-splitinit, -regs / a string buffer and the zero fill behind its text are one array (option arraysize)
        // and kuna-splitinit-apart / a text and a zeroed array behind it that is passed, stored or read in place stay two
        // and kuna-winconstants / a Windows API call's constants print as the SDK's names (option wintypes constants)
        // and kuna-crtnames / a PE's static C runtime functions are named (option crtnames)
        // and kuna-sehentry / a frame size loaded back past a call of unknown pop resolves the stack pointer
        // and kuna-cexitreturns / a call to _cexit returns to its caller
        // and kuna-crtbehave / a PE's string and memory routines are named by what they do (option crtnames)
        // and kuna-procaddress / GetProcAddress of an API's name returns a pointer to the API (option wintypes)
        // and kuna-popmix / an undeclared C runtime import pops nothing, and a pointer difference is no stack address
        // and kuna-popmix-gcc / a C runtime import's bound pop does not move a declared pop's error
        // and kuna-popmix-near / a register call keeps the guess beside such a pop, a decorated or ordinal export is not __cdecl
        // and kuna-arrayextent-long / a table of 270 pointers walked to its null entry is one array (option arrayextent)
        // and kuna-arraysize-fill / a fill or copy longer than the local at its start makes the local that long (option arraysize)
        // and kuna-arraysize-fill-x64 / an index past a clear joins the buffer, an object with a clear of its own stays apart
        // and kuna-varhomes-copy / a copy's comment names where the copy is kept, not the variable it copies
        // and kuna-sdkrecord / a Windows record keeps its slot through the merge's copies and a call taking it twice
        // and kuna-noreturnloop / an endless loop does not return, nor does a call to one (noreturn_propagate)
        // and kuna-noreturnpads / a landing pad that returns keeps its function returning (noreturn_propagate)
        // and kuna-fileptr / a PE's msvcrt.dll stream slots are FILE * with that runtime's members (option libctypes)
        // and kuna-guimain / WinMain and DllMain named from the arguments an old MSVC startup passes them
        // and kuna-retpoline / a loop after a call that does not come back proves nothing (noreturn_propagate)
        assert_eq!(count, 1187, "corpus file count drifted");
    }

    /// ~20 representative SLEIGH spec files across varied processors
    /// (NOT .sla — those are binary build artifacts).
    const SPEC_FILES: &[(&str, &str)] = &[
        ("specs/Ghidra/Processors/x86/data/languages/x86.ldefs", "language_definitions"),
        ("specs/Ghidra/Processors/x86/data/languages/x86.pspec", "processor_spec"),
        ("specs/Ghidra/Processors/x86/data/languages/x86-64-gcc.cspec", "compiler_spec"),
        ("specs/Ghidra/Processors/AARCH64/data/languages/AARCH64.pspec", "processor_spec"),
        ("specs/Ghidra/Processors/AARCH64/data/languages/AARCH64.cspec", "compiler_spec"),
        ("specs/Ghidra/Processors/ARM/data/languages/ARM.ldefs", "language_definitions"),
        ("specs/Ghidra/Processors/ARM/data/languages/ARM.cspec", "compiler_spec"),
        ("specs/Ghidra/Processors/MIPS/data/languages/mips32be.cspec", "compiler_spec"),
        ("specs/Ghidra/Processors/MIPS/data/languages/mips32_16e.pspec", "processor_spec"),
        ("specs/Ghidra/Processors/PowerPC/data/languages/ppc_32.pspec", "processor_spec"),
        ("specs/Ghidra/Processors/Sparc/data/languages/SparcV9_32.cspec", "compiler_spec"),
        ("specs/Ghidra/Processors/68000/data/languages/68000.ldefs", "language_definitions"),
        ("specs/Ghidra/Processors/RISCV/data/languages/riscv.ldefs", "language_definitions"),
        ("specs/Ghidra/Processors/6502/data/languages/6502.pspec", "processor_spec"),
        ("specs/Ghidra/Processors/Z80/data/languages/z80.cspec", "compiler_spec"),
        ("specs/Ghidra/Processors/HCS08/data/languages/HC05.pspec", "processor_spec"),
        ("specs/Ghidra/Processors/tricore/data/languages/tricore.cspec", "compiler_spec"),
        ("specs/Ghidra/Processors/SuperH4/data/languages/SuperH4.ldefs", "language_definitions"),
        ("specs/Ghidra/Processors/PA-RISC/data/languages/pa-risc32.pspec", "processor_spec"),
        ("specs/Ghidra/Processors/DATA/data/languages/data.pspec", "processor_spec"),
    ];

    #[test]
    fn test_xml_corpus_processor_spec_files() {
        let root = repo_root();
        for (rel, expected_root) in SPEC_FILES {
            let path = root.join(rel);
            let bytes = std::fs::read(&path)
                .unwrap_or_else(|e| panic!("{}: read failed: {e}", path.display()));
            let doc = xml_tree(&bytes)
                .unwrap_or_else(|e| panic!("{}: parse failed: {e}", path.display()));
            assert_eq!(doc.get_root().get_name(), *expected_root, "{rel}");
            assert_eq!(doc.get_root().get_name(), raw_root_tag(&bytes), "{rel}");
        }
        assert_eq!(SPEC_FILES.len(), 20);
    }

    /// Depth-first search for the first element with the given name.
    fn find_first<'e>(el: &'e Element, name: &str) -> Option<&'e Element> {
        if el.get_name() == name {
            return Some(el);
        }
        for child in el.get_children() {
            if let Some(found) = find_first(child, name) {
                return Some(found);
            }
        }
        None
    }

    /// The raw bytes between the first `<bytechunk ...>` and its
    /// `</bytechunk>`, straight from the file.
    fn raw_first_bytechunk(bytes: &[u8]) -> Vec<u8> {
        let open = find_sub(bytes, b"<bytechunk", 0).expect("no <bytechunk>");
        let gt = find_sub(bytes, b">", open).expect("unterminated bytechunk start tag");
        let close = find_sub(bytes, b"</bytechunk>", gt).expect("no </bytechunk>");
        bytes[gt + 1..close].to_vec()
    }

    #[test]
    fn test_xml_bytechunk_payload_roundtrips_byte_identically() {
        let root = repo_root();
        for rel in [
            "tests/datatests/ccmp.xml",
            "tests/datatests/deindirect.xml",
            "tests/datatests/elseif.xml",
        ] {
            let bytes = std::fs::read(root.join(rel)).unwrap();
            let expected = raw_first_bytechunk(&bytes);
            // sanity: the payload really exercises whitespace preservation
            assert!(expected.starts_with(b"\n"), "{rel}: expected leading newline");
            assert!(expected.contains(&b'\n') && expected.len() > 16, "{rel}");
            let doc = xml_tree(&bytes).unwrap();
            let chunk = find_first(doc.get_root(), "bytechunk")
                .unwrap_or_else(|| panic!("{rel}: no bytechunk element"));
            assert_eq!(
                chunk.get_content(),
                expected.as_slice(),
                "{rel}: bytechunk payload not byte-identical"
            );
        }
    }

    // -- DOM model ----------------------------------------------------------

    #[test]
    fn test_xml_element_tree_and_attributes() {
        let doc = parse_ok("<top a=\"1\" b='two'>\n  <kid x=\"&lt;y&gt;\"/>\n  <kid2></kid2>\n</top>\n");
        let root = doc.get_root();
        assert_eq!(root.get_name(), "top");
        assert_eq!(root.get_num_attributes(), 2);
        assert_eq!(root.get_attribute_name(0), "a");
        assert_eq!(root.get_attribute_value_at(0), b"1");
        assert_eq!(root.get_attribute_name(1), "b");
        assert_eq!(root.get_attribute_value_at(1), b"two");
        assert_eq!(root.get_attribute_value("b").unwrap(), b"two");
        let kids = root.get_children();
        assert_eq!(kids.len(), 2);
        assert_eq!(kids[0].get_name(), "kid");
        assert_eq!(kids[0].get_attribute_value("x").unwrap(), b"<y>");
        assert_eq!(kids[1].get_name(), "kid2");
        assert!(kids[1].get_children().is_empty());
        // all-whitespace runs between children are ignorable -> dropped
        assert_eq!(root.get_content(), b"");
    }

    #[test]
    fn test_xml_element_unknown_attribute_is_decoder_error() {
        let doc = parse_ok("<a b=\"1\"/>\n");
        let err = doc.get_root().get_attribute_value("missing").unwrap_err();
        assert_eq!(err.explain(), "Unknown attribute: missing");
        // DecoderError is NOT in the LowlevelError hierarchy
        assert!(!err.is_lowlevel());
    }

    #[test]
    fn test_xml_element_duplicate_attribute_returns_first() {
        // the C++ parser does not reject duplicate attribute names, and
        // getAttributeValue returns the first match
        let doc = parse_ok("<a v=\"first\" v=\"second\"/>\n");
        assert_eq!(doc.get_root().get_num_attributes(), 2);
        assert_eq!(doc.get_root().get_attribute_value("v").unwrap(), b"first");
    }

    #[test]
    fn test_xml_mismatched_close_tag_accepted() {
        // xml.y:191 discards the ETag name without comparing it ($3 deleted)
        let doc = parse_ok("<a><b>text</wrong></a>\n");
        let root = doc.get_root();
        assert_eq!(root.get_name(), "a");
        assert_eq!(root.get_children().len(), 1);
        assert_eq!(root.get_children()[0].get_name(), "b");
        assert_eq!(root.get_children()[0].get_content(), b"text");
    }

    #[test]
    fn test_xml_mixed_content_and_tag_whitespace() {
        // chardata around a child accumulates on the parent, byte-for-byte
        let doc = parse_ok("<a> x <b/> y </a>\n");
        assert_eq!(doc.get_root().get_content(), b" x  y ");
        // whitespace inside the tags themselves
        let doc = parse_ok("<a >x</a >\n");
        assert_eq!(doc.get_root().get_content(), b"x");
        let doc = parse_ok("<a />\n");
        assert_eq!(doc.get_root().get_name(), "a");
        // CRLF passes through content unnormalized
        let doc = parse_ok("<a>x\r\ny</a>\n");
        assert_eq!(doc.get_root().get_content(), b"x\r\ny");
    }

    #[test]
    fn test_xml_attribute_value_whitespace_preserved() {
        let doc = parse_ok("<a v=\"l1\nl2\tend  \"/>\n");
        assert_eq!(doc.get_root().get_attribute_value("v").unwrap(), b"l1\nl2\tend  ");
        // whitespace around '=' is fine; other quote char is plain data
        let doc = parse_ok("<a v = 'say \"hi\"'/>\n");
        assert_eq!(doc.get_root().get_attribute_value("v").unwrap(), b"say \"hi\"");
    }

    #[test]
    fn test_xml_document_without_trailing_newline_parses() {
        // the scanner injects a synthetic '\n' at end of stream, which
        // supplies the mandatory trailing Misc
        let doc = parse_ok("<a/>");
        assert_eq!(doc.get_root().get_name(), "a");
        let doc = parse_ok("<a></a>");
        assert_eq!(doc.get_root().get_name(), "a");
    }

    #[test]
    fn test_xml_prolog_comments_and_decl() {
        let doc = parse_ok(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!-- a comment -->\n\n<root/>\n",
        );
        assert_eq!(doc.get_root().get_name(), "root");
        // comment-only prolog, no decl
        let doc = parse_ok("<!-- c1 -->\n<!-- c2 -->\n<root/>\n");
        assert_eq!(doc.get_root().get_name(), "root");
        // decl without encoding, with space before ?>
        let doc = parse_ok("<?xml version='1.0' ?><root/>\n");
        assert_eq!(doc.get_root().get_name(), "root");
    }

    // -- entities and references --------------------------------------------

    #[test]
    fn test_xml_named_entities_in_content_and_attributes() {
        let doc = parse_ok("<a>&lt;&gt;&amp;&quot;&apos;</a>\n");
        assert_eq!(doc.get_root().get_content(), b"<>&\"'");
        let doc = parse_ok("<a v=\"&lt;tag&gt; &amp; &quot;x&quot; &apos;y&apos;\"/>\n");
        assert_eq!(
            doc.get_root().get_attribute_value("v").unwrap(),
            b"<tag> & \"x\" 'y'"
        );
    }

    #[test]
    fn test_xml_char_refs_decimal_and_hex() {
        let doc = parse_ok("<a>&#65;&#x42;&#x63;</a>\n");
        assert_eq!(doc.get_root().get_content(), b"ABc");
        // uppercase hex digits
        let doc = parse_ok("<a>&#x4A;</a>\n");
        assert_eq!(doc.get_root().get_content(), b"J");
    }

    #[test]
    fn test_xml_char_ref_high_bytes_appended_raw() {
        // upstream spells UTF-8 byte pairs as consecutive char refs
        // (tests/datatests/stackstring.xml does exactly this)
        let doc = parse_ok("<a>valid&#xc2;&#xa3;</a>\n");
        assert_eq!(doc.get_root().get_content(), b"valid\xc2\xa3");
    }

    #[test]
    fn test_xml_char_ref_truncates_to_low_byte() {
        // C++ appends (char)val: only the low byte of the converted value
        let doc = parse_ok("<a>&#x141;</a>\n"); // 0x141 -> 0x41 'A'
        assert_eq!(doc.get_root().get_content(), b"A");
        let doc = parse_ok("<a>x&#256;y</a>\n"); // 256 -> 0x00
        assert_eq!(doc.get_root().get_content(), b"x\x00y");
    }

    #[test]
    fn test_xml_unknown_entity_becomes_byte_ff() {
        // convertEntityRef returns -1; (char)-1 == byte 0xFF, and the parse
        // SUCCEEDS (upstream does not reject unknown entities)
        let doc = parse_ok("<a>&bogus;</a>\n");
        assert_eq!(doc.get_root().get_content(), b"\xff");
        let doc = parse_ok("<a v='&bogus;'/>\n");
        assert_eq!(doc.get_root().get_attribute_value("v").unwrap(), b"\xff");
    }

    #[test]
    fn test_xml_whitespace_only_reference_dropped_in_content_kept_in_attribute() {
        // print_content routes an all-whitespace piece (here: the single
        // space produced by &#32;) to ignorableWhitespace -> dropped from
        // the DOM; attribute values are accumulated directly and keep it.
        let doc = parse_ok("<a>A&#32;B</a>\n");
        assert_eq!(doc.get_root().get_content(), b"AB");
        let doc = parse_ok("<a v=\"A&#32;B\"/>\n");
        assert_eq!(doc.get_root().get_attribute_value("v").unwrap(), b"A B");
    }

    // -- CDATA / comments ----------------------------------------------------

    #[test]
    fn test_xml_cdata_sections() {
        let doc = parse_ok("<a><![CDATA[<not>&amp;]]></a>\n");
        assert_eq!(doc.get_root().get_content(), b"<not>&amp;");
        // "]]" not followed by '>' stays inside the CDATA
        let doc = parse_ok("<a><![CDATA[a]]b]]></a>\n");
        assert_eq!(doc.get_root().get_content(), b"a]]b");
        // empty CDATA is ignorable
        let doc = parse_ok("<a><![CDATA[]]></a>\n");
        assert_eq!(doc.get_root().get_content(), b"");
        // an all-whitespace CDATA is ignorable too (print_content quirk)
        let doc = parse_ok("<a>x<![CDATA[ ]]>y</a>\n");
        assert_eq!(doc.get_root().get_content(), b"xy");
    }

    #[test]
    fn test_xml_comments_discarded() {
        let doc = parse_ok("<a><!-- ignore &x; <not-a-tag> -->z<!-- a - b --></a>\n");
        assert_eq!(doc.get_root().get_content(), b"z");
        assert!(doc.get_root().get_children().is_empty());
    }

    // -- SAX surface ----------------------------------------------------------

    struct RecordingHandler {
        events: Vec<String>,
    }

    impl ContentHandler for RecordingHandler {
        fn start_document(&mut self) {
            self.events.push("startDocument".into());
        }
        fn end_document(&mut self) {
            self.events.push("endDocument".into());
        }
        fn start_prefix_mapping(&mut self, _p: &str, _u: &str) {
            self.events.push("startPrefixMapping".into());
        }
        fn end_prefix_mapping(&mut self, _p: &str) {
            self.events.push("endPrefixMapping".into());
        }
        fn start_element(&mut self, uri: &str, local: &str, _q: &str, atts: &Attributes) {
            assert_eq!(uri, BOGUS_URI);
            let mut s = format!("startElement:{local}");
            for i in 0..atts.get_length() {
                s.push_str(&format!(
                    "[{}={}]",
                    atts.get_local_name(i),
                    String::from_utf8_lossy(atts.get_value(i))
                ));
            }
            self.events.push(s);
        }
        fn end_element(&mut self, _uri: &str, local: &str, _q: &str) {
            self.events.push(format!("endElement:{local}"));
        }
        fn characters(&mut self, text: &[u8], start: i32, length: i32) {
            let piece = &text[start as usize..(start + length) as usize];
            self.events
                .push(format!("characters:{}", String::from_utf8_lossy(piece)));
        }
        fn ignorable_whitespace(&mut self, _t: &[u8], _s: i32, length: i32) {
            self.events.push(format!("ignorableWhitespace:{length}"));
        }
        fn set_version(&mut self, version: &[u8]) {
            self.events
                .push(format!("setVersion:{}", String::from_utf8_lossy(version)));
        }
        fn set_encoding(&mut self, encoding: &[u8]) {
            self.events
                .push(format!("setEncoding:{}", String::from_utf8_lossy(encoding)));
        }
        fn processing_instruction(&mut self, _t: &str, _d: &str) {
            self.events.push("processingInstruction".into());
        }
        fn skipped_entity(&mut self, _n: &str) {
            self.events.push("skippedEntity".into());
        }
        fn set_error(&mut self, errmsg: &str) {
            self.events.push(format!("setError:{errmsg}"));
        }
    }

    #[test]
    fn test_xml_sax_event_sequence() {
        let mut handler = RecordingHandler { events: Vec::new() };
        let res = xml_parse(
            b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<a b='1'>x<c/> </a>\n",
            &mut handler,
        );
        assert_eq!(res, 0);
        assert_eq!(
            handler.events,
            vec![
                "startDocument",
                "setVersion:1.0",
                "setEncoding:UTF-8",
                "startElement:a[b=1]",
                "characters:x",
                "startElement:c",
                "endElement:c",
                "ignorableWhitespace:1",
                "endElement:a",
                "endDocument",
            ]
        );
    }

    #[test]
    fn test_xml_sax_error_reported_via_set_error() {
        let mut handler = RecordingHandler { events: Vec::new() };
        let res = xml_parse(b"<a><?pi?></a>\n", &mut handler);
        assert_eq!(res, 1);
        assert_eq!(
            handler.events.last().unwrap(),
            "setError:Processing instructions are not supported"
        );
        // no endDocument after a failed parse
        assert!(!handler.events.iter().any(|e| e == "endDocument"));
    }

    // -- malformed input: same accept/reject behavior and error text as C++ --

    #[test]
    fn test_xml_malformed_plain_syntax_errors() {
        for case in [
            &b""[..],                       // empty input
            b"<a>",                         // unclosed element
            b"<a></a>x",                    // garbage after the document
            b"<a/><b/>",                    // second root element
            b"<a b=c/>",                    // unquoted attribute value
            b"<a b='x'c='y'/>",             // no whitespace between attributes
            b"< a/>",                       // space after '<'
            b"<a>]]></a>",                  // stray "]]>" in content
            b"<a v='val<'/>",               // raw '<' in an attribute value
            b"<a>&amp</a>",                 // entity without ';'
            b"<a>&#;</a>",                  // empty char ref
            b"<a>&#x;</a>",                 // hex char ref without digits
            b"<a>&#xZ;</a>",                // hex char ref with bad digit
            b"<a><!--x--y--></a>",          // "--" inside a comment
            b"<a><!--c---></a>",            // comment ending "--->"
            b"</a>",                        // close tag with no open
            b"<a>x\x00y</a>",               // NUL acts as end of stream
            b"<?xml?><a/>",                 // XML decl without version
            b"<?xml version='1.0' standalone='yes'?><a/>", // unsupported decl attr
            b"<1a/>",                       // name starting with a digit
        ] {
            assert_eq!(
                parse_err(case),
                SYNTAX_ERROR,
                "case: {:?}",
                String::from_utf8_lossy(case)
            );
        }
    }

    #[test]
    fn test_xml_malformed_processing_instructions_rejected() {
        // PIs are rejected wherever they occur, with the C++ message
        for case in [
            &b"<?pi data?>\n<a/>\n"[..],      // in the prolog (initial position)
            b"\n<?xml version='1.0'?>\n<a/>", // XML decl NOT first -> it's a PI
            b"<a><?pi?></a>\n",               // in content
            b"<a/><?pi?>",                    // as the (single) trailing Misc
        ] {
            assert_eq!(
                parse_err(case),
                "Processing instructions are not supported",
                "case: {:?}",
                String::from_utf8_lossy(case)
            );
        }
        // ... but "<?x" at the very start commits to the xmldecl path,
        // so a PI whose target starts with 'x' is a plain syntax error
        assert_eq!(parse_err(b"<?xpi?>\n<a/>\n"), SYNTAX_ERROR);
        // ... and whitespace before a trailing PI already consumes the
        // document's single Misc, so the PI is plain trailing garbage
        assert_eq!(parse_err(b"<a/>\n<?pi?>\n"), SYNTAX_ERROR);
    }

    #[test]
    fn test_xml_malformed_doctype_rejected() {
        // after any prologpre item, <!DOCTYPE reaches doctypedecl's action
        assert_eq!(parse_err(b" <!DOCTYPE foo>\n<a/>\n"), "DTD's not supported");
        assert_eq!(
            parse_err(b"<?xml version='1.0'?><!DOCTYPE foo><a/>"),
            "DTD's not supported"
        );
        // ... but at the very start of the document, doctypepro is not
        // derivable and the 'D' is a plain syntax error (upstream quirk)
        assert_eq!(parse_err(b"<!DOCTYPE foo>\n<a/>\n"), SYNTAX_ERROR);
        // partial DOCTYPE keyword
        assert_eq!(parse_err(b" <!DOCTYPO foo>\n<a/>\n"), SYNTAX_ERROR);
    }

    #[test]
    fn test_xml_malformed_trailing_comment_never_accepted() {
        // document: element Misc — exactly one Misc; the synthetic '\n'
        // after a trailing comment can never be absorbed
        assert_eq!(parse_err(b"<a/><!--c-->"), SYNTAX_ERROR);
        assert_eq!(parse_err(b"<a/>\n<!--c-->\n"), SYNTAX_ERROR);
    }

    // -- DocumentStorage ------------------------------------------------------

    #[test]
    fn test_xml_document_storage_register_and_get() {
        let mut store = DocumentStorage::new();
        let root = {
            let doc = store
                .parse_document(b"<top><sub1 a=\"1\"/><sub2/></top>\n")
                .unwrap();
            Rc::clone(doc.get_root())
        };
        store.register_tag(&root);
        // register the children too, as raw_arch/xml_arch do
        let children: Vec<Rc<Element>> = root.get_children().to_vec();
        for child in &children {
            store.register_tag(child);
        }
        assert_eq!(store.get_tag("top").unwrap().get_name(), "top");
        assert_eq!(
            store.get_tag("sub1").unwrap().get_attribute_value("a").unwrap(),
            b"1"
        );
        assert_eq!(store.get_tag("sub2").unwrap().get_name(), "sub2");
        assert!(store.get_tag("nothere").is_none());
    }

    #[test]
    fn test_xml_document_storage_open_document() {
        let root = repo_root();
        let path = root.join("tests/datatests/ccmp.xml");
        let mut store = DocumentStorage::new();
        let doc = store.open_document(path.to_str().unwrap()).unwrap();
        assert_eq!(doc.get_root().get_name(), "decompilertest");
    }

    #[test]
    fn test_xml_document_storage_open_missing_file() {
        let mut store = DocumentStorage::new();
        let err = store.open_document("/no/such/file.xml").unwrap_err();
        match &err {
            KunaError::Decoder { explain } => {
                assert_eq!(explain, "Unable to open xml document /no/such/file.xml");
            }
            other => panic!("expected Decoder error, got {other:?}"),
        }
    }

    #[test]
    fn test_xml_parse_document_error_is_decoder() {
        let mut store = DocumentStorage::new();
        let err = store.parse_document(b"<a>").unwrap_err();
        assert!(matches!(err, KunaError::Decoder { .. }));
        assert_eq!(err.explain(), SYNTAX_ERROR);
    }

    // -- Attributes quirks ----------------------------------------------------

    #[test]
    fn test_xml_attributes_missing_value_returns_bogus_uri() {
        // C++ Attributes::getValue(qualifiedName) returns bogus_uri when the
        // attribute is absent (xml.hh:73-77)
        let mut atts = Attributes::new("el".to_string());
        atts.add_attribute("a".to_string(), b"1".to_vec());
        assert_eq!(atts.get_value_by_name("a"), b"1");
        assert_eq!(atts.get_value_by_name("zz"), BOGUS_URI.as_bytes());
        assert_eq!(atts.get_elem_uri(), BOGUS_URI);
        assert_eq!(atts.get_uri(0), BOGUS_URI);
        assert_eq!(atts.get_length(), 1);
        assert_eq!(atts.get_local_name(0), "a");
        assert_eq!(atts.get_qname(0), "a");
    }

    // -- stream-writing helpers ----------------------------------------------

    #[test]
    fn test_xml_escape_and_attribute_writers() {
        let mut s: Vec<u8> = Vec::new();
        xml_escape(&mut s, b"a<b>c&d\"e'f");
        assert_eq!(s, b"a&lt;b&gt;c&amp;d&quot;e&apos;f");

        let mut s: Vec<u8> = Vec::new();
        a_v(&mut s, "name", b"<v>");
        assert_eq!(s, b" name=\"&lt;v&gt;\"");

        let mut s: Vec<u8> = Vec::new();
        a_v_i(&mut s, "n", -42);
        assert_eq!(s, b" n=\"-42\"");

        let mut s: Vec<u8> = Vec::new();
        a_v_u(&mut s, "off", 0xdeadbeef);
        assert_eq!(s, b" off=\"0xdeadbeef\"");

        let mut s: Vec<u8> = Vec::new();
        a_v_b(&mut s, "flag", true);
        a_v_b(&mut s, "flag2", false);
        assert_eq!(s, b" flag=\"true\" flag2=\"false\"");
    }

    #[test]
    fn test_xml_readbool() {
        assert!(xml_readbool(b"true"));
        assert!(xml_readbool(b"t"));
        assert!(xml_readbool(b"1"));
        assert!(xml_readbool(b"yes")); // backward compatibility
        assert!(!xml_readbool(b"false"));
        assert!(!xml_readbool(b"0"));
        assert!(!xml_readbool(b""));
        assert!(!xml_readbool(b"TRUE")); // only lowercase first char counts
    }

    // -- conversion helpers ---------------------------------------------------

    #[test]
    fn test_xml_convert_entity_and_char_ref() {
        assert_eq!(convert_entity_ref(b"lt"), i32::from(b'<'));
        assert_eq!(convert_entity_ref(b"gt"), i32::from(b'>'));
        assert_eq!(convert_entity_ref(b"amp"), i32::from(b'&'));
        assert_eq!(convert_entity_ref(b"quot"), i32::from(b'"'));
        assert_eq!(convert_entity_ref(b"apos"), i32::from(b'\''));
        assert_eq!(convert_entity_ref(b"unknown"), -1);
        assert_eq!(convert_char_ref(b"65"), 65);
        assert_eq!(convert_char_ref(b"x41"), 0x41);
        assert_eq!(convert_char_ref(b"xFf"), 0xff);
        assert_eq!(convert_char_ref(b"x0"), 0);
        // no overflow guard upstream: the i32 accumulator wraps
        assert_eq!(
            convert_char_ref(b"99999999999999999999"),
            {
                let mut v: i32 = 0;
                for _ in 0..20 {
                    v = v.wmul(10).wadd(9);
                }
                v
            }
        );
    }
}

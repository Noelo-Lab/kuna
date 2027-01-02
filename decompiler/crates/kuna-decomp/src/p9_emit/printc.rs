//! Port of `decompiler/cpp/printc.{cc,hh}` — the c-language token emitter
//! (`PrintC`), the concrete `PrintLanguage` back-end the M2/M3 datatests
//! string-match against.
//!
//! ## What this module ports faithfully *now*
//!
//! `PrintC` is a 3.9k-line subclass of `PrintLanguage`.  As of the
//! `w10-printc-body` item the **`PrintLanguage` RPN driver** (`pushOp`/
//! `pushAtom`/`pushVn`/`recurse`/`emitOp`/`emitAtom`/`opBinary`/`opUnary`/
//! `parentheses`, printlanguage.cc:129-580) is **ported here** (the
//! `impl PrintC` RPN-driver block) and drives the real `Emit` low-level driver
//! ([`crate::prettyprint`]'s `EmitNoMarkup`).  It is byte-faithfully
//! unit-tested against the C++ `emitOp`/`emitAtom`/`parentheses` logic (the
//! `rpn_*` tests).
//!
//! What still cannot be driven over a real function body is the IR-coupled leaf
//! of the driver — `recurse`'s implied-op `defOp->getOpcode()->push(...)`
//! dispatch and `pushVnExplicit`'s Symbol/HighVariable/Datatype/constant
//! resolution — together with the structured-/flat-block walk (`emitBlock*`,
//! printc.cc:2827-3514) and the real-prototype signature.  These are blocked
//! **upstream of the printer**: the merged tree's decompilation passes
//! (heritage / simplification / merge / type + proto recovery / block
//! structuring) are stubs, so the IR reaching the printer is *raw lifted
//! p-code* (no HighVariables-with-symbols, no recovered types, **empty
//! `sblocks`**, a `void NAME(void)` proto stub).  Printing it would emit non-C
//! garbage, not byte-parity.  Those edges are `// STUB(decompile-passes)`
//! (LOSS-130 / W10) and fall to the upstream pass items; the RPN engine they
//! feed is in place.  The parity gate `tests/printc_parity.rs` measures this
//! honestly: it decompiles + prints >= 8 corpus functions and byte-compares
//! each against the C++ oracle, reporting the (upstream-bounded) match count.
//!
//! What **is** ported faithfully here, and is what this module's tests exercise:
//!
//!   1. **The operator-token table** ([`tokens`]) — every `PrintC::*` `OpToken`
//!      static (printc.cc:24-78) with its exact precedence / associativity /
//!      token-type / spacing / bump, plus the negate cross-links
//!      (printc.cc:130-135) realized as [`token_negate`].  This is *the*
//!      precedence/parenthesization data that drives [`crate::printlanguage::parentheses`]
//!      — the print-fidelity-critical decision.
//!   2. **The keyword / punctuation constants** ([`keywords`], printc.cc:80-104).
//!   3. **`PrintCCapability`** registration metadata ([`CAPABILITY_NAME`],
//!      [`CAPABILITY_IS_DEFAULT`], printc.cc:109-114).
//!   4. **The PrintC options** ([`PrintCOptions`]) — the option fields, the
//!      `resetDefaultsPrintC` defaults (printc.cc:1649-1664, including the kuna
//!      DIV-2 default-on `option_arraynotation`), and the `set*` toggles
//!      (printc.hh:242-255).  These are the PrintC side of the options.cc
//!      `// STUB(W8)` markers (`setNULLPrinting`/`setInplaceOps`/… on the
//!      print object).
//!   5. **The self-contained constant/type formatting** — the byte-for-byte
//!      token-string builders that the M2/M3 datatests match:
//!      [`print_char_hex_escape`] (printc.cc:1580-1591), [`print_unicode`]
//!      (printc.cc:1494-1538), [`format_integer_token`] (the
//!      `push_integer` string body, printc.cc:1407-1434), [`format_float_token`]
//!      (the `push_float` string body, printc.cc:1449-1492, the cfmt `%g`
//!      path), [`generic_type_name`] (printc.cc:3532-3558), and
//!      [`generic_function_name`] (printc.cc:3516-3526).
//!   6. **The opcode→token dispatch** ([`op_emit_kind`]) — the data half of the
//!      inline `op*` overrides (printc.hh:289-351): which [`OpToken`] each
//!      arithmetic/comparison op maps to and through which RPN form
//!      (`opBinary`/`opUnary`/`opFunc`/`opTypeCast`).  The *emission* is the
//!      stub; the *mapping* is faithful data.
//!
//! ## Compareform / arraynotation kuna hooks
//!
//! The kuna `compareform` rendering hook and the `arraynotation` `&base[index]`
//! mode are both controlled from here: `arraynotation` is the
//! [`PrintCOptions::array_notation`] toggle (default on, DIV-2), consulted by
//! the `opPtradd` body; `compareform` is a stage-model assertion that
//! flips which comparison `OpToken` `op_emit_kind` selects (present vs.
//! canonical).  The toggle state lives here; the emission that reads it is the
//! W9 stub.

use kuna_base::address::{calc_mask, Address};
use kuna_base::space::AddrSpace;
use kuna_base::error::KunaResult;
use kuna_base::types::{int4, int8, uint4, uintb};

use crate::dtype::{type_metatype, Datatype};
use crate::kuna_wideliteral::negation_needs_long_suffix;
use crate::options::{BraceStyle, NamespaceStrategy};
use crate::prettyprint::{
    BraceStyle as EmitBraceStyle, Emit, EmitBase, EmitMarkup, EmitNoMarkup, EmitPrettyPrint,
    LowLevel, MarkupProvenance, MarkupRef, SyntaxHighlight,
};
use crate::printlanguage::{
    format_binary, modifiers, most_natural_base, parentheses, unicode_needs_escape, Atom, OpToken,
    PrintContext, ReversePolish, TagType, TokenType,
};

// ===========================================================================
// PrintCCapability — the c-language back-end factory metadata
// (printc.cc:109-114)
// ===========================================================================

/// The name registered by `PrintCCapability` (C++ `name = "c-language"`,
/// printc.cc:112).
pub const CAPABILITY_NAME: &str = "c-language";

/// Whether `PrintCCapability` registers as the default language (C++
/// `isdefault = true`, printc.cc:113).
pub const CAPABILITY_IS_DEFAULT: bool = true;

// ===========================================================================
// Operator token table (printc.cc:24-78)
// ===========================================================================

/// Construct a `static` [`OpToken`] in field order matching the C++ aggregate
/// initializer `{ print1, print2, stage, precedence, associative, type,
/// spacing, bump, negate }`.  `negate` is always `None` here; the six negate
/// cross-links (printc.cc:130-135) are resolved by [`token_negate`] to avoid a
/// self-referential static.
// The eight parameters are the eight C++ `OpToken` aggregate-initializer fields
// in source order; keeping them positional makes the `tokens::*` table a
// line-for-line transcription of the printc.cc table.
#[allow(clippy::too_many_arguments)]
pub(crate) const fn op_token(
    print1: &'static str,
    print2: &'static str,
    stage: int4,
    precedence: int4,
    associative: bool,
    token_type: TokenType,
    spacing: int4,
    bump: int4,
) -> OpToken {
    OpToken {
        print1,
        print2,
        stage,
        precedence,
        associative,
        token_type,
        spacing,
        bump,
        negate: None,
        paren_before_angle: false,
        left_to_right_only: false,
    }
}

/// Construct a `static` [`OpToken`] that spells and ranks exactly like
/// [`op_token`] would but carries `left_to_right_only`.  Only the IEEE-754
/// arithmetic tokens use it.
const fn float_op_token(
    print1: &'static str,
    precedence: int4,
    spacing: int4,
) -> OpToken {
    OpToken {
        print1,
        print2: "",
        stage: 2,
        precedence,
        associative: false,
        token_type: TokenType::Binary,
        spacing,
        bump: 0,
        negate: None,
        paren_before_angle: false,
        left_to_right_only: true,
    }
}

/// The `PrintC` operator-token singletons (printc.cc:24-78).
///
/// These are `static` so [`crate::printlanguage::parentheses`]'s `std::ptr::eq`
/// identity check (the C++ `topToken == op2`) is meaningful.  The numbers are
/// the precedence/associativity/spacing/bump that define C operator
/// parenthesization; transcribed value-for-value from the C++ table.
pub mod tokens {
    use super::{float_op_token, op_token, OpToken, TokenType};

    /// Hidden functional (that may force parentheses) (printc.cc:24).
    pub static HIDDEN: OpToken = op_token("", "", 1, 70, false, TokenType::HiddenFunction, 0, 0);
    /// The sub-scope/namespace operator `::` (printc.cc:25).
    pub static SCOPE: OpToken = op_token("::", "", 2, 70, true, TokenType::Binary, 0, 0);
    /// The member operator `.` (printc.cc:26).
    pub static OBJECT_MEMBER: OpToken = op_token(".", "", 2, 66, true, TokenType::Binary, 0, 0);
    /// The points-to-member operator `->` (printc.cc:27).
    pub static POINTER_MEMBER: OpToken = op_token("->", "", 2, 66, true, TokenType::Binary, 0, 0);
    /// The array subscript operator `[ ]` (printc.cc:28).
    pub static SUBSCRIPT: OpToken = op_token("[", "]", 2, 66, false, TokenType::Postsurround, 0, 0);
    /// The function-call operator `( )` (printc.cc:29).
    pub static FUNCTION_CALL: OpToken =
        op_token("(", ")", 2, 66, false, TokenType::Postsurround, 0, 10);
    /// The bitwise-negate operator `~` (printc.cc:30).
    pub static BITWISE_NOT: OpToken = op_token("~", "", 1, 62, false, TokenType::UnaryPrefix, 0, 0);
    /// The boolean-not operator `!` (printc.cc:31).
    pub static BOOLEAN_NOT: OpToken = op_token("!", "", 1, 62, false, TokenType::UnaryPrefix, 0, 0);
    /// The unary-minus operator `-` (printc.cc:32).
    pub static UNARY_MINUS: OpToken = op_token("-", "", 1, 62, false, TokenType::UnaryPrefix, 0, 0);
    /// The unary-plus operator `+` (printc.cc:33).
    pub static UNARY_PLUS: OpToken = op_token("+", "", 1, 62, false, TokenType::UnaryPrefix, 0, 0);
    /// The address-of operator `&` (printc.cc:34).
    pub static ADDRESSOF: OpToken = op_token("&", "", 1, 62, false, TokenType::UnaryPrefix, 0, 0);
    /// The pointer-dereference operator `*` (printc.cc:35).
    pub static DEREFERENCE: OpToken = op_token("*", "", 1, 62, false, TokenType::UnaryPrefix, 0, 0);
    /// The type-cast operator `( )` (printc.cc:36).
    pub static TYPECAST: OpToken = op_token("(", ")", 2, 62, false, TokenType::Presurround, 0, 0);
    /// The multiplication operator `*` (printc.cc:37).
    pub static MULTIPLY: OpToken = op_token("*", "", 2, 54, true, TokenType::Binary, 1, 0);
    /// The division operator `/` (printc.cc:38).
    pub static DIVIDE: OpToken = op_token("/", "", 2, 54, false, TokenType::Binary, 1, 0);
    /// The modulo operator `%` (printc.cc:39).
    pub static MODULO: OpToken = op_token("%", "", 2, 54, false, TokenType::Binary, 1, 0);
    /// The binary-addition operator `+` (printc.cc:40).
    pub static BINARY_PLUS: OpToken = op_token("+", "", 2, 50, true, TokenType::Binary, 1, 0);
    /// The binary-subtraction operator `-` (printc.cc:41).
    pub static BINARY_MINUS: OpToken = op_token("-", "", 2, 50, false, TokenType::Binary, 1, 0);
    /// The left-shift operator `<<` (printc.cc:42).
    pub static SHIFT_LEFT: OpToken = op_token("<<", "", 2, 46, false, TokenType::Binary, 1, 0);
    /// The right-shift operator `>>` (printc.cc:43).
    pub static SHIFT_RIGHT: OpToken = op_token(">>", "", 2, 46, false, TokenType::Binary, 1, 0);
    /// The signed right-shift operator `>>` (printc.cc:44).
    pub static SHIFT_SRIGHT: OpToken = op_token(">>", "", 2, 46, false, TokenType::Binary, 1, 0);
    /// The less-than operator `<` (printc.cc:45).
    pub static LESS_THAN: OpToken = op_token("<", "", 2, 42, false, TokenType::Binary, 1, 0);
    /// The less-than-or-equal operator `<=` (printc.cc:46).
    pub static LESS_EQUAL: OpToken = op_token("<=", "", 2, 42, false, TokenType::Binary, 1, 0);
    /// The greater-than operator `>` (printc.cc:47).
    pub static GREATER_THAN: OpToken = op_token(">", "", 2, 42, false, TokenType::Binary, 1, 0);
    /// The greater-than-or-equal operator `>=` (printc.cc:48).
    pub static GREATER_EQUAL: OpToken = op_token(">=", "", 2, 42, false, TokenType::Binary, 1, 0);
    /// The equal operator `==` (printc.cc:49).
    pub static EQUAL: OpToken = op_token("==", "", 2, 38, false, TokenType::Binary, 1, 0);
    /// The not-equal operator `!=` (printc.cc:50).
    pub static NOT_EQUAL: OpToken = op_token("!=", "", 2, 38, false, TokenType::Binary, 1, 0);
    /// The logical-and operator `&` (printc.cc:51).
    pub static BITWISE_AND: OpToken = op_token("&", "", 2, 34, true, TokenType::Binary, 1, 0);
    /// The logical-xor operator `^` (printc.cc:52).
    pub static BITWISE_XOR: OpToken = op_token("^", "", 2, 30, true, TokenType::Binary, 1, 0);
    /// The logical-or operator `|` (printc.cc:53).
    pub static BITWISE_OR: OpToken = op_token("|", "", 2, 26, true, TokenType::Binary, 1, 0);
    /// The boolean-and operator `&&` (printc.cc:54).
    pub static BOOLEAN_AND: OpToken = op_token("&&", "", 2, 22, false, TokenType::Binary, 1, 0);
    /// The boolean-xor operator `^^` (printc.cc:55).
    pub static BOOLEAN_XOR: OpToken = op_token("^^", "", 2, 20, false, TokenType::Binary, 1, 0);
    /// The boolean-or operator `||` (printc.cc:56).
    pub static BOOLEAN_OR: OpToken = op_token("||", "", 2, 18, false, TokenType::Binary, 1, 0);
    /// C's conditional operator, used for guarded dynamic shifts.
    pub static CONDITIONAL: OpToken = op_token("?", ":", 3, 16, false, TokenType::Binary, 1, 0);
    /// (kuna `selectarith`) Parentheses around one operand, the condition of a `?:`.
    pub static GROUPING: OpToken = op_token("(", ")", 1, 70, false, TokenType::Presurround, 0, 0);
    /// The assignment operator `=` (printc.cc:57).
    pub static ASSIGNMENT: OpToken = op_token("=", "", 2, 14, false, TokenType::Binary, 1, 5);
    /// (kuna `postinc`) `p++`, a postfix around its one operand and a blank.
    pub static POST_INCREMENT: OpToken = op_token("", "++", 2, 66, false, TokenType::Postsurround, 0, 0);
    /// The comma operator `,` for parameter lists (printc.cc:58).
    pub static COMMA: OpToken = op_token(",", "", 2, 2, true, TokenType::Binary, 0, 0);
    /// The `new` operator (printc.cc:59).
    pub static NEW_OP: OpToken = op_token("", "", 2, 62, false, TokenType::Space, 1, 0);

    // In-place assignment operators (printc.cc:62-71)
    /// The in-place multiplication operator `*=` (printc.cc:62).
    pub static MULTEQUAL: OpToken = op_token("*=", "", 2, 14, false, TokenType::Binary, 1, 5);
    /// The in-place division operator `/=` (printc.cc:63).
    pub static DIVEQUAL: OpToken = op_token("/=", "", 2, 14, false, TokenType::Binary, 1, 5);
    /// The in-place modulo operator `%=` (printc.cc:64).
    pub static REMEQUAL: OpToken = op_token("%=", "", 2, 14, false, TokenType::Binary, 1, 5);
    /// The in-place addition operator `+=` (printc.cc:65).
    pub static PLUSEQUAL: OpToken = op_token("+=", "", 2, 14, false, TokenType::Binary, 1, 5);
    /// The in-place subtraction operator `-=` (printc.cc:66).
    pub static MINUSEQUAL: OpToken = op_token("-=", "", 2, 14, false, TokenType::Binary, 1, 5);
    /// The in-place left-shift operator `<<=` (printc.cc:67).
    pub static LEFTEQUAL: OpToken = op_token("<<=", "", 2, 14, false, TokenType::Binary, 1, 5);
    /// The in-place right-shift operator `>>=` (printc.cc:68).
    pub static RIGHTEQUAL: OpToken = op_token(">>=", "", 2, 14, false, TokenType::Binary, 1, 5);
    /// The in-place logical-and operator `&=` (printc.cc:69).
    pub static ANDEQUAL: OpToken = op_token("&=", "", 2, 14, false, TokenType::Binary, 1, 5);
    /// The in-place logical-or operator `|=` (printc.cc:70).
    pub static OREQUAL: OpToken = op_token("|=", "", 2, 14, false, TokenType::Binary, 1, 5);
    /// The in-place logical-xor operator `^=` (printc.cc:71).
    pub static XOREQUAL: OpToken = op_token("^=", "", 2, 14, false, TokenType::Binary, 1, 5);

    // Operator tokens for type expressions (printc.cc:74-78)
    /// Type declaration involving a space (printc.cc:74).
    pub static TYPE_EXPR_SPACE: OpToken = op_token("", "", 2, 10, false, TokenType::Space, 1, 0);
    /// Type declaration with no space (printc.cc:75).
    pub static TYPE_EXPR_NOSPACE: OpToken = op_token("", "", 2, 10, false, TokenType::Space, 0, 0);

    // (kuna) IEEE-754 arithmetic, which has no row upstream: the C++ table maps
    // the float opcodes onto the integer `*`/`+` above.  These two are spelled
    // and ranked exactly like that pair -- `float_tokens_match_their_integer_twins_except_for_grouping`
    // pins every field -- and differ only in not re-associating.

    /// IEEE-754 multiplication: [`MULTIPLY`] that does not re-associate. See
    /// `OpToken::left_to_right_only`.
    pub static FLOAT_MULTIPLY: OpToken = float_op_token("*", 54, 1);
    /// IEEE-754 addition: [`BINARY_PLUS`] that does not re-associate. See
    /// `OpToken::left_to_right_only`.
    pub static FLOAT_PLUS: OpToken = float_op_token("+", 50, 1);
    /// Pointer adornment for a type declaration `*` (printc.cc:76).
    pub static PTR_EXPR: OpToken = op_token("*", "", 1, 62, false, TokenType::UnaryPrefix, 0, 0);
    /// Array adornment for a type declaration `[ ]` (printc.cc:77).
    pub static ARRAY_EXPR: OpToken = op_token("[", "]", 2, 66, false, TokenType::Postsurround, 1, 0);
    /// The concatenation operator `|` for enumerated values (printc.cc:78).
    pub static ENUM_CAT: OpToken = op_token("|", "", 2, 26, true, TokenType::Binary, 0, 0);
}

/// The complementary (negated) token for the six comparison operators
/// (C++ `PrintC::PrintC` flip-token assignments, printc.cc:130-135).
///
/// In C++ these are stored in each `OpToken::negate` field, set in the
/// constructor.  Because a `static OpToken` cannot hold a `&'static` reference
/// to another `static` defined later (no self-referential statics), the link is
/// realized here as a pointer-identity lookup — the only consumer is
/// `op_binary` reading the complement under the `negatetoken` modifier.
/// Returns `None` for any token without a complement (every C++ token whose
/// `negate` stays null).
pub fn token_negate(tok: &'static OpToken) -> Option<&'static OpToken> {
    use tokens::*;
    // (kuna outlang) A language whose comparison tokens are its own statics
    // carries the pairing on the token (`OpToken::negate`, the C++ field the port
    // left unset because Rust statics cannot self-reference -- they CAN reference
    // each other). The C table below is unreachable for those.
    if let Some(n) = tok.negate {
        return Some(n);
    }
    if std::ptr::eq(tok, &LESS_THAN) {
        Some(&GREATER_EQUAL)
    } else if std::ptr::eq(tok, &LESS_EQUAL) {
        Some(&GREATER_THAN)
    } else if std::ptr::eq(tok, &GREATER_THAN) {
        Some(&LESS_EQUAL)
    } else if std::ptr::eq(tok, &GREATER_EQUAL) {
        Some(&LESS_THAN)
    } else if std::ptr::eq(tok, &EQUAL) {
        Some(&NOT_EQUAL)
    } else if std::ptr::eq(tok, &NOT_EQUAL) {
        Some(&EQUAL)
    } else {
        None
    }
}

// ===========================================================================
// Keyword / punctuation constants (printc.cc:80-104)
// ===========================================================================

/// The c-language keyword and punctuation tokens (C++ `PrintC::EMPTY_STRING`
/// .. `PrintC::typePointerRelToken`, printc.cc:80-104).
pub mod keywords {
    /// An empty token (printc.cc:80).
    pub const EMPTY_STRING: &str = "";
    /// `"{"` token (printc.cc:81).
    pub const OPEN_CURLY: &str = "{";
    /// `"}"` token (printc.cc:82).
    pub const CLOSE_CURLY: &str = "}";
    /// `";"` token (printc.cc:83).
    pub const SEMICOLON: &str = ";";
    /// `":"` token (printc.cc:84).
    pub const COLON: &str = ":";
    /// `"="` token (printc.cc:85).
    pub const EQUALSIGN: &str = "=";
    /// `","` token (printc.cc:86).
    pub const COMMA: &str = ",";
    /// `"..."` token (printc.cc:87).
    pub const DOTDOTDOT: &str = "...";
    /// `"void"` keyword (printc.cc:88).
    pub const KEYWORD_VOID: &str = "void";
    /// `"true"` keyword (printc.cc:89).
    pub const KEYWORD_TRUE: &str = "true";
    /// `"false"` keyword (printc.cc:90).
    pub const KEYWORD_FALSE: &str = "false";
    /// `"if"` keyword (printc.cc:91).
    pub const KEYWORD_IF: &str = "if";
    /// `"else"` keyword (printc.cc:92).
    pub const KEYWORD_ELSE: &str = "else";
    /// `"do"` keyword (printc.cc:93).
    pub const KEYWORD_DO: &str = "do";
    /// `"while"` keyword (printc.cc:94).
    pub const KEYWORD_WHILE: &str = "while";
    /// `"for"` keyword (printc.cc:95).
    pub const KEYWORD_FOR: &str = "for";
    /// `"goto"` keyword (printc.cc:96).
    pub const KEYWORD_GOTO: &str = "goto";
    /// `"break"` keyword (printc.cc:97).
    pub const KEYWORD_BREAK: &str = "break";
    /// `"continue"` keyword (printc.cc:98).
    pub const KEYWORD_CONTINUE: &str = "continue";
    /// `"case"` keyword (printc.cc:99).
    pub const KEYWORD_CASE: &str = "case";
    /// `"switch"` keyword (printc.cc:100).
    pub const KEYWORD_SWITCH: &str = "switch";
    /// `"default"` keyword (printc.cc:101).
    pub const KEYWORD_DEFAULT: &str = "default";
    /// `"return"` keyword (printc.cc:102).
    pub const KEYWORD_RETURN: &str = "return";
    /// `"new"` keyword (printc.cc:103).
    pub const KEYWORD_NEW: &str = "new";
    /// The token printed for a PTRSUB relative to a `TypePointerRel`
    /// (C++ `typePointerRelToken = "ADJ"`, printc.cc:104).
    pub const TYPE_POINTER_REL_TOKEN: &str = "ADJ";
}

// ===========================================================================
// Symbol display-format constants (Symbol::force_*, used by push_integer)
// ===========================================================================

/// The `Symbol::force_*` display-format selectors used by [`format_integer_token`]
/// (C++ `Symbol` anon enum; identical to [`crate::database::symbol_dispflags`]).
/// Re-stated here so the formatter is self-describing and matches the C++
/// `displayFormat` switch (printc.cc:1410-1429) value-for-value.
pub mod display_format {
    /// No format forced (C++ `0`).
    pub const NONE: u32 = 0;
    /// Force hexadecimal (`Symbol::force_hex`).
    pub const FORCE_HEX: u32 = 1;
    /// Force decimal (`Symbol::force_dec`).
    pub const FORCE_DEC: u32 = 2;
    /// Force octal (`Symbol::force_oct`).
    pub const FORCE_OCT: u32 = 3;
    /// Force binary (`Symbol::force_bin`).
    pub const FORCE_BIN: u32 = 4;
    /// Force character (`Symbol::force_char`).
    pub const FORCE_CHAR: u32 = 5;
}

// ===========================================================================
// PrintC options (printc.hh:146-156, 242-255; printc.cc:1649-1664)
// ===========================================================================

/// The PrintC-specific options block (C++ `PrintC` `option_*` members,
/// printc.hh:146-156).
///
/// `resetDefaultsPrintC` (printc.cc:1649-1664) establishes the defaults; the
/// `set*` methods (printc.hh:242-255) are the toggles wired from the options.cc
/// `// STUB(W8)` markers (`PrintC::setNULLPrinting(val)` etc.).  The kuna
/// `arraynotation` toggle (printc.hh:250-251) and its DIV-2 default-on
/// (printc.cc:1658) are carried here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrintCOptions {
    /// Emit a `NULL` token for a null pointer (C++ `option_NULL`).
    pub null: bool,
    /// Use `+=` / `&=` etc. in-place operators (C++ `option_inplace_ops`).
    pub inplace_ops: bool,
    /// Print the calling convention (C++ `option_convention`).
    pub convention: bool,
    /// Do not print casts (C++ `option_nocasts`).
    pub nocasts: bool,
    /// Display unplaced comments (C++ `option_unplaced`).
    pub unplaced: bool,
    /// Hide implied extension operations (C++ `option_hide_exts`).
    pub hide_exts: bool,
    /// (kuna) Render standalone PTRADD as `&base[index]` rather than
    /// `base + index` (C++ `option_arraynotation`, printc.hh:152).
    pub array_notation: bool,
    /// (kuna) In boolean contexts (if/while/for/ternary conditions, `&&`/`||`/
    /// `!` operands), render `x != 0` as `x` and `x == 0` as `!x` (DIV-37,
    /// `option truthycond`).  Float compares, enum-typed and equate-named
    /// zeros are excluded; value contexts (`v = (x != 0)`) never normalize.
    pub truthy_cond: bool,
    /// (kuna `truthycond ptrchain|valuechain|loadchain`) Under `truthy_cond`, which bare
    /// variables that are operands of `&&`/`||` keep their comparison
    /// (`p != NULL`, `n != 0`); see `PrintC::chain_keeps_comparison`.
    pub truthy_chain: crate::kuna_truthycond::TruthyCond,
    /// (kuna) A single-statement if-body drops its braces and prints the
    /// statement indented on the next line (DIV-38, `option braceelide`).
    /// Copy-leaf single-statement bodies only; labels/comments keep braces.
    pub brace_elide: bool,
    /// (kuna) Warnings render as terse `// slug` end-of-line comments on the
    /// statement they describe instead of full `/* WARNING: ... */` banner
    /// lines (DIV-39, `option warnstyle inline|banner`).
    pub warn_inline: bool,
    /// (kuna `compactc`) Leave out storage comments and structuring notes, and
    /// under `on` print a bit reinterpretation as `KUNA_BITCAST`. See
    /// [`crate::kuna_compactc`].
    pub compact_c: crate::kuna_compactc::CompactC,
    /// (kuna `varhomes`) What a declaration's storage comment lists.  See
    /// [`crate::kuna_varhomes`].
    pub var_homes: crate::kuna_varhomes::VarHomes,
    /// Render unconditional C loops with the condition at the top.
    pub inf_loop_top: bool,
    /// Render supported mapped byte-array transfers with standard C helpers.
    pub bytearray_c: bool,
    /// (kuna) A partial access no member names renders as a typed pointer
    /// access instead of `name._<off>_<size>_` (`option partialaccess`).
    pub partial_access: bool,
    /// (kuna) Print the definitions of the composite/enum/typedef types this
    /// function's C names ABOVE the function (`option structdefs`).  See
    /// [`crate::kuna_structdefs`].
    pub struct_defs: bool,
    /// A project header carries the definitions omitted from each body.
    pub header_carries_types: bool,
    /// (kuna) A pointer-typed constant that addresses program data prints as
    /// `&dat_<addr>` rather than `(T *)0x<addr>` (`option globalref`).  See
    /// [`crate::kuna_globalref`].
    pub global_ref: crate::kuna_globalref::GlobalRefMode,
    /// (kuna `chainassoc`) Whether a same-operator right operand of `&&`/`||`
    /// keeps its parentheses. See [`crate::kuna_chainassoc`].
    pub chain_assoc: crate::kuna_chainassoc::ChainAssoc,
    /// (kuna `loopexitcond`) Whether the exit tests that open a loop print as
    /// its condition. See [`crate::kuna_loopexitcond`].
    pub loop_exit_cond: crate::kuna_loopexitcond::LoopExitCond,
    /// How function-declaration braces are formatted (C++ `option_brace_func`).
    pub brace_func: BraceStyle,
    /// How if/else-block braces are formatted (C++ `option_brace_ifelse`).
    pub brace_ifelse: BraceStyle,
    /// How loop-block braces are formatted (C++ `option_brace_loop`).
    pub brace_loop: BraceStyle,
    /// How switch-block braces are formatted (C++ `option_brace_switch`).
    pub brace_switch: BraceStyle,
}

impl Default for PrintCOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl PrintCOptions {
    /// Construct with the `resetDefaultsPrintC` defaults (printc.cc:1649-1664).
    ///
    /// Note the kuna DIV-2 default-on `array_notation = true` (printc.cc:1658),
    /// the `&base[index]` form for a standalone PTRADD (GH-558), the kuna
    /// DIV-34 `brace_func = NextLine` (upstream `Emit::skip_line` leaves a blank
    /// line between the prototype and `{`; `option braceformat function skip`
    /// restores it), the kuna DIV-35 `null = true` (a zero pointer constant
    /// renders as `NULL`, not `(type *)0x0`; `option nullprinting off`
    /// restores the casted form), and the kuna DIV-36 `inplace_ops = true`
    /// (`out = out OP y` renders as `out OP= y` via the ported
    /// `emitInplaceOp`; `option inplaceops off` restores).
    pub fn new() -> PrintCOptions {
        PrintCOptions {
            convention: true,
            hide_exts: true,
            inplace_ops: true, // (kuna) DIV-36; upstream flag default off + never consumed
            nocasts: false,
            null: true, // (kuna) DIV-35; upstream option_NULL default off
            unplaced: false,
            array_notation: true, // (kuna) DIV-2 default-on (GH-558)
            truthy_cond: true, // (kuna) DIV-37; no upstream equivalent
            truthy_chain: crate::kuna_truthycond::TruthyCond::LoadChain,
            brace_elide: true, // (kuna) DIV-38; no upstream equivalent
            inf_loop_top: true,
            warn_inline: true, // (kuna) DIV-39; no upstream equivalent
            compact_c: crate::kuna_compactc::CompactC::Off, // (kuna) option compactc
            var_homes: crate::kuna_varhomes::VarHomes::Primary, // (kuna) option varhomes
            bytearray_c: false,
            partial_access: true, // (kuna) `option partialaccess off` restores `name._<off>_<size>_`
            header_carries_types: false,
            struct_defs: false,      // (kuna) no upstream equivalent; opt-in
            global_ref: crate::kuna_globalref::GlobalRefMode::Views, // (kuna) no upstream equivalent
            chain_assoc: crate::kuna_chainassoc::ChainAssoc::Flat, // (kuna) option chainassoc
            loop_exit_cond: crate::kuna_loopexitcond::LoopExitCond::CallTail, // (kuna) option loopexitcond
            brace_func: BraceStyle::NextLine,   // (kuna) DIV-34; upstream Emit::skip_line
            brace_ifelse: BraceStyle::SameLine, // Emit::same_line
            brace_loop: BraceStyle::SameLine,   // Emit::same_line
            brace_switch: BraceStyle::SameLine, // Emit::same_line
        }
    }

    /// C++ `setNULLPrinting(val)` (printc.hh:242).
    pub fn set_null_printing(&mut self, val: bool) {
        self.null = val;
    }
    /// C++ `setInplaceOps(val)` (printc.hh:243).
    pub fn set_inplace_ops(&mut self, val: bool) {
        self.inplace_ops = val;
    }
    /// C++ `setConvention(val)` (printc.hh:244).
    pub fn set_convention(&mut self, val: bool) {
        self.convention = val;
    }
    /// C++ `setNoCastPrinting(val)` (printc.hh:245).
    pub fn set_no_cast_printing(&mut self, val: bool) {
        self.nocasts = val;
    }
    /// C++ `setDisplayUnplaced(val)` (printc.hh:248).
    pub fn set_display_unplaced(&mut self, val: bool) {
        self.unplaced = val;
    }
    /// C++ `setHideImpliedExts(val)` (printc.hh:249).
    pub fn set_hide_implied_exts(&mut self, val: bool) {
        self.hide_exts = val;
    }
    /// (kuna) C++ `setArrayNotation(val)` (printc.hh:250).
    pub fn set_array_notation(&mut self, val: bool) {
        self.array_notation = val;
    }
    /// (kuna) Toggle truthy condition rendering (`option truthycond`, DIV-37).
    pub fn set_truthy_cond(&mut self, val: bool) {
        self.truthy_cond = val;
    }
    /// (kuna) Current truthy-condition rendering flag.
    pub fn truthy_cond(&self) -> bool {
        self.truthy_cond
    }
    /// (kuna) Set both truthy-condition flags from a `truthycond` value.
    pub fn set_truthy_mode(&mut self, mode: crate::kuna_truthycond::TruthyCond) {
        use crate::kuna_truthycond::TruthyCond;
        self.truthy_cond = mode != TruthyCond::Off;
        self.truthy_chain = mode;
    }
    /// (kuna) Toggle single-statement if-body brace elision (`option
    /// braceelide`, DIV-38).
    pub fn set_brace_elide(&mut self, val: bool) {
        self.brace_elide = val;
    }
    /// (kuna) Current brace-elision flag.
    pub fn brace_elide(&self) -> bool {
        self.brace_elide
    }
    /// (kuna `structdefs`) Print the referenced type definitions above the
    /// function.
    pub fn set_struct_defs(&mut self, val: bool) {
        self.struct_defs = val;
    }
    /// (kuna `structdefs`) Is the per-function type-definition preamble on?
    pub fn struct_defs(&self) -> bool {
        self.struct_defs
    }
    /// (kuna `globalref`) Name constant addresses as the globals they point at.
    pub fn set_global_ref(&mut self, val: crate::kuna_globalref::GlobalRefMode) {
        self.global_ref = val;
    }
    /// (kuna `globalref`) Current constant-address naming mode.
    pub fn global_ref(&self) -> crate::kuna_globalref::GlobalRefMode {
        self.global_ref
    }
    /// (kuna) Toggle inline warning style (`option warnstyle`, DIV-39).
    pub fn set_warn_inline(&mut self, val: bool) {
        self.warn_inline = val;
    }
    /// (kuna) Current warning-style flag (true = inline `// slug`).
    pub fn warn_inline(&self) -> bool {
        self.warn_inline
    }
    /// (kuna) C++ `getArrayNotation()` (printc.hh:251).
    pub fn array_notation(&self) -> bool {
        self.array_notation
    }
    /// C++ `setBraceFormatFunction(style)` (printc.hh:252).
    pub fn set_brace_format_function(&mut self, style: BraceStyle) {
        self.brace_func = style;
    }
    /// C++ `setBraceFormatIfElse(style)` (printc.hh:253).
    pub fn set_brace_format_ifelse(&mut self, style: BraceStyle) {
        self.brace_ifelse = style;
    }
    /// C++ `setBraceFormatLoop(style)` (printc.hh:254).
    pub fn set_brace_format_loop(&mut self, style: BraceStyle) {
        self.brace_loop = style;
    }
    /// C++ `setBraceFormatSwitch(style)` (printc.hh:255).
    pub fn set_brace_format_switch(&mut self, style: BraceStyle) {
        self.brace_switch = style;
    }
}

// ===========================================================================
// Self-contained constant / type formatting
// ===========================================================================

/// The first run of decimal digits in `s`, parsed — the `{changes}` count a
/// count-carrying warning text embeds.
fn first_integer(s: &str) -> Option<u64> {
    let mut started = false;
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_digit() {
            started = true;
            out.push(c);
        } else if started {
            break;
        }
    }
    out.parse().ok()
}

/// (kuna warnstyle, DIV-39) Map a stored warning text (which carries its
/// `WARNING: ` / `WARNING (jumptable): ` prefix from `Funcdata::warning_prefix`)
/// to the terse `// slug` form.  Producer-tagged kuna warnings (`branchflip:`,
/// `taildup:`, ...) map by their stable prefix; upstream texts by their stable
/// stem; anything unrecognized keeps its full text behind a `warn:` marker so
/// no information is silently dropped.  Count-carrying header warnings
/// (`earlyreturn: hoisted 3 ...`) keep the count as an ` xN` suffix.
pub fn warning_slug(text: &str) -> String {
    let (body, jumptable) = if let Some(rest) = text.strip_prefix("WARNING (jumptable): ") {
        (rest, true)
    } else if let Some(rest) = text.strip_prefix("WARNING: ") {
        (rest, false)
    } else {
        (text, false)
    };
    // First integer in the body (the `{changes}` count of the P8 header warnings).
    let count: Option<u64> = first_integer(body);
    let xn = |slug: &str| -> String {
        match count {
            Some(n) if n > 1 => format!("{slug} x{n}"),
            _ => slug.to_string(),
        }
    };
    let slug = if body.starts_with("Subroutine does not return")
        || body.starts_with("Does not return")
    {
        "no-return".to_string()
    } else if body.starts_with("Treating indirect jump as call") {
        "jump-as-call".to_string()
    } else if body.starts_with("Treating indirect jump as return") {
        "jump-as-return".to_string()
    } else if body.starts_with("Could not inline here")
        || body.starts_with("No fallthrough prevents inlining here")
        || body.starts_with("Return address prevents inlining here")
    {
        "inline-failed".to_string()
    } else if body.starts_with("Read-only address") {
        "writes-rodata".to_string()
    } else if body.starts_with("branchflip:") {
        "branch-flip".to_string()
    } else if body.starts_with("tailcalljump:") {
        "tail-call".to_string()
    } else if body.starts_with("taildup:") {
        "return-dupe".to_string()
    } else if body.starts_with("crossjumprevert:") {
        "crossjump-dupe".to_string()
    } else if let Some(rest) = body.strip_prefix("int3pad:") {
        // The count is read from the text AFTER the tag: the tag itself carries a
        // digit, so the shared `count` above would report it as the pad length.
        match first_integer(rest) {
            Some(n) if n > 1 => format!("int3-pad x{n}"),
            _ => "int3-pad".to_string(),
        }
    } else if body.starts_with("outline:") {
        xn("outlined")
    } else if body.starts_with("returndup:") {
        xn("return-dupe")
    } else if body.starts_with("exitjoin:") {
        xn("exit-joined")
    } else if body.starts_with("earlyreturn:") {
        xn("early-return")
    } else if body.starts_with("switchreturn:") {
        xn("switch-return")
    } else if body.starts_with("dedupitetail:") {
        xn("ite-dedupe")
    } else if body.starts_with("iteregion:") {
        xn("ternary")
    } else if body.starts_with("ifelseflatten:") {
        xn("else-flattened")
    } else if let Some(name) = body.strip_prefix("Inlined function: ") {
        format!("inlined: {name}")
    } else if body.starts_with("Function: ") && body.contains("replaced with injection") {
        "injected".to_string()
    } else if body.starts_with("Unable to use symbol") {
        "symbol-size-mismatch".to_string()
    } else {
        format!("warn: {body}")
    };
    if jumptable {
        format!("jt: {slug}")
    } else {
        slug
    }
}

/// C++ `PrintC::printCharHexEscape` (printc.cc:1580-1591).
///
/// Append `\x` followed by `val` in lowercase hex, zero-padded to 2/4/8 digits
/// by magnitude.  Transcribed including the `setfill('0')`/`setw` widths.
pub fn print_char_hex_escape(s: &mut String, val: int4) {
    use std::fmt::Write;
    if val < 256 {
        let _ = write!(s, "\\x{val:02x}");
    } else if val < 65536 {
        let _ = write!(s, "\\x{val:04x}");
    } else {
        let _ = write!(s, "\\x{val:08x}");
    }
}

/// C++ `PrintC::printUnicode` (printc.cc:1494-1538).
///
/// Emit a single (unicode) codepoint into a quoted-string/char context: special
/// C escapes for the small control characters, a generic `\x` escape for other
/// escape-needing codepoints, otherwise the raw UTF-8 bytes.  Transcribed
/// case-for-case from the C++ switch; the final non-escape branch is the C++
/// `StringManager::writeUtf8` (encoded here as a `char` push when the codepoint
/// is a valid scalar value, matching the UTF-8 byte emission).
pub fn print_unicode(s: &mut String, onechar: int4) {
    if unicode_needs_escape(onechar) {
        match onechar {
            0 => {
                s.push_str("\\0");
                return;
            }
            7 => {
                s.push_str("\\a");
                return;
            }
            8 => {
                s.push_str("\\b");
                return;
            }
            9 => {
                s.push_str("\\t");
                return;
            }
            10 => {
                s.push_str("\\n");
                return;
            }
            11 => {
                s.push_str("\\v");
                return;
            }
            12 => {
                s.push_str("\\f");
                return;
            }
            13 => {
                s.push_str("\\r");
                return;
            }
            92 => {
                s.push_str("\\\\");
                return;
            }
            0x22 => {
                // '"'
                s.push_str("\\\"");
                return;
            }
            0x27 => {
                // '\''
                s.push_str("\\\'");
                return;
            }
            _ => {}
        }
        // Generic escape code (C++ printCharHexEscape).
        print_char_hex_escape(s, onechar);
        return;
    }
    // C++ `StringManager::writeUtf8(s, onechar)` — emit the UTF-8 bytes of the
    // codepoint.  `char::from_u32` yields the same bytes Rust's UTF-8 encoder
    // and the C++ writer produce for any valid scalar value.
    if let Some(c) = char::from_u32(onechar as u32) {
        s.push(c);
    }
}

/// The Rust spelling of one codepoint inside a double-quoted string body.
///
/// (kuna outlang) Rust's escape set is a strict subset of C's in the ways that
/// matter here: it has no `\a`/`\b`/`\v`/`\f`, so those become `\xNN`; and a
/// single quote inside a `"..."` must be BARE, because `\'` is only an escape in
/// a character literal and `"PCRE\'s"` does not tokenize. Everything else --
/// `\0`, `\t`, `\n`, `\r`, `\\`, `\"`, printable ASCII, and any valid scalar
/// value emitted as UTF-8 -- spells identically in both languages.
pub fn print_unicode_rust(s: &mut String, onechar: int4) {
    if unicode_needs_escape(onechar) {
        match onechar {
            0 => s.push_str("\\0"),
            9 => s.push_str("\\t"),
            10 => s.push_str("\\n"),
            13 => s.push_str("\\r"),
            92 => s.push_str("\\\\"),
            0x22 => s.push_str("\\\""),
            // A bare `'` -- escaping it is what breaks the tokenizer.
            0x27 => s.push('\''),
            _ => print_char_hex_escape(s, onechar),
        }
        return;
    }
    if let Some(c) = char::from_u32(onechar as u32) {
        s.push(c);
    }
}

/// The string body of C++ `PrintC::push_integer` (printc.cc:1407-1434) — the
/// byte-for-byte token characters for an integer constant, given the
/// already-resolved sign decision and display format.
///
/// Mirrors the C++ `ostringstream t` construction exactly: optional leading
/// `-`, then the format-specific digits (`0x`+lower-hex / decimal / `0`+octal /
/// quoted char / `0b`+binary), then the optional `U` and size suffix.
///
/// `print_negsign`/`val`/`display_fmt`/`sz` are the values the C++ computes
/// before line 1407 (the sign-stripping at printc.cc:1381-1391 and the
/// hex/dec decision at printc.cc:1393-1405); [`resolve_integer_format`] computes
/// them so callers can reproduce the full path.  `force_unsigned`/`force_sized`
/// are the `vn->isUnsignedPrint()`/`isLongPrint()` flags (printc.cc:1378-1379);
/// `wide_char_prefix` is `doEmitWideCharPrefix()` (printc.cc:1417);
/// `size_suffix` is the `sizeSuffix` member (printc.cc:1433).
#[allow(clippy::too_many_arguments)]
pub fn format_integer_token(
    print_negsign: bool,
    val: uintb,
    display_fmt: u32,
    sz: int4,
    force_unsigned: bool,
    force_sized: bool,
    wide_char_prefix: bool,
    size_suffix: &str,
) -> String {
    use std::fmt::Write;
    let mut t = String::new();
    if print_negsign {
        t.push('-');
    }
    if display_fmt == display_format::FORCE_HEX {
        let _ = write!(t, "0x{val:x}");
    } else if display_fmt == display_format::FORCE_DEC {
        let _ = write!(t, "{val}");
    } else if display_fmt == display_format::FORCE_OCT {
        let _ = write!(t, "0{val:o}");
    } else if display_fmt == display_format::FORCE_CHAR {
        if wide_char_prefix && sz > 1 {
            t.push('L'); // wide character marker
        }
        t.push('\''); // char surrounded with single quotes
        if sz == 1 && val >= 0x80 {
            print_char_hex_escape(&mut t, val as int4);
        } else {
            print_unicode(&mut t, val as int4);
        }
        t.push('\'');
    } else {
        // Must be Symbol::force_bin
        t.push_str("0b");
        format_binary(&mut t, val);
    }
    if force_unsigned {
        t.push('U'); // force unsignedness explicitly
    }
    if force_sized {
        t.push_str(size_suffix);
    }
    t
}

/// (kuna) The sign of the `signed char` or `unsigned char` operand the byte
/// constant `vn` is compared with by `op`, when that operand prints without a
/// cast: C promotes it by that sign, so the constant must be its value.
fn compared_byte_sign(fd: &Funcdata, op: OpId, vn: VarnodeId) -> Option<bool> {
    use crate::dtype::type_metatype::TYPE_INT;
    let o = fd.obank().get(op)?;
    if !matches!(
        o.code(),
        OpCode::CPUI_INT_EQUAL
            | OpCode::CPUI_INT_NOTEQUAL
            | OpCode::CPUI_INT_LESS
            | OpCode::CPUI_INT_LESSEQUAL
            | OpCode::CPUI_INT_SLESS
            | OpCode::CPUI_INT_SLESSEQUAL
    ) {
        return None;
    }
    let other = if o.get_in(0)? == vn { o.get_in(1)? } else { o.get_in(0)? };
    let v = fd.vbank().get(other)?;
    if v.get_def().and_then(|d| fd.obank().get(d)).is_some_and(|d| d.code() == OpCode::CPUI_CAST) {
        return None;
    }
    let t = v.get_type_read_facing(op);
    (t.get_size() == 1 && t.is_char_print() && !t.is_core_type()).then(|| t.get_metatype() == TYPE_INT)
}

/// Whether `val` at `sz` bytes has a Rust byte-literal spelling.
///
/// Rust byte literals are one byte, and `format_integer_token`'s escape set
/// (`print_unicode`) emits `\n`/`\t`/`\r`/`\0`/`\\`/`\'` plus printable ASCII --
/// all of which a `b'...'` accepts. Anything wider, or a byte outside that set,
/// has no byte-literal form and is rendered as the integer instead.
fn rust_byte_literal_spellable(val: uintb, sz: int4) -> bool {
    if sz != 1 {
        return false;
    }
    matches!(val, 0x20..=0x7e) || matches!(val, 0 | 0x09 | 0x0a | 0x0d)
}

/// The `print_negsign`/`val`/`display_fmt` resolution C++ `push_integer`
/// performs before formatting (printc.cc:1381-1405).
///
/// `sign` is the signedness request; `force_hex`/`force_dec` are the active
/// `mods` bits.  Returns `(print_negsign, val_to_print, display_fmt)`.  The
/// caller still owns the `vn`/`Symbol`-driven `displayFormat` override and the
/// equate short-circuit (printc.cc:1368-1380), which need the W7 Varnode/Symbol
/// graph; `display_fmt_in` is whatever override they resolved (`0` for none).
pub fn resolve_integer_format(
    mut val: uintb,
    sz: int4,
    sign: bool,
    display_fmt_in: u32,
    force_hex: bool,
    force_dec: bool,
) -> (bool, uintb, u32) {
    let print_negsign;
    // Sign handling (printc.cc:1381-1391).
    if sign && display_fmt_in != display_format::FORCE_CHAR {
        let mask = calc_mask(sz);
        if sz > 0 {
            val &= mask;
        }
        let flip = val ^ mask;
        print_negsign = flip < val;
        if print_negsign {
            // C++ `val = flip+1;` — two's-complement magnitude.
            val = flip.wrapping_add(1);
        }
    } else {
        print_negsign = false;
    }

    // Hex/dec decision (printc.cc:1393-1405).
    let display_fmt = if display_fmt_in != display_format::NONE {
        display_fmt_in // forced by the Symbol or data-type
    } else if force_hex {
        display_format::FORCE_HEX
    } else if val <= 10 || force_dec {
        display_format::FORCE_DEC
    } else if most_natural_base(val) == 16 {
        display_format::FORCE_HEX
    } else {
        display_format::FORCE_DEC
    };
    (print_negsign, val, display_fmt)
}

/// The classification a host float resolves to (C++ `FloatFormat::floatclass`),
/// supplied by the caller of [`format_float_token`] from the
/// `glb->translate->getFloatFormat(sz)` decode plus
/// [`kuna_num::float::FloatFormat::get_host_float`] (W6, kuna-num).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloatClass {
    /// A normal finite value (the `printDecimal` path).
    Normal,
    /// Positive or negative infinity.
    Infinity,
    /// Not-a-number.
    Nan,
    /// No `FloatFormat` for the size (`FLOAT_UNKNOWN`).
    Unknown,
}

/// The string body of C++ `PrintC::push_float` (printc.cc:1449-1492) — the
/// byte-for-byte token characters for a floating-point constant.
///
/// The `FloatFormat` decode (`getHostFloat`/`extractSign`/`printDecimal`) is a
/// W6 boundary (`FloatFormat`, `float.cc`, a separate item).  In particular
/// `printDecimal` is the shortest-round-trip precision loop at float.cc:446-479
/// — **not** a fixed-precision `%g` — so it must come from `FloatFormat`, not be
/// reinvented here.  This function therefore takes the *already-decoded*
/// results: the [`FloatClass`], the sign, and (for [`FloatClass::Normal`]) the
/// [`kuna_num::float::FloatFormat::print_decimal`]`(floatval, force_scinote)`
/// string the caller obtained from `FloatFormat`.  It reproduces only the parts
/// that live in `push_float`
/// itself: the `INFINITY`/`NAN`/`FLOAT_UNKNOWN` names (printc.cc:1454-1469) and
/// the `.0` suffix forced onto a non-scientific decimal that doesn't already
/// look like a float (printc.cc:1477-1487).
///
/// `force_scinote` is the active `mods & force_scinote` bit (printc.cc:1472);
/// when set the C++ skips the `.0` fix-up (the scientific form always has an
/// `e`), so `printed_decimal` is returned verbatim.
pub fn format_float_token(
    class: FloatClass,
    sign: bool,
    printed_decimal: &str,
    force_scinote: bool,
) -> String {
    match class {
        FloatClass::Unknown => "FLOAT_UNKNOWN".to_string(),
        FloatClass::Infinity => {
            if sign {
                "-INFINITY".to_string()
            } else {
                "INFINITY".to_string()
            }
        }
        FloatClass::Nan => {
            if sign {
                "-NAN".to_string()
            } else {
                "NAN".to_string()
            }
        }
        FloatClass::Normal => {
            if force_scinote {
                // C++ `token = format->printDecimal(floatval, true)` — used as is.
                printed_decimal.to_string()
            } else {
                let mut token = printed_decimal.to_string();
                // printc.cc:1477-1487: force the token to look like a float.
                let looks_like_float = token.bytes().any(|c| c == b'.' || c == b'e');
                if !looks_like_float {
                    token.push_str(".0");
                }
                token
            }
        }
    }
}

/// C++ `PrintC::genericFunctionName` (printc.cc:3516-3526), the non-kuna
/// (`func_<addr>`) branch.
///
/// The kuna angr-style `sub_<addr>` branch (printc.cc:3519-3520) is gated on
/// `kunaAngrNaming(glb)`, an Architecture query the caller owns; pass the
/// already-decided flag.  When `angr_naming` is true the caller substitutes
/// `kunaFunctionName(addr)` (the `kuna_naming` module); this function produces
/// the plain `func_` + raw address form.
pub fn generic_function_name(addr: &Address) -> KunaResult<String> {
    let mut s = String::from("func_");
    addr.print_raw(&mut s)?;
    Ok(s)
}

/// C++ `PrintC::genericTypeName` (printc.cc:3532-3558).
///
/// A generic name for an unnamed data-type: an `unk*` prefix by metatype with
/// the size appended, or a `BADSPACEBASE`/`BADTYPE` sentinel.  Transcribed
/// case-for-case.
pub fn generic_type_name(metatype: type_metatype, size: int4) -> String {
    use std::fmt::Write;
    use type_metatype::*;
    let mut s = String::new();
    let prefix = match metatype {
        TYPE_INT => "unkint",
        TYPE_UINT => "unkuint",
        TYPE_UNKNOWN => "unkbyte",
        TYPE_SPACEBASE => return "BADSPACEBASE".to_string(),
        TYPE_FLOAT => "unkfloat",
        _ => return "BADTYPE".to_string(),
    };
    s.push_str(prefix);
    let _ = write!(s, "{size}");
    s
}

// ===========================================================================
// Opcode -> token dispatch (printc.hh:289-351)
// ===========================================================================

/// How a `PcodeOp` is pushed onto the RPN stack by the `PrintC` `op*` override
/// (the C++ inline bodies in printc.hh:289-351).
///
/// This is the *data* half of those overrides: which [`OpToken`] and which RPN
/// form.  The *emission* (the actual `opBinary`/`opUnary`/`opFunc`/`opTypeCast`
/// call that pushes onto the stack and drives `Emit`) is the W9 stub.
#[derive(Debug, Clone, Copy)]
pub enum OpEmitKind {
    /// `opBinary(&token, op)` — a binary operator (printc.hh `opBinary` form).
    Binary(&'static OpToken),
    /// `opUnary(&token, op)` — a unary-prefix operator (printc.hh `opUnary` form).
    Unary(&'static OpToken),
    /// `opFunc(op)` — a functional `name(args)` form (printc.cc:444).
    Func,
    /// `opTypeCast(op)` — a type-cast form (printc.cc:468).
    TypeCast,
    /// The op has a hand-written override (`opLoad`/`opStore`/`opCall`/… and the
    /// no-op `opMultiequal`/`opIndirect`); not a simple table entry.
    Custom,
}

/// C++ `TypeOpSubpiece::computeByteOffsetForComposite(op)` (typeop.cc:2197): the
/// byte offset of the truncated piece into the assumed composite input, by
/// endianness.  `byteOff = isBigEndian ? (in0Size - outSize - lsb) : lsb`.
fn subpiece_byte_offset_for_composite(fd: &Funcdata, op: OpId) -> int8 {
    let o = match fd.obank().get(op) {
        Some(o) => o,
        None => return 0,
    };
    let lsb = o
        .get_in(1)
        .and_then(|v| fd.vbank().get(v))
        .map(|v| v.get_offset() as int8)
        .unwrap_or(0);
    let in0 = match o.get_in(0) {
        Some(v) => v,
        None => return lsb,
    };
    let big_endian = fd
        .vbank()
        .get(in0)
        .map(|v| v.get_space().is_big_endian())
        .unwrap_or(false);
    if big_endian {
        let in0_size = fd.vbank().get(in0).map(|v| v.get_size()).unwrap_or(0) as int8;
        let out_size = o
            .get_out()
            .and_then(|v| fd.vbank().get(v))
            .map(|v| v.get_size())
            .unwrap_or(0) as int8;
        in0_size - out_size - lsb
    } else {
        lsb
    }
}

/// The token/form each `PcodeOp` maps to in the C++ `PrintC` inline `op*`
/// overrides (printc.hh:289-351).
///
/// Returns the [`OpEmitKind`] for the opcodes whose override is a one-line
/// `opBinary`/`opUnary`/`opFunc`/`opTypeCast` delegation; [`OpEmitKind::Custom`]
/// for the opcodes with a hand-written body in printc.cc (those are stub-noted).
/// This is the faithful dispatch table; the emission it feeds is the W9 stub.
pub fn op_emit_kind(opcode: kuna_num::opcodes::OpCode) -> OpEmitKind {
    use kuna_num::opcodes::OpCode::*;
    use tokens::*;
    match opcode {
        // Comparisons (printc.hh:289-294, 319-322).
        CPUI_INT_EQUAL => OpEmitKind::Binary(&EQUAL),
        CPUI_INT_NOTEQUAL => OpEmitKind::Binary(&NOT_EQUAL),
        CPUI_INT_SLESS => OpEmitKind::Binary(&LESS_THAN),
        CPUI_INT_SLESSEQUAL => OpEmitKind::Binary(&LESS_EQUAL),
        CPUI_INT_LESS => OpEmitKind::Binary(&LESS_THAN),
        CPUI_INT_LESSEQUAL => OpEmitKind::Binary(&LESS_EQUAL),
        CPUI_FLOAT_EQUAL => OpEmitKind::Binary(&EQUAL),
        CPUI_FLOAT_NOTEQUAL => OpEmitKind::Binary(&NOT_EQUAL),
        CPUI_FLOAT_LESS => OpEmitKind::Binary(&LESS_THAN),
        CPUI_FLOAT_LESSEQUAL => OpEmitKind::Binary(&LESS_EQUAL),
        // Integer arithmetic (printc.hh:297-313).
        CPUI_INT_ADD => OpEmitKind::Binary(&BINARY_PLUS),
        CPUI_INT_SUB => OpEmitKind::Binary(&BINARY_MINUS),
        CPUI_INT_XOR => OpEmitKind::Binary(&BITWISE_XOR),
        CPUI_INT_AND => OpEmitKind::Binary(&BITWISE_AND),
        CPUI_INT_OR => OpEmitKind::Binary(&BITWISE_OR),
        CPUI_INT_LEFT => OpEmitKind::Binary(&SHIFT_LEFT),
        CPUI_INT_RIGHT => OpEmitKind::Binary(&SHIFT_RIGHT),
        CPUI_INT_SRIGHT => OpEmitKind::Binary(&SHIFT_SRIGHT),
        CPUI_INT_MULT => OpEmitKind::Binary(&MULTIPLY),
        CPUI_INT_DIV => OpEmitKind::Binary(&DIVIDE),
        CPUI_INT_SDIV => OpEmitKind::Binary(&DIVIDE),
        CPUI_INT_REM => OpEmitKind::Binary(&MODULO),
        CPUI_INT_SREM => OpEmitKind::Binary(&MODULO),
        // Integer unary (printc.hh:302-303).
        CPUI_INT_2COMP => OpEmitKind::Unary(&UNARY_MINUS),
        CPUI_INT_NEGATE => OpEmitKind::Unary(&BITWISE_NOT),
        // Integer functional (printc.hh:299-301).
        CPUI_INT_CARRY => OpEmitKind::Func,
        CPUI_INT_SCARRY => OpEmitKind::Func,
        CPUI_INT_SBORROW => OpEmitKind::Func,
        // Boolean (printc.hh:316-318).
        CPUI_BOOL_XOR => OpEmitKind::Binary(&BOOLEAN_XOR),
        CPUI_BOOL_AND => OpEmitKind::Binary(&BOOLEAN_AND),
        CPUI_BOOL_OR => OpEmitKind::Binary(&BOOLEAN_OR),
        // Float arithmetic (printc.hh:324-336).
        CPUI_FLOAT_ADD => OpEmitKind::Binary(&FLOAT_PLUS),
        CPUI_FLOAT_DIV => OpEmitKind::Binary(&DIVIDE),
        CPUI_FLOAT_MULT => OpEmitKind::Binary(&FLOAT_MULTIPLY),
        CPUI_FLOAT_SUB => OpEmitKind::Binary(&BINARY_MINUS),
        CPUI_FLOAT_NEG => OpEmitKind::Unary(&UNARY_MINUS),
        CPUI_FLOAT_NAN => OpEmitKind::Func,
        CPUI_FLOAT_ABS => OpEmitKind::Func,
        CPUI_FLOAT_SQRT => OpEmitKind::Func,
        CPUI_FLOAT_CEIL => OpEmitKind::Func,
        CPUI_FLOAT_FLOOR => OpEmitKind::Func,
        CPUI_FLOAT_ROUND => OpEmitKind::Func,
        CPUI_FLOAT_FLOAT2FLOAT => OpEmitKind::TypeCast,
        CPUI_FLOAT_TRUNC => OpEmitKind::TypeCast,
        // Cast (printc.hh:341).
        CPUI_CAST => OpEmitKind::TypeCast,
        // Misc functional (printc.hh:339, 350-351).
        CPUI_PIECE => OpEmitKind::Func,
        CPUI_POPCOUNT => OpEmitKind::Func,
        CPUI_LZCOUNT => OpEmitKind::Func,
        // Everything else has a hand-written override (printc.cc) or is a no-op
        // (opMultiequal/opIndirect, printc.hh:337-338).
        _ => OpEmitKind::Custom,
    }
}

// ===========================================================================
// The RPN/Emit-driven body of PrintC (w10-printc-body)
// ===========================================================================
//
// The `PrintLanguage` RPN driver (`pushOp`/`pushAtom`/`pushVn`/`recurse`/
// `emitOp`/`emitAtom`/`opBinary`/`opUnary`/`parentheses`, printlanguage.cc:
// 129-580) is now **ported** as the `impl PrintC` block below, driving the real
// `Emit` back-end (`prettyprint.rs`'s `EmitNoMarkup`).  It is byte-faithfully
// unit-tested against the C++ `emitOp`/`emitAtom`/`parentheses` logic (see the
// `rpn_*` tests) — `a + b`, `x = a`, `-a`, `a * (b + c)`, `a + b * c`,
// associativity, the negate-token flip, all match the upstream emitter.
//
// What is NOT yet driven over a real function body is the per-op IR leaf
// expansion (`recurse`'s `defOp->getOpcode()->push(...)` implied-op dispatch
// and `pushVnExplicit`'s Symbol/HighVariable/Datatype/constant resolution) plus
// the structured-/flat-block walk (`emitBlock*`).  Those are blocked NOT in the
// printer but UPSTREAM: the merged tree's decompilation passes (heritage /
// simplification / merge / type + proto recovery / block structuring) are
// stubs, so the IR reaching the printer is raw lifted p-code with no
// HighVariables-with-symbols, no recovered types, and **empty `sblocks`**.
// Printing it would emit non-C garbage, not byte-parity.  Those edges are
// `// STUB(decompile-passes)` (LOSS-130 / W10) and fall to the upstream pass
// items; the RPN engine they feed is in place here.
//
// The remaining data this module provides (the token table, negate links,
// keyword constants, options, the constant/float/char formatters, and the
// opcode dispatch) is exactly what those bodies consume:
//   - `parentheses` (printlanguage.rs) reads the `tokens::*` precedence data;
//   - `push_integer`/`push_float`/`pushCharConstant` reduce to
//     `format_integer_token`/`format_float_token`/`print_unicode`;
//   - the `op*` overrides reduce to `op_emit_kind` + `op_binary`/`op_unary`/…;
//   - the option toggles (`PrintCOptions`) gate the stubbed branches.

// ===========================================================================
// PrintEmit — the emit back-end selector (static, no-vtable delegation)
// ===========================================================================

/// The low-level [`Emit`] back-end `PrintC` drives, selected between the
/// byte-exact plain-text sink ([`EmitNoMarkup`], the `print C` datatest path)
/// and the packed clang token-markup sink ([`EmitMarkup`], the ghidra-mode
/// `decompileAt` `<function>` document).
///
/// C++ swaps a heap `Emit *lowlevel` in `EmitPrettyPrint::setMarkup`
/// (prettyprint.cc:2531); this port holds the two back-ends in a concrete enum
/// so every one of the ~260 `self.emit.<method>()` call sites in `PrintC` stays
/// a **static** call that matches on the active variant — no `Box<dyn Emit>`,
/// no vtable on the hot path (the standalone datatest path is always
/// `NoMarkup`).  Mirrors the [`crate::prettyprint::LowLevel`] precedent
/// (prettyprint.rs:1740) but delegates the FULL `Emit` surface by static match
/// rather than through a `&mut dyn Emit` re-dispatch.
///
/// The delegation MUST cover every `Emit` method — required AND
/// default-provided — because [`EmitNoMarkup`] overrides `tag_line`
/// (pending-brace absorption, prettyprint.rs:603) and `clear`: a method left to
/// fall through to a `PrintEmit` trait default would silently diverge the
/// byte-exact `print C` output the 675 datatests pin.
#[derive(Debug)]
pub enum PrintEmit {
    /// The plain-text back-end (`print C`, the byte-exact datatest path).
    NoMarkup(EmitNoMarkup),
    /// The packed clang token-markup back-end (ghidra-mode `decompileAt`).
    Markup(EmitMarkup),
    /// The line-breaking printer over the plain-text back-end, active once
    /// `option maxlinewidth` sets a line size.
    Pretty(Box<EmitPrettyPrint>),
}

/// Forward one [`Emit`] call to whichever [`PrintEmit`] variant is active — the
/// static match that stands in for C++'s `Emit *` vtable dispatch.
macro_rules! pe_forward {
    ($self:ident . $method:ident ( $($arg:expr),* )) => {
        match $self {
            PrintEmit::NoMarkup(e) => e.$method($($arg),*),
            PrintEmit::Markup(e) => e.$method($($arg),*),
            PrintEmit::Pretty(e) => e.$method($($arg),*),
        }
    };
}

impl PrintEmit {
    /// The plain-text sink, directly or under the line-breaking printer.
    fn plain_mut(&mut self) -> Option<&mut EmitNoMarkup> {
        match self {
            PrintEmit::NoMarkup(e) => Some(e),
            PrintEmit::Pretty(e) => match e.lowlevel_mut() {
                LowLevel::NoMarkup(s) => Some(s),
                LowLevel::Markup(_) => None,
            },
            PrintEmit::Markup(_) => None,
        }
    }
    /// Reset the active back-end's output buffer (C++ `Emit::setOutputStream`),
    /// dispatched to the concrete leaf (both leaves clear their owned sink).
    /// Type-divergent (not on the [`Emit`] trait): the leaves' sinks differ.
    pub fn set_output_stream(&mut self) {
        match self {
            PrintEmit::Markup(e) => e.set_output_stream(),
            _ => {
                if let Some(s) = self.plain_mut() {
                    s.set_output_stream();
                }
            }
        }
    }
    /// Borrow the accumulated plain text (the `EmitNoMarkup` standalone
    /// `doc_function_full` return).  The markup leaf holds packed bytes, not
    /// text, so it yields `""` (mirrors [`crate::prettyprint::LowLevel::output`]).
    pub fn output_str(&self) -> &str {
        match self {
            PrintEmit::NoMarkup(e) => e.output(),
            PrintEmit::Markup(_) => "",
            PrintEmit::Pretty(e) => e.output(),
        }
    }
    /// Take ownership of the accumulated packed markup bytes (the `EmitMarkup`
    /// `doc_function_markup` return); empty on the plain-text leaf.
    pub fn take_markup_bytes(&mut self) -> Vec<u8> {
        match self {
            PrintEmit::Markup(e) => e.take_output(),
            _ => Vec::new(),
        }
    }
    /// Take the structured associations captured by the markup leaf.
    pub fn take_markup_provenance(&mut self) -> MarkupProvenance {
        match self {
            PrintEmit::Markup(e) => e.take_provenance(),
            _ => MarkupProvenance::default(),
        }
    }
    /// Take the root statement associations captured by the plain-text leaf.
    pub fn take_plain_statement_provenance(&mut self) -> MarkupProvenance {
        self.plain_mut().map(|e| e.take_statement_provenance()).unwrap_or_default()
    }
    /// Enable or disable the plain-text statement-root sidecar.
    pub fn set_plain_statement_provenance(&mut self, val: bool) {
        if let Some(e) = self.plain_mut() {
            e.set_capture_statement_provenance(val);
        }
    }
    /// Enable or disable token capture on the markup leaf.
    pub fn set_capture_tokens(&mut self, val: bool) {
        if let PrintEmit::Markup(e) = self {
            e.set_capture_tokens(val);
        }
    }
    /// Take the tokens captured by the markup leaf.
    pub fn take_markup_tokens(&mut self) -> Vec<crate::prettyprint::EmitToken> {
        match self {
            PrintEmit::Markup(e) => e.take_tokens(),
            _ => Vec::new(),
        }
    }
    /// Whether the plain-text statement-root sidecar is active.
    pub fn captures_plain_statement_provenance(&self) -> bool {
        match self {
            PrintEmit::NoMarkup(e) => e.captures_statement_provenance(),
            PrintEmit::Pretty(e) => match e.lowlevel() {
                LowLevel::NoMarkup(s) => s.captures_statement_provenance(),
                LowLevel::Markup(_) => false,
            },
            PrintEmit::Markup(_) => false,
        }
    }
}

// The FULL `Emit` surface (prettyprint.rs:235-492), each method static-delegated
// to the active leaf.  Required AND default-provided methods are ALL forwarded
// so no call can fall through to a `PrintEmit` default that would diverge from
// the leaf (`EmitNoMarkup` overrides `tag_line`/`clear`; see the type doc).
// The statement and brace calls also keep the dangling-label record
// (`kuna_labelstmt`).
impl Emit for PrintEmit {
    fn state(&self) -> &EmitBase { pe_forward!(self.state()) }
    fn state_mut(&mut self) -> &mut EmitBase { pe_forward!(self.state_mut()) }

    fn begin_document(&mut self) -> int4 { pe_forward!(self.begin_document()) }
    fn end_document(&mut self, id: int4) { pe_forward!(self.end_document(id)) }
    fn begin_function(&mut self) -> int4 {
        self.state_mut().dangling_label = false;
        pe_forward!(self.begin_function())
    }
    fn end_function(&mut self, id: int4) { pe_forward!(self.end_function(id)) }
    fn begin_block(&mut self, blockref: int4) -> int4 { pe_forward!(self.begin_block(blockref)) }
    fn end_block(&mut self, id: int4) { pe_forward!(self.end_block(id)) }

    fn tag_line(&mut self) { pe_forward!(self.tag_line()) }
    fn tag_line_indent(&mut self, indent: int4) { pe_forward!(self.tag_line_indent(indent)) }

    fn begin_return_type(&mut self, markup: &MarkupRef) -> int4 { pe_forward!(self.begin_return_type(markup)) }
    fn end_return_type(&mut self, id: int4) { pe_forward!(self.end_return_type(id)) }
    fn begin_var_decl(&mut self, markup: &MarkupRef) -> int4 { pe_forward!(self.begin_var_decl(markup)) }
    fn end_var_decl(&mut self, id: int4) { pe_forward!(self.end_var_decl(id)) }
    fn begin_statement(&mut self, markup: &MarkupRef) -> int4 {
        self.state_mut().dangling_label = false;
        pe_forward!(self.begin_statement(markup))
    }
    fn end_statement(&mut self, id: int4) { pe_forward!(self.end_statement(id)) }
    fn begin_func_proto(&mut self) -> int4 { pe_forward!(self.begin_func_proto()) }
    fn end_func_proto(&mut self, id: int4) { pe_forward!(self.end_func_proto(id)) }

    fn tag_variable(&mut self, name: &str, hl: SyntaxHighlight, markup: &MarkupRef) { pe_forward!(self.tag_variable(name, hl, markup)) }
    fn tag_op(&mut self, name: &str, hl: SyntaxHighlight, markup: &MarkupRef) { pe_forward!(self.tag_op(name, hl, markup)) }
    fn tag_func_name(&mut self, name: &str, hl: SyntaxHighlight, markup: &MarkupRef) { pe_forward!(self.tag_func_name(name, hl, markup)) }
    fn tag_type(&mut self, name: &str, hl: SyntaxHighlight, markup: &MarkupRef) { pe_forward!(self.tag_type(name, hl, markup)) }
    fn tag_field(&mut self, name: &str, hl: SyntaxHighlight, off: int4, markup: &MarkupRef) { pe_forward!(self.tag_field(name, hl, off, markup)) }
    fn tag_bit_field(&mut self, name: &str, hl: SyntaxHighlight, id: int4, markup: &MarkupRef) { pe_forward!(self.tag_bit_field(name, hl, id, markup)) }
    fn tag_comment(&mut self, name: &str, hl: SyntaxHighlight, spc: &std::rc::Rc<AddrSpace>, off: uintb) { pe_forward!(self.tag_comment(name, hl, spc, off)) }
    fn tag_label(&mut self, name: &str, hl: SyntaxHighlight, spc: &std::rc::Rc<AddrSpace>, off: uintb) { pe_forward!(self.tag_label(name, hl, spc, off)) }
    fn tag_case_label(&mut self, name: &str, hl: SyntaxHighlight, markup: &MarkupRef, value: uintb) { pe_forward!(self.tag_case_label(name, hl, markup, value)) }
    fn print(&mut self, data: &str, hl: SyntaxHighlight) { pe_forward!(self.print(data, hl)) }

    fn open_paren(&mut self, paren: &str, id: int4) -> int4 { pe_forward!(self.open_paren(paren, id)) }
    fn close_paren(&mut self, paren: &str, id: int4) { pe_forward!(self.close_paren(paren, id)) }
    fn open_group(&mut self) -> int4 { pe_forward!(self.open_group()) }
    fn close_group(&mut self, id: int4) { pe_forward!(self.close_group(id)) }
    fn clear(&mut self) { pe_forward!(self.clear()) }
    fn set_markup(&mut self, val: bool) { pe_forward!(self.set_markup(val)) }
    fn set_packed_output(&mut self, val: bool) { pe_forward!(self.set_packed_output(val)) }
    fn start_indent(&mut self) -> int4 { pe_forward!(self.start_indent()) }
    fn stop_indent(&mut self, id: int4) { pe_forward!(self.stop_indent(id)) }
    fn start_comment(&mut self) -> int4 { pe_forward!(self.start_comment()) }
    fn stop_comment(&mut self, id: int4) { pe_forward!(self.stop_comment(id)) }
    fn flush(&mut self) -> KunaResult<()> { pe_forward!(self.flush()) }
    fn set_max_line_size(&mut self, mls: int4) -> KunaResult<()> { pe_forward!(self.set_max_line_size(mls)) }
    fn get_max_line_size(&self) -> int4 { pe_forward!(self.get_max_line_size()) }
    fn set_comment_fill(&mut self, fill: &str) { pe_forward!(self.set_comment_fill(fill)) }
    fn emits_markup(&self) -> bool { pe_forward!(self.emits_markup()) }
    fn reset_defaults(&mut self) { pe_forward!(self.reset_defaults()) }

    fn get_paren_level(&self) -> int4 { pe_forward!(self.get_paren_level()) }
    fn get_indent_increment(&self) -> int4 { pe_forward!(self.get_indent_increment()) }
    fn set_indent_increment(&mut self, val: int4) { pe_forward!(self.set_indent_increment(val)) }
    fn spaces(&mut self, num: int4, bump: int4) { pe_forward!(self.spaces(num, bump)) }
    fn open_brace_indent(&mut self, brace: &str, style: EmitBraceStyle) -> int4 {
        self.state_mut().dangling_label = false;
        pe_forward!(self.open_brace_indent(brace, style))
    }
    fn open_brace(&mut self, brace: &str, style: EmitBraceStyle) {
        self.state_mut().dangling_label = false;
        pe_forward!(self.open_brace(brace, style))
    }
    fn close_brace_indent(&mut self, brace: &str, id: int4) {
        self.settle_dangling_label();
        pe_forward!(self.close_brace_indent(brace, id))
    }
    fn set_pending_brace(&mut self, style: EmitBraceStyle) { pe_forward!(self.set_pending_brace(style)) }
    fn has_pending_brace(&self) -> bool { pe_forward!(self.has_pending_brace()) }
    fn cancel_pending_brace(&mut self) { pe_forward!(self.cancel_pending_brace()) }
    fn pending_brace_indent_id(&self) -> int4 { pe_forward!(self.pending_brace_indent_id()) }
    fn emit_pending(&mut self) { pe_forward!(self.emit_pending()) }
}

// ===========================================================================
// PrintC — the stateful c-language printer object (the `glb->print` the
// `Architecture` owns).  (w9x-arch-engine-glue)
// ===========================================================================

/// Convert an `options::BraceStyle` (the PrintC-option enum) to the
/// `prettyprint::BraceStyle` the [`Emit`] driver consumes.  Both are the same
/// 3-variant `same_line`/`next_line`/`skip_line` enum (printc.hh:252-255 vs
/// emit.hh); the conversion is the identity mapping.
pub(crate) fn to_emit_brace(style: BraceStyle) -> EmitBraceStyle {
    match style {
        BraceStyle::SameLine => EmitBraceStyle::SameLine,
        BraceStyle::NextLine => EmitBraceStyle::NextLine,
        BraceStyle::SkipLine => EmitBraceStyle::SkipLine,
    }
}

/// \brief The c-language print object (C++ `class PrintC : public
/// PrintLanguage`, printc.hh:138).
///
/// In C++ `PrintC` *is-a* `PrintLanguage`, owning the [`PrintContext`] member
/// state (mod/scope stacks, comment/namespace defaults) and an `Emit *` driver,
/// plus the c-language [`PrintCOptions`].  The [`Architecture`](crate::architecture::Architecture)
/// holds it as `glb->print`.  This port carries:
///
///   * the **[`PrintCOptions`]** (the option toggles the `option NAME VALUE`
///     command flips through `ArchOptionContext`),
///   * the **[`PrintContext`]** (the shared print-modification / comment /
///     namespace state),
///   * the **language name** (`"c-language"`, the `getName()` the options
///     `print_is_c_language` predicate reads),
///   * the **flat** flag (`print C flat`, C++ `flat` mod bit), and
///   * an owned **[`EmitNoMarkup`]** back-end (the plain-text `print C` sink).
///
/// ## What `doc_function` emits today
///
/// [`doc_function`](PrintC::doc_function) faithfully transcribes the **shell**
/// of C++ `PrintC::docFunction` / `emitFunctionDeclaration` (printc.cc:2726,
/// 2790) — `beginFunction` → header comment line → the prototype declaration
/// (return type, function name, parenthesized parameters) → `openBraceIndent`
/// → … → `closeBraceIndent` → `endFunction` → `flush` — driving the **real**
/// [`Emit`] primitives.  The function **body** (`emitLocalVarDecls` +
/// `emitBlockGraph`, the per-statement RPN expression emission) is the
/// `// STUB(W9-emit)` RPN/`Emit` driver documented in this module's header
/// (`pushVn`/`recurse`/`emitOp` against the IR), absent from the merged tree;
/// the body slot emits a single marker comment line so the C output is a
/// structurally-complete, compilable-looking function shell (a real signature +
/// matched braces), not full byte-parity C.  The W9 closure fills the body in.
pub struct PrintC {
    /// The c-language options (C++ the `option_*` members).
    pub options: PrintCOptions,
    /// The shared print context (mod/scope stacks, comment/namespace state).
    pub context: PrintContext,
    /// The language name (C++ `PrintLanguage::name`, `"c-language"`).
    name: String,
    /// Whether `print C flat` is active (C++ the `flat` mod bit).
    flat: bool,
    /// The emit back-end (C++ the bound `Emit *`).  Defaults to the plain-text
    /// [`EmitNoMarkup`] for the byte-exact `print C` path; [`set_markup`](PrintC::set_markup)
    /// swaps in the packed clang [`EmitMarkup`] for the ghidra-mode `decompileAt`
    /// `<function>` document.  A concrete enum (not `Box<dyn Emit>`), so the
    /// ~260 `self.emit.<method>()` sites stay static (see [`PrintEmit`]).
    pub(crate) emit: PrintEmit,
    /// The `option maxlinewidth` line size for plain-text output; `None` (the
    /// kuna default) prints each statement on one line.
    plain_line_size: Option<int4>,
    /// (kuna) Scoped raw pointer to the [`Funcdata`] currently being emitted,
    /// live ONLY for the duration of [`emit_function_document`](PrintC::emit_function_document).
    /// Lets the fd-free RPN leaf emitters ([`emit_atom`](PrintC::emit_atom) /
    /// [`emit_op`](PrintC::emit_op)) resolve an [`Atom`]'s carried op/varnode
    /// arena key back to the `get_time()` / `get_create_index()` the `<ast>`
    /// stamps — WITHOUT threading `fd` through the pure RPN engine (which the
    /// synthetic `rpn_*` unit tests drive fd-free).  Dereferenced only when the
    /// markup back-end is active (`emits_markup()`); the plain-text datatest path
    /// never touches it, so its byte output is unaffected.  `None` outside body
    /// emission.
    emit_fd: Option<*const Funcdata>,
    /// The reverse-polish-notation operator stack (C++ `PrintLanguage::revpol`).
    /// Owned here because `printlanguage.rs` deferred its RPN driver to this
    /// closure (the driver and the `PrintC` op-emitters are one unit).
    revpol: Vec<ReversePolish>,
    /// The pending data-flow node stack (C++ `PrintLanguage::nodepend`).
    nodepend: Vec<crate::printlanguage::NodePending>,
    /// How much of `nodepend` is claimed (C++ `PrintLanguage::pending`).
    pending: usize,
    /// Comment placement / walk state for the function being printed (C++
    /// `PrintLanguage::commsorter`).  Seeded by [`setup_comments`] at the start of
    /// the body and consulted by `emit_comment_block_tree`/`emit_comment_group`.
    commsorter: crate::comment::CommentSorter,
    /// (kuna `voidtailreturn`) The one `CPUI_RETURN` op `emit_basic_block_ops`
    /// must skip: the function's own trailing bare `return;` in a void function.
    /// Computed once per function by [`elidable_void_tail_return`] at the top of
    /// [`emit_function_body`](PrintC::emit_function_body) and cleared after, so it
    /// is live only for that function's emission.
    void_tail_return: Option<OpId>,
    /// (kuna `tailform`) The `RETURN` of the leaf being emitted that the leaf
    /// leaves out ([`crate::p8_structure::kuna_tailform::skipped_return`]).
    tailform_skip: Option<OpId>,
    /// (kuna `iteregion auto`) The condition leaves' assignments the selects
    /// being emitted print as their `:` values.
    pub(crate) select_skip: Vec<OpId>,
    /// (kuna `storesink`) The stores printed in both arms of the select they
    /// follow, planned per function before its declarations.
    store_sinks: Vec<crate::p8_structure::kuna_storesink::StoreSink>,
    /// (kuna `carmelc`) The saturating operations printed as calls of `ccarm`'s
    /// own functions, planned per function before its declarations.
    pub(super) tasking_idioms: super::kuna_taskingidioms::Idioms,
    /// (kuna) The operations whose machine result can wrap, planned per function
    /// ([`super::kuna_wordhelpers`]).
    pub(super) wrapping: std::collections::BTreeMap<OpId, super::kuna_wordhelpers::Wrap>,
    /// (kuna) The stores of two CODE words that print as one call
    /// ([`crate::kuna_codespace::pairs`]).
    code_pairs: Vec<(OpId, OpId)>,
    /// (kuna `stackguard fold`) The TLS base variables printed as their register.
    tls_folds: std::collections::BTreeSet<crate::context::HighVariableId>,
    /// (kuna `storesink`) The store being printed in place of an arm's
    /// assignment, and that assignment, whose value the store prints.
    sink_value: Option<(OpId, OpId)>,
    /// (kuna `voidtailreturn`) The `default:` arm (switch, case index) of the
    /// switch a void function ends with, when that arm only returns.
    void_tail_default: Option<(BlockId, usize)>,
    /// (kuna `voidtailreturn break`) The leaves whose bare `return;` prints as
    /// `break;`, and every bare `return;` leaf of a loop the function ends with
    /// ([`crate::p9_emit::kuna_voidtailloop::void_exits`]).
    loop_breaks: Vec<BlockId>,
    pub(crate) loop_exit_returns: std::collections::BTreeSet<BlockId>,
    /// (kuna `loopexitcond`) The condition block being emitted prints negated:
    /// each `&&` prints as `||` and each `||` as `&&` (its leaves print their
    /// false edges).
    pub(crate) negate_condition_ops: bool,
    /// (kuna `voidtailreturn break`) The leaf being emitted is in `loop_breaks`.
    return_as_break: bool,
    /// (kuna `gotonext`) The gotos left out or printed as `break;`, and the labels
    /// only they reached.  Computed per function at the top of
    /// [`emit_function_body`](PrintC::emit_function_body).
    pub(crate) goto_rewrites: crate::p8_structure::kuna_gotonext::GotoRewrites,
    /// (kuna `switchmerge`) The printed arms of each C `switch` whose arms differ
    /// from its own cases.  Computed per function with `goto_rewrites`.
    pub(crate) switch_plans: crate::p8_structure::kuna_switchmerge::SwitchPlans,
    /// (kuna `looptest`) The loops printed top-tested and the guards dropped.
    pub(crate) loop_tests: crate::p8_structure::kuna_looptest::LoopTests,
    /// (kuna `forstep`) The top-tested loops printed as `for`, with their headers.
    pub(crate) for_steps: std::collections::BTreeMap<BlockId, crate::p8_structure::kuna_forstep::Step>,
    /// (kuna) Resolved `realtypes` rendering context for the function currently
    /// being printed — the `Architecture::realtypes` gate plus the data-model fact
    /// (`long` is 8 bytes) needed to relabel residual `TYPE_UNKNOWN` (`xunknownN`)
    /// types as real C types.  Refreshed at the top of [`doc_function_full`] from
    /// the live `arch`; `OFF` until then (so an out-of-band print never relabels).
    pub(crate) rt_ctx: RealTypeCtx,
    /// (kuna outlang) The output language this document renders into.  Selects
    /// the surface vocabulary and capability record every language-varying site
    /// reads (`crate::kuna_lang`).  Refreshed per document alongside `rt_ctx`;
    /// `OutLang::C` until then, so an out-of-band print is never non-C.
    pub(crate) out_lang: crate::kuna_lang::OutLang,
    binder_notes: std::collections::BTreeMap<(u64, u32), std::collections::BTreeSet<String>>,
    /// (kuna warnstyle, DIV-39) Warning slugs collected under `warn_inline` by
    /// [`emit_comment_group`](PrintC::emit_comment_group) /
    /// [`emit_comment_func_header`](PrintC::emit_comment_func_header), flushed
    /// as one `// slug, slug` end-of-line comment by
    /// [`flush_eol_warnings`](PrintC::flush_eol_warnings) at the owning line's
    /// last token (statement `;`, `if (cond) {` header, prototype, ...).
    pub(crate) eol_warns: Vec<(
        String,
        std::rc::Rc<kuna_base::space::AddrSpace>,
        u64,
        Option<crate::kuna_functionwarnings::Warning>,
    )>,
    /// The analysis warnings the last plain render wrote, positioned in its text.
    warnings: Vec<crate::kuna_functionwarnings::Warning>,
    /// Per-document spelling for a local HighVariable whose recovered name
    /// collides in the C function scope. Body references consume the same map.
    local_name_overrides: std::collections::HashMap<crate::context::HighVariableId, String>,
    indirect_input_aliases: std::collections::HashSet<crate::context::HighVariableId>,
    pub(super) signature_param_names: std::collections::HashMap<i32, String>,
    pub(crate) go_suppressed_labels: std::collections::HashSet<BlockId>,
    /// Strict subpieces suppressed in favor of their overlap group's unique
    /// whole-value declaration. References resolve through the whole owner.
    local_name_aliases: std::collections::HashMap<crate::context::HighVariableId, crate::context::HighVariableId>,
    /// Grouped pieces that must remain independent declarations because no
    /// same-named unique whole owner exists. Their references are relative to
    /// their own declared object, not the overlap group's synthetic symbol.
    local_name_standalones: std::collections::HashSet<crate::context::HighVariableId>,
    /// (kuna) The locals the last document declared, as [`DeclaredLocal`]s.
    declared_locals: Vec<DeclaredLocal>,
    declared_local_index: std::collections::HashMap<crate::context::HighVariableId, usize>,
    /// (kuna) The entry of the function the last document printed.
    declared_entry: Option<Address>,
    /// Final C declarations, including storage and symbol overrides.
    pointer_decls: crate::kuna_pointerargs::Declarations,
    /// Pointer-argument facts are recorded only for a buffered driver that asked
    /// ([`set_record_pointer_arguments`](Self::set_record_pointer_arguments)).
    record_pointer_arguments: bool,
    /// (kuna varargsave) Whether a folded `va_start` initializer was emitted since
    /// [`take_va_start`](Self::take_va_start).
    va_start_printed: bool,
    pointer_record: Option<crate::kuna_pointerargs::Record>,
    pointer_candidate: Option<crate::kuna_pointerargs::Candidate>,
    /// (kuna `signedness`) The declared-signedness decision for the function
    /// being emitted: which integer locals the operation set says to declare
    /// signed or unsigned, and which of those declarations actually got written
    /// (the ones whose now-redundant `(int)` casts may be dropped).  Empty under
    /// `signedness upstream`.  See [`crate::kuna_typeround`].
    sign_plan: crate::kuna_typeround::SignPlan,
    /// (kuna `castimplied`) The declarations written for the function being
    /// emitted, which decide the casts C's own conversions make redundant.  See
    /// [`crate::kuna_castimplied`].
    cast_implied: crate::kuna_castimplied::ImpliedCasts,
    /// (kuna `signedchar`) Whether the function being emitted prints a signed
    /// read of a plain `char` as a read of `signed char`: the option is on, the
    /// output is C with casts, and the target's plain `char` is unsigned.  See
    /// [`crate::kuna_signedchar`].
    signed_char: bool,
    /// (kuna `signedchar`) The truncation to `char` whose signed read is being
    /// printed: the cast to `signed char` around it already truncates, so its own
    /// `(char)` is left out.
    signed_piece: Option<OpId>,
    /// The assignment whose constant prints as a `long`
    /// (`kuna_wordhelpers.rs (long_arm)`).
    long_constant: Option<OpId>,
    /// (kuna `castimplied`) The op being printed as the statement `lhs = <op>;`.
    stmt_op: Option<OpId>,
    /// The narrow product whose result conversion the enclosing cast already prints.
    narrow_product_cast: Option<OpId>,
    /// (kuna `globalref`) This function's constant-address globals: the facts
    /// the decision reads and the globals its C names. See
    /// [`crate::kuna_globalref`].
    globalref: crate::kuna_globalref::Plan,
    named_globals: crate::kuna_namedglobals::References,
    mmio_masks: std::collections::BTreeMap<OpId, (VarnodeId, String)>,
    /// (kuna) The local that keeps the entry stack pointer, in a function that uses it.
    /// See [`crate::kuna_callerstack`].
    pub(super) entry_stack: Option<String>,
    /// The helpers and user-defined operations this function's C calls. See
    /// [`crate::kuna_unitcalls`].
    pub(super) unit_calls: crate::kuna_unitcalls::Calls,
    /// The narrow parameters this function's C extends on entry. See
    /// [`crate::kuna_wordhelpers`].
    pub(super) word_parameters: std::collections::BTreeSet<crate::context::HighVariableId>,
    /// (kuna) The data imports the function names through their GOT slots, at
    /// every type it reads each at, for the export to declare.
    import_data_names: std::collections::BTreeMap<String, ImportDataTypes>,
    /// The registers this function's C names as variables. See
    /// [`crate::kuna_unitregisters`].
    pub(super) unit_registers: crate::kuna_unitregisters::Registers,
    /// (kuna `wintypes constants`) The SDK names the function's C printed for
    /// constants, with their values. See [`crate::kuna_winconstants`].
    unit_constants: std::collections::BTreeMap<&'static str, String>,
    /// Per-body spelling of a goto-target leaf whose address label another
    /// printed label already uses (see [`assign_label_names`](PrintC::assign_label_names)).
    label_names: std::collections::BTreeMap<BlockId, String>,
    /// (kuna `rangetest`) The unsigned comparison being pushed and the print
    /// modifiers it was reached with, before its dispatch scopes them off.
    pub(crate) range_entry: Option<(OpId, uint4)>,
    /// (kuna `rangetest`) The operator of the `&&`/`||` chain whose first
    /// clause is printing.
    pub(crate) range_chain_head: Option<&'static crate::printlanguage::OpToken>,
    /// (kuna `chainassoc`) The chain operator the next expression prints to the
    /// right of, with no parentheses of its own around it.
    pub(crate) chain_slot: Option<crate::kuna_chainassoc::ChainSlot>,
    /// (kuna `chainassoc`) The slot of the chain clause printing, armed at its
    /// branch.
    pub(crate) chain_clause: Option<crate::kuna_chainassoc::ChainSlot>,
    /// (kuna `loopexitcond`) The head statement printing as an assignment in
    /// place of the next read of its variable, and that variable.
    pub(crate) exit_embed: Option<(OpId, VarnodeId)>,
    /// (kuna forstep) The stepped value a `for` body reads, printed as the step's expression.
    pub(crate) for_inline: Vec<(VarnodeId, OpId)>,
    /// (kuna forstep) The loop print plans computed ahead of the declarations, for the body.
    pub(crate) pending_loop_plans: Option<(crate::p8_structure::kuna_looptest::LoopTests, std::collections::BTreeMap<BlockId, crate::p8_structure::kuna_forstep::Step>)>,
    /// (kuna forstep) Temporaries whose only statements the `for` headers absorb.
    pub(crate) for_dead_temps: Vec<crate::context::HighVariableId>,
}

impl Default for PrintC {
    fn default() -> Self {
        PrintC::new()
    }
}

/// (kuna `selectarith`) One value of a printed select.
enum SelectArm {
    Literal(String),
    /// A five-byte value where C has no literal of its type.
    Wide(uintb),
}

/// The types one function reads a data import at (`PrintC::import_data_names`):
/// each distinct type of a load through the import's GOT slot, and each distinct
/// sized type an address of the import points to, which counts only where no
/// load names a type.
#[derive(Default)]
struct ImportDataTypes {
    loads: Vec<std::rc::Rc<crate::dtype::Datatype>>,
    addresses: Vec<std::rc::Rc<crate::dtype::Datatype>>,
}

impl PrintC {
    /// Construct the c-language printer (C++ `PrintC::PrintC` +
    /// `resetDefaultsPrintC`, printc.cc:118 / 1649).
    pub fn new() -> PrintC {
        PrintC {
            options: PrintCOptions::new(),
            context: PrintContext::new(),
            name: CAPABILITY_NAME.to_string(),
            flat: false,
            emit: PrintEmit::NoMarkup(EmitNoMarkup::new()),
            plain_line_size: None,
            emit_fd: None,
            revpol: Vec::new(),
            nodepend: Vec::new(),
            pending: 0,
            commsorter: crate::comment::CommentSorter::new(),
            void_tail_return: None,
            tailform_skip: None,
            select_skip: Vec::new(),
            store_sinks: Vec::new(),
            tasking_idioms: Default::default(),
            wrapping: Default::default(),
            code_pairs: Vec::new(),
            tls_folds: Default::default(),
            sink_value: None,
            void_tail_default: None,
            loop_breaks: Vec::new(),
            loop_exit_returns: Default::default(),
            negate_condition_ops: false,
            return_as_break: false,
            goto_rewrites: Default::default(),
            switch_plans: Default::default(),
            loop_tests: Default::default(),
            for_steps: Default::default(),
            rt_ctx: RealTypeCtx::OFF,
            out_lang: crate::kuna_lang::OutLang::C,
            binder_notes: Default::default(),
            eol_warns: Vec::new(),
            warnings: Vec::new(),
            local_name_overrides: std::collections::HashMap::new(),
            indirect_input_aliases: std::collections::HashSet::new(),
            signature_param_names: std::collections::HashMap::new(),
            go_suppressed_labels: Default::default(),
            local_name_aliases: std::collections::HashMap::new(),
            local_name_standalones: std::collections::HashSet::new(),
            declared_locals: Vec::new(),
            declared_local_index: Default::default(),
            declared_entry: None,
            pointer_decls: crate::kuna_pointerargs::Declarations::default(),
            record_pointer_arguments: false,
            va_start_printed: false,
            pointer_record: None,
            pointer_candidate: None,
            sign_plan: crate::kuna_typeround::SignPlan::default(),
            cast_implied: crate::kuna_castimplied::ImpliedCasts::default(),
            signed_char: false,
            signed_piece: None,
            long_constant: None,
            stmt_op: None,
            narrow_product_cast: None,
            globalref: crate::kuna_globalref::Plan::default(),
            named_globals: crate::kuna_namedglobals::References::default(),
            mmio_masks: Default::default(),
            entry_stack: None,
            unit_calls: crate::kuna_unitcalls::Calls::default(),
            word_parameters: std::collections::BTreeSet::new(),
            import_data_names: std::collections::BTreeMap::new(),
            unit_registers: crate::kuna_unitregisters::Registers::default(),
            unit_constants: std::collections::BTreeMap::new(),
            label_names: std::collections::BTreeMap::new(),
            range_entry: None,
            range_chain_head: None,
            chain_slot: None,
            chain_clause: None,
            exit_embed: None,
            for_inline: Vec::new(),
            pending_loop_plans: None,
            for_dead_temps: Vec::new(),
        }
    }

    /// How the active output language renders a recovered calling convention.
    #[inline]
    pub fn lang_abi(&self) -> &'static dyn crate::kuna_langabi::LangAbi {
        self.out_lang.abi()
    }

    /// The active output language's surface vocabulary and capability record.
    ///
    /// Every language-varying emit site reads through here rather than naming a
    /// `keywords::`/`tokens::` constant directly, so a second language is a new
    /// profile rather than a second emitter.
    #[inline]
    pub fn lang(&self) -> &'static crate::kuna_lang::LangProfile {
        self.out_lang.profile()
    }

    /// The printer name (C++ `PrintLanguage::getName`, `"c-language"`).
    pub fn get_name(&self) -> &str {
        &self.name
    }

    /// Set the active print language name (C++ `setPrintLanguage` swaps which
    /// `PrintLanguage` is current; here the single owned printer records the
    /// requested name so `print_is_c_language` reflects it).
    ///
    /// (kuna outlang) The name is the single source of truth for the output
    /// language: it also resolves `out_lang`, so a name kuna owns switches the
    /// emitter and a name it does not leaves the C emitter in place -- an unknown
    /// language never silently renders as something else.
    pub fn set_name(&mut self, name: &str) {
        self.name = name.to_string();
        self.out_lang =
            crate::kuna_lang::OutLang::from_print_name(name).unwrap_or(crate::kuna_lang::OutLang::C);
        if self.plain_line_size.is_some() && !self.emit.emits_markup() {
            self.emit = self.plain_emit();
        }
    }

    /// The active output language.
    pub fn out_lang(&self) -> crate::kuna_lang::OutLang {
        self.out_lang
    }

    /// `print C flat` toggle (C++ `PrintLanguage::setFlat`).
    pub fn set_flat(&mut self, val: bool) {
        self.flat = val;
    }

    /// Whether `print C flat` is active.
    pub fn is_flat(&self) -> bool {
        self.flat
    }

    /// Reset the emit buffer (C++ `setOutputStream`).
    pub fn set_output_stream(&mut self) {
        self.emit.set_output_stream();
    }

    /// Initialize from the architecture (C++ `PrintLanguage::initializeFromArchitecture`).
    /// The sizes/types coupling is the W6 type factory, already built by the
    /// architecture; the printer needs no per-arch state beyond its options here.
    pub fn initialize_from_architecture(&mut self) {}

    /// The **shell** of C++ `PrintC::docFunction` (printc.cc:2790) +
    /// `emitFunctionDeclaration` (printc.cc:2726), transcribed faithfully,
    /// driving the real [`Emit`] primitives.  The body (`emitBlockGraph`) is the
    /// `// STUB(W9-emit)` RPN driver; this emits a marker line in its place.
    ///
    /// `display_name` is `fd->getDisplayName()`; `model_name` is the prototype
    /// model name when `printModelInDecl()` (None when the model is hidden);
    /// `ret_type` is the return-type token (`fd->getFuncProto()` output type
    /// name, defaulting to `"void"`); `params` are the input parameters'
    /// `(type, name)` tokens.  Returns the rendered C text.
    pub fn doc_function(
        &mut self,
        display_name: &str,
        model_name: Option<&str>,
        ret_type: &str,
        params: &[(String, String)],
    ) -> String {
        self.emit.set_output_stream();
        let markup = MarkupRef::none();

        let id1 = self.emit.begin_function();
        // (kuna warnstyle, DIV-39) defensive: never let a pending slug from a
        // previous function on this shared printer leak into this one.
        self.eol_warns.clear();
        // emitCommentFuncHeader(fd) — the header comment line (the full
        // CommentSorter is the comment item; emit the marker header).
        self.emit.tag_line();

        // --- emitFunctionDeclaration -------------------------------------
        let idp = self.emit.begin_func_proto();
        // emitPrototypeOutput: the return type token.
        let idret = self.emit.begin_return_type(&markup);
        self.emit.tag_type(ret_type, SyntaxHighlight::TypeColor, &markup);
        self.emit.end_return_type(idret);
        self.emit.spaces(1, 0);
        // option_convention: print the model name when shown.
        if self.options.convention {
            if let Some(m) = model_name {
                self.emit.print(m, SyntaxHighlight::KeywordColor);
                self.emit.spaces(1, 0);
            }
        }
        let id1g = self.emit.open_group();
        self.emit.tag_func_name(display_name, SyntaxHighlight::FuncnameColor, &markup);
        // function_call spacing (C++ function_call.spacing==0,bump==0).
        let id2 = self.emit.open_paren("(", 0);
        // emitPrototypeInputs: void or the comma-separated (type name) list.
        if params.is_empty() {
            self.emit.tag_type("void", SyntaxHighlight::TypeColor, &markup);
        } else {
            for (i, (ty, nm)) in params.iter().enumerate() {
                if i != 0 {
                    self.emit.print(",", SyntaxHighlight::NoColor);
                    self.emit.spaces(1, 0);
                }
                self.emit.tag_type(ty, SyntaxHighlight::TypeColor, &markup);
                if !nm.is_empty() {
                    self.emit.spaces(1, 0);
                    self.emit.tag_variable(nm, SyntaxHighlight::ParamColor, &markup);
                }
            }
        }
        self.emit.close_paren(")", id2);
        self.emit.close_group(id1g);
        self.emit.end_func_proto(idp);

        let id = self.emit.open_brace_indent("{", self.output_brace(self.options.brace_func));
        // emitLocalVarDecls(fd) + emitBlockGraph(...).  The RPN body *engine*
        // (push_op/push_atom/op_binary/op_unary/emit_op/emit_atom/parentheses)
        // is now ported and unit-tested in this module (byte-faithful to the
        // C++ emitOp/emitAtom/parentheses).  Driving it over a real function
        // body is blocked NOT in the printer but UPSTREAM: the merged tree's
        // decompilation passes (heritage / simplification / merge / type +
        // proto recovery / block structuring) are stubs, so the IR
        // reaching the printer is raw lifted p-code (no HighVariables with
        // symbols, no recovered types, no structured blocks) — printing it
        // would emit non-C garbage, not byte-parity (see LOSS-130 / W10).
        // Until those passes land, the body slot is a single marker line so the
        // shell is a complete, brace-matched function.
        self.emit.tag_line();
        self.emit.print(
            "/* WARNING: body emission blocked on upstream decompilation passes (raw p-code IR) */",
            SyntaxHighlight::CommentColor,
        );
        // (kuna warnstyle, DIV-39) drain any slug still pending from a
        // construct with no closer flush point onto the last body line, so no
        // warning is ever silently dropped or carried out of this function.
        self.flush_eol_warnings();
        self.emit.close_brace_indent("}", id);
        self.emit.tag_line();
        self.emit.end_function(id1);
        self.emit.flush().expect("PrintC::docFunction: emit flush");
        self.emit.output_str().to_string()
    }

    // --- the options.cc `// STUB(W8)` print setters (now wired) -----------

    /// C++ `PrintC::setNULLPrinting` (options.cc:444).
    pub fn set_null_printing(&mut self, val: bool) {
        self.options.set_null_printing(val);
    }
    /// C++ `PrintC::setInplaceOps` (options.cc:459).
    pub fn set_inplace_ops(&mut self, val: bool) {
        self.options.set_inplace_ops(val);
    }
    /// C++ `PrintC::setConvention` (options.cc:474).
    pub fn set_convention_printing(&mut self, val: bool) {
        self.options.set_convention(val);
    }
    /// C++ `PrintC::setNoCastPrinting` (options.cc:489).
    pub fn set_no_cast_printing(&mut self, val: bool) {
        self.options.set_no_cast_printing(val);
    }
    /// C++ `PrintC::setHideImpliedExts` (options.cc:504).
    pub fn set_hide_implied_exts(&mut self, val: bool) {
        self.options.set_hide_implied_exts(val);
    }
    /// C++ `glb->print->setMaxLineSize(val)` (options.cc:524). Plain-text output
    /// goes through [`EmitPrettyPrint`] from here on, which breaks lines longer
    /// than `val`; the markup back-end is left unbroken.
    pub fn set_max_line_size(&mut self, val: int4) -> KunaResult<()> {
        EmitPrettyPrint::new().set_max_line_size_pretty(val)?;
        self.plain_line_size = Some(val);
        if !self.emit.emits_markup() {
            self.emit = self.plain_emit();
        }
        Ok(())
    }
    /// Print unbroken lines until [`Self::restore_line_size`], for a render
    /// whose records (warning lines, line mappings, call-argument positions)
    /// address its text line by line. Returns the line size to restore.
    pub fn suspend_line_size(&mut self) -> Option<int4> {
        let size = self.plain_line_size.take();
        if size.is_some() && !self.emit.emits_markup() {
            self.emit = self.plain_emit();
        }
        size
    }
    /// Undo [`Self::suspend_line_size`].
    pub fn restore_line_size(&mut self, size: Option<int4>) {
        if size.is_some() {
            self.plain_line_size = size;
            if !self.emit.emits_markup() {
                self.emit = self.plain_emit();
            }
        }
    }
    /// A fresh plain-text back-end honoring [`Self::plain_line_size`] for C
    /// output only (Go ends a statement at a line break; Rust and Go print
    /// unbroken), carrying the current indent increment.
    fn plain_emit(&self) -> PrintEmit {
        let mut emit = match self.plain_line_size.filter(|_| self.out_lang == crate::kuna_lang::OutLang::C) {
            Some(size) => {
                let mut pretty = EmitPrettyPrint::new();
                pretty
                    .set_max_line_size_pretty(size)
                    .expect("plain_line_size was validated when set");
                PrintEmit::Pretty(Box::new(pretty))
            }
            None => PrintEmit::NoMarkup(EmitNoMarkup::new()),
        };
        emit.set_indent_increment(self.emit.get_indent_increment());
        emit
    }
    /// C++ `glb->print->setIndentIncrement(val)` (options.cc:541).
    pub fn set_indent_increment(&mut self, val: int4) {
        self.emit.set_indent_increment(val);
    }
    /// C++ `glb->print->setLineCommentIndent(val)` (options.cc:559).
    pub fn set_line_comment_indent(&mut self, val: int4) -> KunaResult<()> {
        self.context.set_line_comment_indent(val, self.plain_line_size.unwrap_or(int4::MAX))
    }
    /// C++ `glb->print->getHeaderComment()` (options.cc:583).
    pub fn header_comment_flags(&self) -> uint4 {
        self.context.header_comment()
    }
    /// C++ `glb->print->setHeaderComment(flags)` (options.cc:589).
    pub fn set_header_comment_flags(&mut self, flags: uint4) {
        self.context.set_header_comment(flags);
    }
    /// C++ `glb->print->getInstructionComment()` (options.cc:604).
    pub fn instruction_comment_flags(&self) -> uint4 {
        self.context.instruction_comment()
    }
    /// C++ `glb->print->setInstructionComment(flags)` (options.cc:610).
    pub fn set_instruction_comment_flags(&mut self, flags: uint4) {
        self.context.set_instruction_comment(flags);
    }
    /// C++ `glb->print->setIntegerFormat(p1)` (options.cc:623).
    pub fn set_integer_format(&mut self, fmt: &str) -> KunaResult<()> {
        self.context.set_integer_format(fmt)
    }
    /// C++ `glb->print->setNamespaceStrategy(strategy)` (options.cc:1014).
    ///
    /// The option surface (`options::NamespaceStrategy`) and the print-context
    /// surface (`printlanguage::NamespaceStrategy`) are the same 3-variant
    /// `minimal`/`none`/`all` enum (printlanguage.hh); convert across the boundary.
    pub fn set_namespace_strategy(&mut self, strategy: NamespaceStrategy) {
        use crate::printlanguage::NamespaceStrategy as PlStrat;
        let pl = match strategy {
            NamespaceStrategy::Minimal => PlStrat::MinimalNamespaces,
            NamespaceStrategy::None => PlStrat::NoNamespaces,
            NamespaceStrategy::All => PlStrat::AllNamespaces,
        };
        self.context.set_namespace_strategy(pl);
    }
    /// C++ `PrintC::setBraceFormat*` (options.cc:655-664).
    pub fn set_brace_format(&mut self, category: crate::options::BraceCategory, style: BraceStyle) {
        use crate::options::BraceCategory;
        match category {
            BraceCategory::Function => self.options.set_brace_format_function(style),
            BraceCategory::IfElse => self.options.set_brace_format_ifelse(style),
            BraceCategory::Loop => self.options.set_brace_format_loop(style),
            BraceCategory::Switch => self.options.set_brace_format_switch(style),
        }
    }
    /// C++ `PrintC::setCommentStyle` (options.cc:570).
    /// (kuna, Phase 3) Reset the PrintC-proper state the wire options mutate
    /// to the construction defaults — the PrintC share of the upstream
    /// `PrintLanguage::resetDefaults`/`resetDefaultsPrintC` chain the
    /// ghidra-mode `setOptions` reset needs (`Architecture::
    /// reset_wire_defaults`): the [`PrintCOptions`] block (nullprinting,
    /// inplaceops, conventionprinting, nocastprinting, hideimpliedexts, the
    /// four brace formats — plus the kuna rendering toggles, whose
    /// construction defaults ARE the shipped defaults) and the emitter's
    /// indent increment (Java default 2), and the plain-text line size (back
    /// to unbroken lines).  `comment_style` is a recorded-no-op stub with no
    /// state to reset; everything context-held (integer format, comment
    /// indent/flags, namespace strategy, language) is reset by the caller's
    /// fresh [`PrintContext`](crate::printlanguage::PrintContext).
    pub fn reset_wire_option_defaults(&mut self) {
        self.options = PrintCOptions::new();
        self.plain_line_size = None;
        if !self.emit.emits_markup() {
            self.emit = self.plain_emit();
        }
        self.emit.set_indent_increment(2);
    }

    pub fn set_comment_style(&mut self, _style: &str) {
        // STUB(comment): the slash-star vs slash-slash comment delimiters live
        // with the comment item; recorded as a no-op so the option succeeds.
    }

    // =====================================================================
    // The PrintLanguage RPN driver (printlanguage.cc:129-580), realized here
    // because printlanguage.rs deferred its token-emitting driver to this
    // closure (the driver + the PrintC op-emitters are one unit; see the
    // module header).  These methods drive the real [`Emit`] back-end.
    //
    // The IR-coupled leaves of the driver (the implied-varnode `recurse` step
    // `defOp->getOpcode()->push(...)`, and `pushVnExplicit`'s symbol/constant
    // resolution) need the stubbed Symbol/HighVariable/Datatype/TypeOp
    // subsystems and the proto-/type-/heritage-recovery passes, which the
    // merged tree leaves unported (LOSS-130: the decompilation passes are
    // stubs, so the IR reaching the printer is raw lifted p-code).  The
    // RPN *engine* below is therefore transcribed and unit-tested against
    // synthetic atoms/tokens (byte-faithful to `emitOp`/`emitAtom`/
    // `parentheses`); the IR-leaf push is the `// STUB(decompile-passes)`
    // edge handed to the caller via [`push_atom`].
    // =====================================================================

    /// Borrow the emit back-end (so a body driver can interleave `tag_line`
    /// etc. between RPN expressions).  A [`PrintEmit`]; use
    /// [`output_str`](PrintEmit::output_str) for the plain-text buffer.
    pub fn emit_mut(&mut self) -> &mut PrintEmit {
        &mut self.emit
    }

    /// Whether the RPN stack is fully drained (C++ `isStackEmpty`).
    pub fn is_stack_empty(&self) -> bool {
        self.revpol.is_empty() && self.nodepend.is_empty()
    }

    /// C++ `PrintLanguage::clear` (printlanguage.cc:685) — drop any partial RPN
    /// state, leaving the modstack/scope to the [`PrintContext`].
    pub fn clear_rpn(&mut self) {
        self.revpol.clear();
        self.nodepend.clear();
        self.pending = 0;
    }

    /// C++ `PrintLanguage::clear` (printlanguage.cc:682), which `docFunction`
    /// runs when a document throws ("Don't leave printer in partial state"):
    /// drop what an interrupted document left behind, keeping every option.
    /// Beyond the upstream emitter/RPN/mod/scope reset this drops the kuna
    /// per-document state (the scoped `fd` pointer, unflushed end-of-line
    /// warnings, the declared locals, the pointer-argument record) and returns a
    /// markup render's back-end to plain text, the state every document starts
    /// from.
    pub fn clear(&mut self) {
        if self.emit.emits_markup() {
            self.set_markup(false);
        }
        self.emit.set_plain_statement_provenance(false);
        self.emit.set_output_stream();
        self.emit.clear();
        self.context.clear();
        self.clear_rpn();
        self.emit_fd = None;
        self.eol_warns.clear();
        self.warnings.clear();
        self.void_tail_return = None;
        self.void_tail_default = None;
        self.store_sinks.clear();
        self.tasking_idioms = Default::default();
        self.code_pairs.clear();
        self.tls_folds.clear();
        self.sink_value = None;
        self.stmt_op = None;
        self.label_names.clear();
        self.local_name_overrides.clear();
        self.indirect_input_aliases.clear();
        self.signature_param_names.clear();
        self.go_suppressed_labels.clear();
        self.local_name_aliases.clear();
        self.local_name_standalones.clear();
        self.declared_locals.clear();
        self.declared_local_index.clear();
        self.declared_entry = None;
        self.pointer_decls.clear();
        self.record_pointer_arguments = false;
        self.pointer_record = None;
        self.pointer_candidate = None;
    }

    /// C++ `PrintLanguage::pushOp` (printlanguage.cc:129).  Push an operator
    /// token onto the RPN stack, emitting any front part of the enclosing
    /// operator and opening the right group/paren.
    pub fn push_op(&mut self, tok: &'static OpToken, op: Option<crate::printlanguage::IrKey>) {
        if self.pending < self.nodepend.len() {
            self.recurse(); // Pending varnode pushes before op
        }
        let paren;
        let id;
        if self.revpol.is_empty() {
            paren = self.chain_slot.take().is_some_and(|slot| slot.paren(tok));
            id = if paren {
                self.emit.open_paren(crate::printlanguage::OPEN_PAREN, 0)
            } else {
                self.emit.open_group()
            };
        } else {
            let back = self.revpol.last().unwrap().clone();
            self.emit_op(&back);
            // Reflect any id2 mutation emit_op performed back onto the stack.
            *self.revpol.last_mut().unwrap() = back;
            paren = self.parentheses_top(tok);
            if paren {
                id = self.emit.open_paren(crate::printlanguage::OPEN_PAREN, 0);
            } else {
                id = self.emit.open_group();
            }
        }
        self.revpol.push(ReversePolish { tok, visited: 0, paren, op, id, id2: 0 });
    }

    /// Whether no operator is waiting for operands: the next push starts an
    /// expression.
    pub(crate) fn rpn_is_empty(&self) -> bool {
        self.revpol.is_empty()
    }

    /// C++ `PrintLanguage::pushAtom` (printlanguage.cc:162).  Push a leaf token,
    /// draining as much of the RPN stack as is now complete.
    pub fn push_atom(&mut self, atom: &Atom) {
        self.push_atom_with_owner(atom, None);
    }

    fn push_atom_with_owner(&mut self, atom: &Atom, owner: Option<&Datatype>) {
        if self.pending < self.nodepend.len() {
            self.recurse();
        }
        if self.revpol.is_empty() {
            if self.chain_slot.take().is_some_and(|slot| slot.clause) {
                let id = self.emit.open_paren(crate::printlanguage::OPEN_PAREN, 0);
                self.emit_atom(atom, owner);
                self.emit.close_paren(crate::printlanguage::CLOSE_PAREN, id);
            } else {
                self.emit_atom(atom, owner);
            }
        } else {
            let back = self.revpol.last().unwrap().clone();
            self.emit_op(&back);
            *self.revpol.last_mut().unwrap() = back;
            self.emit_atom(atom, owner);
            loop {
                {
                    let top = self.revpol.last_mut().unwrap();
                    top.visited += 1;
                    if top.visited != top.tok.stage {
                        break;
                    }
                }
                let entry = self.revpol.last().unwrap().clone();
                self.emit_op(&entry);
                if entry.paren {
                    self.emit.close_paren(crate::printlanguage::CLOSE_PAREN, entry.id);
                } else {
                    self.emit.close_group(entry.id);
                }
                self.revpol.pop();
                if self.revpol.is_empty() {
                    break;
                }
            }
        }
    }

    /// C++ `PrintLanguage::pushVn` (printlanguage.cc:197).  Queue an implied
    /// Varnode whose producing expression will be recursed.  Inputs of one op
    /// are pushed in reverse order (C++ comment).
    pub fn push_vn(&mut self, vn: crate::printlanguage::IrKey, op: crate::printlanguage::IrKey, m: uint4) {
        self.nodepend.push(crate::printlanguage::NodePending::new(vn, op, m));
    }

    /// C++ `PrintLanguage::recurse` (printlanguage.cc:521).  Resolve every
    /// pending Varnode the current op claimed: in C++ an implied one expands its
    /// defining op (`defOp->getOpcode()->push`) and an explicit one becomes a
    /// leaf atom (`pushVnExplicit`).
    ///
    /// STUB(decompile-passes): the implied-op `push` dispatch and the explicit
    /// `pushVnExplicit` symbol/constant resolution need the stubbed
    /// Symbol/HighVariable/Datatype/TypeOp graph (absent in the merged tree).
    /// The `op_binary`/`op_unary` scaffold above therefore pushes already-
    /// resolved leaf [`Atom`]s directly (never via `push_vn`), so on the tested
    /// path `nodepend` is empty and this drains nothing.  When the upstream
    /// passes land and the body driver stages implied varnodes, this restores
    /// the C++ claim/pop loop; the pop-without-dispatch here just guarantees
    /// termination until then.
    pub fn recurse(&mut self) {
        let modsave = self.context.mods();
        let last_pending = self.pending;
        self.pending = self.nodepend.len();
        // C++: while (lastPending < pending) { pop nodepend.back(); ... }
        while self.nodepend.len() > last_pending {
            if let Some(pend) = self.nodepend.pop() {
                self.context.set_mods(pend.vnmod);
                // STUB(decompile-passes): no implied/explicit leaf expansion.
            }
            self.pending = self.nodepend.len();
        }
        self.context.set_mods(modsave);
    }

    /// C++ `PrintLanguage::opBinary` (printlanguage.cc:553) — the data-flow-free
    /// scaffold: push the operator, then its two operand atoms (supplied by the
    /// caller as the IR-leaf hook).  The negate-token flip is applied.
    pub fn op_binary(&mut self, tok: &'static OpToken, op: Option<crate::printlanguage::IrKey>, lhs: &Atom, rhs: &Atom) {
        let tok = if self.context.is_set(modifiers::NEGATETOKEN) {
            self.context.unset_mod(modifiers::NEGATETOKEN);
            token_negate(tok).unwrap_or(tok)
        } else {
            tok
        };
        self.push_op(tok, op);
        // C++ pushes in[1] then in[0]; pushAtom drains in stack order, so the
        // operands print in0 <op> in1.
        self.push_atom(lhs);
        self.push_atom(rhs);
    }

    /// C++ `PrintLanguage::opUnary` (printlanguage.cc:573) — the scaffold form.
    pub fn op_unary(&mut self, tok: &'static OpToken, op: Option<crate::printlanguage::IrKey>, operand: &Atom) {
        self.push_op(tok, op);
        self.push_atom(operand);
    }

    /// (kuna) The [`Funcdata`] published for the duration of
    /// [`emit_function_document`](PrintC::emit_function_document), else `None`.
    ///
    /// SAFETY: see the `emit_fd` field doc — the pointer is live only within that
    /// call, `fd` outlives it and is never mutated through the pointer, and it
    /// aliases `fd` (a distinct object from `self`).
    fn markup_fd(&self) -> Option<&Funcdata> {
        self.emit_fd.map(|p| unsafe { &*p })
    }

    /// (kuna) The `MarkupRef` for an RPN operator token from its arena key (C++
    /// `EmitMarkup::tagOp` derefs the entry's `PcodeOp *` for `opref =
    /// getTime()`).  The op's `get_time()` is exactly the `<seqnum uniq>`
    /// `PcodeOp::encode` writes into the `<ast>`, so the token resolves by
    /// construction.  Returns `none()` (no deref) unless the markup back-end is
    /// active and `fd` is in scope — a no-op on the byte-exact plain-text path.
    fn markup_for_op_key(&self, op_key: Option<crate::printlanguage::IrKey>) -> MarkupRef {
        if !self.emit.emits_markup() {
            return MarkupRef::none();
        }
        match self.markup_fd() {
            Some(fd) => MarkupRef::op(resolve_op_ref(fd, op_key)),
            None => MarkupRef::none(),
        }
    }

    /// (kuna) The `MarkupRef` for a leaf [`Atom`] from its carried op/varnode
    /// arena keys (C++ `EmitMarkup::tagVariable`/`tagOp`/`tagField`/`tagCaseLabel`
    /// deref the `Varnode *`/`PcodeOp *`).  `varref = vn->getCreateIndex()` and
    /// `opref = op->getTime()` are the SAME ids `Funcdata::encode` writes into the
    /// `<ast>` (`<addr ref>` / `<seqnum uniq>`), so a clang token resolves against
    /// the AST by construction.  `none()` (no deref) on the plain-text path.
    fn markup_for_atom(&self, atom: &Atom) -> MarkupRef {
        if !self.emit.emits_markup() {
            return MarkupRef::none();
        }
        let fd = match self.markup_fd() {
            Some(fd) => fd,
            None => return MarkupRef::none(),
        };
        let mut m = MarkupRef::none();
        m.opref = resolve_op_ref(fd, atom.op);
        if let crate::printlanguage::AtomData::Vn(vn_key) = atom.data {
            m.varref = resolve_var_ref(fd, vn_key);
        }
        m
    }

    /// (kuna) The `MarkupRef` for a DIRECT tag site that already holds an `OpId`
    /// (C++ passes the `PcodeOp *`): `opref = op->getTime()`, the `<ast>`
    /// `<seqnum uniq>`. Gated on the markup back-end or an explicitly requested
    /// plain statement sidecar, so the ordinary plain-text path does no lookup.
    pub(crate) fn op_markup(&self, fd: &Funcdata, op: OpId) -> MarkupRef {
        if !self.emit.emits_markup()
            && !self.emit.captures_plain_statement_provenance()
        {
            return MarkupRef::none();
        }
        MarkupRef::op(fd.obank().get(op).map(|o| o.get_time() as uintb))
    }

    /// C++ `PrintLanguage::emitOp` (printlanguage.cc:332) — resolve final
    /// spacing / parens for one RPN entry at its current stage.  Mutates the
    /// entry's `id2` for surround tokens (mirrored back by the callers).
    pub(crate) fn emit_op(&mut self, entry_in: &ReversePolish) {
        let mut entry = entry_in.clone();
        // (kuna) The operator's markup (C++ `EmitMarkup::tagOp` derefs the entry's
        // `PcodeOp *` for `opref = getTime()`).  Resolved from the entry's arena
        // key; `none()` (no lookup) on the plain-text path so the datatest bytes
        // are unchanged.
        let op_markup = self.markup_for_op_key(entry.op);
        match entry.tok.token_type {
            TokenType::Binary => {
                let text = match entry.visited {
                    1 => entry.tok.print1,
                    2 if !entry.tok.print2.is_empty() => entry.tok.print2,
                    _ => return,
                };
                if self.out_lang == crate::kuna_lang::OutLang::Go {
                    self.emit.print(&" ".repeat(entry.tok.spacing.max(0) as usize), SyntaxHighlight::NoColor);
                } else {
                    self.emit.spaces(entry.tok.spacing, entry.tok.bump);
                }
                self.emit.tag_op(text, SyntaxHighlight::NoColor, &op_markup);
                self.emit.spaces(entry.tok.spacing, entry.tok.bump);
            }
            TokenType::UnaryPrefix => {
                if entry.visited != 0 {
                    return;
                }
                if std::ptr::eq(entry.tok, &tokens::ADDRESSOF)
                    && self.pointer_candidate.as_ref().is_some_and(|c| {
                        matches!(c.emitted, crate::kuna_pointerargs::Emitted::AddressOf(a) if Some(op_key(a)) == entry.op)
                    })
                {
                    if let (Some(mut candidate), PrintEmit::NoMarkup(emit), Some(record)) = (
                        self.pointer_candidate.take(), &mut self.emit, self.pointer_record.as_mut(),
                    ) {
                        candidate.call.position = emit.position();
                        record.calls.push(candidate.call);
                    }
                }
                self.emit.tag_op(entry.tok.print1, SyntaxHighlight::NoColor, &op_markup);
                self.emit.spaces(entry.tok.spacing, entry.tok.bump);
            }
            TokenType::Postsurround => {
                if entry.visited == 0 {
                    return;
                }
                if entry.visited == 1 {
                    if self.out_lang == crate::kuna_lang::OutLang::Go {
                        self.emit.print(&" ".repeat(entry.tok.spacing.max(0) as usize), SyntaxHighlight::NoColor);
                    } else {
                        self.emit.spaces(entry.tok.spacing, entry.tok.bump);
                    }
                    entry.id2 = self.emit.open_paren(entry.tok.print1, 0);
                    self.emit.spaces(0, entry.tok.bump);
                } else {
                    self.emit.close_paren(entry.tok.print2, entry.id2);
                }
            }
            TokenType::Presurround => {
                if entry.visited == 2 {
                    return;
                }
                if entry.visited == 0 {
                    entry.id2 = self.emit.open_paren(entry.tok.print1, 0);
                } else {
                    self.emit.close_paren(entry.tok.print2, entry.id2);
                    self.emit.spaces(entry.tok.spacing, entry.tok.bump);
                }
            }
            TokenType::Space => {
                if entry.visited != 1 {
                    return;
                }
                self.emit.spaces(entry.tok.spacing, entry.tok.bump);
            }
            TokenType::HiddenFunction => {
                // Never directly prints anything.
            }
        }
        // Persist any id2 update for the corresponding stack entry: find the
        // top entry whose token/id matches and copy id2 (the only mutated
        // field).  push_op/push_atom re-read the top after calling emit_op.
        if let Some(top) = self.revpol.last_mut() {
            if std::ptr::eq(top.tok, entry.tok) && top.id == entry.id {
                top.id2 = entry.id2;
            }
        }
    }

    /// C++ `PrintLanguage::emitAtom` (printlanguage.cc:379) — send a leaf token
    /// to the low-level emitter according to its tag type.
    fn emit_atom(&mut self, atom: &Atom, owner: Option<&Datatype>) {
        // (kuna) Resolve the leaf's markup (C++ `EmitMarkup::tag*` derefs the
        // atom's `Varnode *`/`PcodeOp *` for `varref`/`opref`).  `none()` (no
        // lookup) on the plain-text path, so the datatest bytes are unchanged.
        let mut markup = self.markup_for_atom(atom);
        if self.emit.emits_markup() {
            if let Some(owner) = owner.filter(|dt| !dt.get_name().is_empty()) {
                markup.type_name = Some(owner.get_name().to_owned());
                markup.type_id = owner.get_unsized_id().ok();
            }
        }
        // (kuna outlang) A recovered name can be a demangled path (`hello::main`)
        // or carry generic arguments (`driftsort_main<T>`). C emits those verbatim
        // and is equally not-C for it; Rust output is parsed, so the same latent
        // problem has to be fixed rather than tolerated. Off for C, so the corpus
        // cannot move.
        let ident = |p: &PrintC, n: &String| -> Option<String> {
            if !p.lang().sanitize_identifiers {
                return None;
            }
            let s = if p.out_lang == crate::kuna_lang::OutLang::Go {
                if atom.highlight == crate::printlanguage::SyntaxHighlight::const_color { return None; }
                let qualified = n.replace("::", ".");
                let current = p.markup_fd().map(|fd| fd.get_display_name().replace("::", "."));
                let bare = current.as_deref().and_then(|name| name.rsplit_once('.'))
                    .and_then(|(pkg, _)| qualified.strip_prefix(pkg).and_then(|tail| tail.strip_prefix('.')))
                    .unwrap_or(&qualified);
                crate::kuna_langgo::path(bare)
            } else {
                crate::kuna_rusttypes::sanitize_path(n)
            };
            (&s != n).then_some(s)
        };
        match atom.tag {
            TagType::Syntax => self.emit.print(&atom.name, to_emit_hl(atom.highlight)),
            TagType::LiteralToken => {
                self.emit.tag_variable(&atom.name, to_emit_hl(atom.highlight), &markup)
            }
            TagType::VarToken => {
                let n = ident(self, &atom.name);
                let n = n.as_ref().unwrap_or(&atom.name);
                if self.options.header_carries_types {
                    if let (PrintEmit::NoMarkup(emit), Some(record)) = (&mut self.emit, self.pointer_record.as_mut()) {
                        let site = match atom.data {
                            crate::printlanguage::AtomData::Vn(key) => self.named_globals.site(key),
                            _ => None,
                        };
                        record.names.push(crate::kuna_pointerargs::Name {
                            text: n.clone(),
                            position: emit.position(),
                            storage: site.map(|(address, _)| *address),
                            declaration: site
                                .and_then(|(_, ty)| ty.as_ref())
                                .map(|ty| declaration_text(ty, n, self.rt_ctx.clone())),
                        });
                    }
                }
                if self.pointer_candidate.as_ref().is_some_and(|c| match (&c.emitted, &atom.data) {
                    (crate::kuna_pointerargs::Emitted::Value(vn), crate::printlanguage::AtomData::Vn(key)) => {
                        *key == vn_key(*vn)
                    }
                    (crate::kuna_pointerargs::Emitted::Name(op), _) => atom.op == Some(op_key(*op)),
                    _ => false,
                }) {
                    if let (Some(mut candidate), PrintEmit::NoMarkup(emit), Some(record)) = (
                        self.pointer_candidate.take(), &mut self.emit, self.pointer_record.as_mut(),
                    ) {
                        if n.starts_with('"') {
                            candidate.call.expression = n.clone();
                        }
                        if !candidate.call.expression.is_empty() {
                            candidate.call.position = emit.position();
                            record.calls.push(candidate.call);
                        }
                    }
                }
                self.emit.tag_variable(n, to_emit_hl(atom.highlight), &markup)
            }
            TagType::FuncToken => {
                let n = ident(self, &atom.name);
                let n = n.as_ref().unwrap_or(&atom.name);
                self.emit.tag_func_name(n, to_emit_hl(atom.highlight), &markup)
            }
            TagType::OpToken => self.emit.tag_op(&atom.name, to_emit_hl(atom.highlight), &markup),
            TagType::TypeToken => {
                self.emit.tag_type(&atom.name, to_emit_hl(atom.highlight), &markup)
            }
            TagType::FieldToken => {
                let name = if self.out_lang == crate::kuna_lang::OutLang::Go {
                    crate::kuna_langgo::identifier(&atom.name)
                } else { atom.name.clone() };
                self.emit.tag_field(&name, to_emit_hl(atom.highlight), atom.offset, &markup);
                if let Some(crate::kuna_pointerargs::Emitted::UnionField(op, start)) =
                    self.pointer_candidate.as_ref().map(|c| &c.emitted)
                {
                    if atom.op == Some(op_key(*op)) {
                        let start = *start;
                        if let (Some(mut c), PrintEmit::NoMarkup(emit), Some(record)) =
                            (self.pointer_candidate.take(), &self.emit, self.pointer_record.as_mut())
                        {
                            c.call.site = crate::kuna_pointerargs::Site::UnionAddress;
                            c.call.expression = emit.output()[start..].to_owned();
                            record.calls.push(c.call);
                        }
                    }
                }
            }
            TagType::BitFieldToken => {
                let name = if self.out_lang == crate::kuna_lang::OutLang::Go {
                    crate::kuna_langgo::identifier(&atom.name)
                } else { atom.name.clone() };
                if self.emit.emits_markup() && (markup.type_name.is_none() || atom.offset < 0) {
                    self.emit.print(&name, to_emit_hl(atom.highlight));
                } else {
                    self.emit.tag_bit_field(&name, to_emit_hl(atom.highlight), atom.offset, &markup);
                }
            }
            TagType::CaseToken => {
                let value = match atom.data {
                    crate::printlanguage::AtomData::IntValue(v) => v,
                    _ => 0,
                };
                self.emit.tag_case_label(&atom.name, to_emit_hl(atom.highlight), &markup, value)
            }
            TagType::BlankToken => {} // Print nothing.
        }
    }

    /// C++ `PrintLanguage::parentheses` against the current RPN top
    /// (printlanguage.cc:270 reads `revpol.back()`).  Delegates to the pure
    /// [`crate::printlanguage::parentheses`] with the previous token for the
    /// `HiddenFunction` arm.
    fn parentheses_top(&self, op2: &OpToken) -> bool {
        if op2.paren_before_angle && crate::kuna_rustintegers::cast_before_angle(&self.revpol) {
            return true;
        }
        let top = self.revpol.last().expect("parentheses on empty revpol");
        if self.flat_chains() && crate::kuna_chainassoc::same_chain_right(top, op2) {
            return false;
        }
        let prev = if self.revpol.len() > 1 {
            Some(self.revpol[self.revpol.len() - 2].tok)
        } else {
            None
        };
        parentheses(top, op2, prev)
    }
}

// ===========================================================================
// The IR-coupled statement-body driver (w10-structure-printbody).
//
// This is the W9-emit closure: the per-statement RPN expression emission
// over the *structured* `sblocks` tree (C++ `PrintC::emitBlockGraph` ->
// `emitBlock{Copy,Basic,Ls,If,...}` -> `emitStatement` -> `emitExpression` ->
// `op->getOpcode()->push(...)` -> `recurse`).  It drives the (already ported and
// unit-tested) RPN engine above (`push_op`/`push_atom`) over the real
// `Funcdata` IR, resolving each Varnode leaf via `push_vn_explicit_ir` (the
// faithful `pushVnExplicit`: annotation/constant/register/`dat_<addr>` naming).
//
// The leaf-naming falls back to the address-/register-based form when no
// HighVariable Symbol is bound (Merge/naming is the next layer); the *structure*
// of the body (the if/else hierarchy, the statement sequence, the operator
// expressions, the comparison rendering) is fully driven here.
// ===========================================================================

use crate::architecture::Architecture;
use crate::cast::{CastContext, CastStrategy, CastStrategyC, OpRef, VnRef};
use crate::funcdata::Funcdata;
use crate::context::{BlockId, OpId, VarnodeId};
use kuna_num::opcodes::OpCode;

/// One resolved member token of a partial-symbol access walk (C++
/// `PartialSymbolEntry`, printc.cc:1985-1994).  A struct/union field becomes a
/// `Member` (`.field`); an array element becomes a `Subscript` (`[index]`).
enum PartialEntry {
    /// `object_member` token: `.field` with the field's name + `ident`
    /// (printc.cc:2046-2052).
    Member(String, int4),
    /// `subscript` token: `[index]` for an array element (printc.cc:2062-2070).
    Subscript(int4),
    /// Artificial `object_member` with no backing field (C++ `entry.field == 0`,
    /// printc.cc:2106-2117): renders `unnamedField(offset,size)` = `._<off>_<sz>_`
    /// when a composite member walk lands on an offset/size with no exact field.
    Unnamed(int8, int4),
}

/// The member walk of one partial access, before any token is emitted
/// ([`PrintC::partial_walk`]).
struct PartialWalk {
    stack: Vec<PartialEntry>,
    finalcast: Option<std::rc::Rc<crate::dtype::Datatype>>,
    unnamed_in: Option<std::rc::Rc<crate::dtype::Datatype>>,
    result_type: Option<std::rc::Rc<crate::dtype::Datatype>>,
    /// The type of the member the path names, before any cast.
    member: Option<std::rc::Rc<crate::dtype::Datatype>>,
}

/// The bytes a `__builtin_memset` or `__builtin_memmove` writes
/// ([`PrintC::wide_source`]).
enum WideSource {
    /// One byte, repeated.
    Fill(u8),
    /// The bytes of a variable that no member names, at this offset.
    Piece(String, PartialWalk, int8),
    /// A whole variable.
    Variable,
}

/// Is `v` a variable the C names, whose address a copy can take?
fn is_wide_variable(v: &crate::varnode::Varnode) -> bool {
    !v.is_constant() && !v.is_implied() && v.get_high().is_some()
}

impl PrintC {
    /// A plain render starts this function's record when asked to. A markup pass
    /// keeps the plain render's record of the same function (provenance and
    /// token renders follow it), never another function's.
    fn begin_pointer_record(&mut self, fd: &Funcdata) {
        self.pointer_candidate = None;
        if !self.emit.emits_markup() {
            self.pointer_record = (self.record_pointer_arguments
                && self.out_lang == crate::kuna_lang::OutLang::C)
                .then(|| crate::kuna_pointerargs::Record::new(fd))
                .flatten();
        } else if self.pointer_record.as_ref().is_some_and(|r| {
            Some(&r.entry) != crate::kuna_pointerargs::entry(fd.get_address()).as_ref()
        }) {
            self.pointer_record = None;
        }
    }

    /// Record where the cast `op` to `ct`, whose `(` and type were just printed,
    /// begins, when it casts the target of a call through a field of a
    /// synthesized record ([`FieldSite`](crate::kuna_pointerargs::FieldSite)). A
    /// call printed twice, in a duplicated return, has a site for each.
    fn record_field_cast(&mut self, fd: &Funcdata, op: OpId, ct: &std::rc::Rc<crate::dtype::Datatype>) {
        let (PrintEmit::NoMarkup(emit), Some(record)) = (&mut self.emit, self.pointer_record.as_mut()) else { return };
        let Some(target) = fd.obank().get(op).and_then(|o| o.get_out()) else { return };
        let Some(call) = fd.lone_descend(target) else { return };
        if fd.obank().get(call).and_then(|o| o.get_in(0)) != Some(target) {
            return;
        }
        let Some(mut at) = fd.kuna_field_calls().iter().position(|c| c.op == call) else { return };
        let mut position = emit.position();
        let printed = declaration_text(ct, "", self.rt_ctx.clone()).len() + 1;
        let Some(column) = position.column.checked_sub(printed) else { return };
        position.column = column;
        if record.fields.get(at).is_some_and(|site| site.position.line != 0) {
            record.fields.push(record.fields[at].clone());
            at = record.fields.len() - 1;
        }
        let Some(site) = record.fields.get_mut(at) else { return };
        site.position = position;
        site.declaration = crate::kuna_calltargettype::declarable_in_record(ct)
            .then(|| declaration_text(ct, &site.field, self.rt_ctx.clone()));
    }

    /// Record pointer-argument facts during the next plain C render, discarding
    /// any record a previous render left behind.
    pub fn set_record_pointer_arguments(&mut self, on: bool) {
        self.record_pointer_arguments = on;
        self.pointer_record = None;
    }

    /// The facts recorded by the last plain render, whose text was `untrimmed`,
    /// positioned against that text with its leading newlines removed. Stops
    /// recording until the next [`set_record_pointer_arguments`](Self::set_record_pointer_arguments).
    pub fn take_pointer_arguments(
        &mut self,
        untrimmed: &str,
    ) -> Option<crate::kuna_pointerargs::Record> {
        self.record_pointer_arguments = false;
        let mut record = self.pointer_record.take()?;
        record.trim_lines(untrimmed);
        Some(record)
    }

    /// Whether the renders since the last call emitted a folded `va_start`
    /// initializer, the one place the printer names `va_list`; clears the mark.
    pub fn take_va_start(&mut self) -> bool {
        std::mem::take(&mut self.va_start_printed)
    }

    /// The analysis warnings the last plain render, whose text was `untrimmed`,
    /// wrote, positioned against that text with its leading newlines removed.
    pub fn take_warnings(&mut self, untrimmed: &str) -> Vec<crate::kuna_functionwarnings::Warning> {
        let mut warnings = std::mem::take(&mut self.warnings);
        crate::kuna_functionwarnings::trim_lines(&mut warnings, untrimmed);
        warnings
    }

    /// Record `warning` on the line of the comment `token` just written; a
    /// markup pass records nothing.
    pub(super) fn record_warning(&mut self, mut warning: crate::kuna_functionwarnings::Warning, token: &str) {
        if let PrintEmit::NoMarkup(emit) = &mut self.emit {
            warning.line = emit.position().line - token.matches('\n').count();
            self.warnings.push(warning);
        }
    }

    /// C++ `PrintC::docFunction` (printc.cc:2790), transcribed faithfully and
    /// driven over a real [`Funcdata`] + [`Architecture`]: emit the signature
    /// shell (real return type from the recovered proto), then the **structured
    /// body** (`emitBlockGraph(&fd->getStructure())`) when `sblocks` is present,
    /// and return the plain-text C.
    ///
    /// The emission itself is [`emit_function_document`](PrintC::emit_function_document),
    /// shared verbatim with [`doc_function_markup`](PrintC::doc_function_markup)
    /// so the plain-text and markup entries can never drift; this entry keeps the
    /// active back-end (`EmitNoMarkup`, byte-exact) and returns its text.
    pub fn doc_function_full(&mut self, fd: &Funcdata, arch: &Architecture) -> String {
        self.emit_function_document(fd, arch);
        self.emit.output_str().to_string()
    }

    /// Emit plain C and retain only each statement root's `opref` in the same
    /// pass. This is intentionally smaller than token provenance: it exists so
    /// exact-site presentation repairs can bind a rendered statement to one
    /// p-code occurrence without paying for a second full markup render.
    pub fn doc_function_full_with_statement_provenance(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
    ) -> (String, MarkupProvenance) {
        self.emit.set_plain_statement_provenance(true);
        self.emit_function_document(fd, arch);
        let text = self.emit.output_str().to_string();
        let provenance = self.emit.take_plain_statement_provenance();
        self.emit.set_plain_statement_provenance(false);
        (text, provenance)
    }

    /// Select whether `PrintC` emits token-markup (C++
    /// `EmitPrettyPrint::setMarkup`, prettyprint.cc:2531, driven from
    /// `ArchitectureGhidra`'s ctor `print->setMarkup(true)`, ghidra_arch.cc:917).
    /// Swaps the concrete [`PrintEmit`] variant; a fresh buffer either way (each
    /// leaf owns its own sink). The indent increment (`option indentincrement`)
    /// lives on the leaf and is carried into the new one, so a markup render and
    /// the plain renders after it keep the printer's setting. The standalone
    /// datatest path NEVER calls this, so `emit` stays `NoMarkup` and the
    /// 675-assertion byte output is untouched.
    pub fn set_markup(&mut self, val: bool) {
        self.emit = if val {
            let mut markup = PrintEmit::Markup(EmitMarkup::new());
            markup.set_indent_increment(self.emit.get_indent_increment());
            markup
        } else {
            self.plain_emit()
        };
    }

    /// Emit the ghidra-mode `decompileAt` clang token-markup `<function>` document
    /// (C++ `ArchitectureGhidra::print->docFunction(fd)`, ghidra_process.cc:329):
    /// run the IDENTICAL [`emit_function_document`](PrintC::emit_function_document)
    /// sequence that drives `doc_function_full`, but over an [`EmitMarkup`]
    /// back-end so each token carries its `opref`/`varref` (resolved to the SAME
    /// `get_time()` / `get_create_index()` that `Funcdata::encode`'s `<ast>` uses,
    /// so a token resolves against the AST by construction).  Returns the packed
    /// bytes; the back-end is restored to plain text so the printer stays reusable.
    pub fn doc_function_markup(&mut self, fd: &Funcdata, arch: &Architecture) -> Vec<u8> {
        self.doc_function_markup_data(fd, arch).0
    }

    /// Capture the source-line `opref`/`varref` associations produced by the
    /// same token stream as [`Self::doc_function_full`].
    pub fn doc_function_provenance(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
    ) -> MarkupProvenance {
        self.doc_function_markup_data(fd, arch).1
    }

    /// The markup pass of [`Self::doc_function_provenance`] with every token
    /// captured at its plain-text position ([`crate::prettyprint::EmitToken`]).
    pub fn doc_function_tokens(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
    ) -> (MarkupProvenance, Vec<crate::prettyprint::EmitToken>) {
        self.set_markup(true);
        self.emit.set_capture_tokens(true);
        self.emit_function_document(fd, arch);
        let _ = self.emit.flush();
        let provenance = self.emit.take_markup_provenance();
        let tokens = self.emit.take_markup_tokens();
        self.set_markup(false);
        (provenance, tokens)
    }

    fn doc_function_markup_data(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
    ) -> (Vec<u8>, MarkupProvenance) {
        self.set_markup(true);
        self.emit_function_document(fd, arch);
        // C++ docFunction ends in emit->flush(); EmitMarkup's flush is a no-op
        // (packed elements are self-delimiting), so the byte stream is complete.
        let _ = self.emit.flush();
        let bytes = self.emit.take_markup_bytes();
        let provenance = self.emit.take_markup_provenance();
        self.set_markup(false);
        (bytes, provenance)
    }

    /// (kuna) Render ONLY the function's prototype declaration —
    /// `<ret> <name>(<params>);` — as plain text, for the `kuna
    /// decompile-project` `.h` artifact.
    ///
    /// Mirrors [`doc_function_full`](PrintC::doc_function_full)'s capture
    /// harness (`set_output_stream()` reset → emit → `output_str()`), driving
    /// the IDENTICAL [`emit_prototype_declaration`](PrintC::emit_prototype_declaration)
    /// token sequence the full function document emits, so the `.h` prototype
    /// (minus the trailing `;` added here) matches the `.c` definition line
    /// char-for-char.  Deliberately does NOT emit the header warning comments
    /// (`emit_comment_func_header`) — prototype only.
    pub fn doc_prototype(&mut self, fd: &Funcdata, arch: &Architecture) -> String {
        self.emit.set_output_stream();
        // Same per-function realtypes context resolution as
        // `emit_function_document` — the type-name chokepoints read `rt_ctx`.
        self.rt_ctx = RealTypeCtx::for_function(fd, arch, self.out_lang);
        let markup = MarkupRef::none();
        self.emit_prototype_declaration(fd, arch, &markup);
        self.emit.print(";", SyntaxHighlight::NoColor);
        // C++ docFunction ends in emit->flush(); EmitNoMarkup writes straight
        // to its sink so this is a formality (kept for harness parity).
        let _ = self.emit.flush();
        self.emit.output_str().to_string()
    }

    /// (kuna) C++ `PrintC::docTypeDefinitions` (decompiler/cpp/printc.cc:2779):
    /// emit a C definition for every user-defined data-type in the factory, in
    /// [`TypeFactoryImpl::dependent_order`](crate::dtype::TypeFactoryImpl::dependent_order)
    /// (definition-before-use), skipping core types — the `.h` artifact of
    /// `kuna decompile-project`.
    ///
    /// Documented `(kuna)` divergences from the upstream emission (which prints
    /// one `typedef struct {…} name;` per type through the emitter):
    ///
    ///   * **forward-declaration block first**: every struct/union gets a
    ///     `typedef struct <n> <n>;` up front, then bodies follow as plain
    ///     `struct <n> { … };` in dependency order.  Upstream's anonymous
    ///     `typedef struct {…} n;` form cannot express a self-referential or
    ///     mutually-recursive pointer field; the tag+typedef split always can.
    ///     An incomplete (fieldless) struct emits ONLY the forward declaration,
    ///     annotated `/* opaque */`.
    ///   * **padding fields**: struct field-offset gaps and trailing padding
    ///     render as explicit `undefined1 _pad<hexoff>[N];` members so
    ///     `sizeof(struct <n>)` matches the decompiler's layout when recompiled.
    ///   * **name sanitisation + dedup**: a non-C identifier is rewritten
    ///     (annotated `/* renamed from "…" */`); a later duplicate name emits
    ///     `/* duplicate type name skipped: <n> */` instead of a redefinition.
    ///
    /// Emission is direct string building (no emitter markup exists for type
    /// definitions); the per-type body renderers are pure functions
    /// ([`compose_type_body`] etc.) for unit-testability.
    pub fn doc_type_definitions(&mut self, arch: &Architecture) -> String {
        let deporder =
            crate::kuna_structsynth::ledger::in_name_order(arch.types_impl().dependent_order());
        render_type_definitions(&deporder, RealTypeCtx::from_arch(arch, self.out_lang))
    }

    /// The shared body-emission sequence of C++ `PrintC::docFunction`
    /// (printc.cc:2790), back-end-agnostic: `beginFunction` → header comment →
    /// prototype declaration → `openBraceIndent` → local var decls → block graph →
    /// `closeBraceIndent` → `endFunction`.  Driven by whichever [`PrintEmit`]
    /// variant is active, so [`doc_function_full`](PrintC::doc_function_full)
    /// (plain text) and [`doc_function_markup`](PrintC::doc_function_markup)
    /// (packed markup) share ONE emission path — the token stream (and every
    /// `MarkupRef` populated below) is identical; only the leaf that serializes it
    /// differs.
    fn emit_function_document(&mut self, fd: &Funcdata, arch: &Architecture) {
        self.emit.set_output_stream();
        self.local_name_overrides.clear();
        self.indirect_input_aliases.clear();
        self.signature_param_names.clear();
        self.go_suppressed_labels.clear();
        self.local_name_aliases.clear();
        self.local_name_standalones.clear();
        self.declared_locals.clear();
        self.declared_local_index.clear();
        self.declared_entry = Some(fd.get_address().clone());
        self.pointer_decls.clear();
        self.begin_pointer_record(fd);
        if !self.emit.emits_markup() {
            self.warnings.clear();
        }
        // (kuna `signedness`) Round the declared signedness of this function's
        // integer locals from the operations applied to them.  Computed before
        // any declaration is written and consumed by
        // `local_decl_type_and_comment` (the declaration) and `op_type_cast_ir`
        // (the casts the new declaration makes redundant).
        let cast_sign = arch.cast_sign && self.out_lang.profile().caps.integer_promotion;
        self.sign_plan = crate::kuna_typeround::plan(
            fd,
            arch.signedness,
            arch.signedness_floor(),
            cast_sign,
            arch.types_impl(),
            |high| {
                decl_type_representative(fd, arch, high)
                    .and_then(|vn| fd.vbank().get(vn))
                    .map(|v| v.get_type().clone())
            },
        );
        let promotes = !self.options.nocasts && self.out_lang.profile().caps.integer_promotion;
        self.cast_implied.begin(
            arch.cast_implied && promotes,
            cast_sign,
            arch.cast_ternary && promotes && arch.types().get_size_of_int() == 4,
            if promotes && arch.types().get_size_of_int() == 4 {
                arch.cast_widen
            } else {
                crate::kuna_castwiden::CastWidenMode::Off
            },
            arch.cast_narrow && promotes && arch.types().get_size_of_int() == 4,
        );
        self.signed_char = arch.signed_char
            && promotes
            && self.out_lang == crate::kuna_lang::OutLang::C
            && crate::kuna_signedchar::plain_char_unsigned(&arch.archid, arch.image_apple, arch.cspec_char_unsigned());
        self.signed_piece = None;
        self.stmt_op = None;
        // (kuna) Publish the fd for the fd-free RPN leaf emitters (emit_atom /
        // emit_op) to resolve op/varnode arena keys to the <ast> ids while markup
        // is active.  SAFETY: `fd` outlives this call; it is only ever read
        // (get_time/get_create_index), never mutated through the pointer, and
        // aliases `fd` (a distinct object from `self`), so no `&mut self` here
        // conflicts.  Cleared before return so the pointer never escapes the call.
        self.emit_fd = Some(fd as *const Funcdata);
        // (kuna) Resolve the `realtypes` rendering context once per function from
        // the live architecture (the gate + the `long`-is-8 data-model fact); every
        // type-name chokepoint below reads `self.rt_ctx`.
        self.rt_ctx = RealTypeCtx::for_function(fd, arch, self.out_lang);
        self.named_globals = crate::kuna_namedglobals::References::for_function();
        self.unit_calls = crate::kuna_unitcalls::Calls::default();
        self.entry_stack = None;
        self.word_parameters.clear();
        self.import_data_names.clear();
        self.unit_registers = crate::kuna_unitregisters::Registers::default();
        self.unit_constants.clear();
        self.globalref = crate::kuna_globalref::plan(
            fd,
            arch,
            self.options.global_ref,
            self.out_lang == crate::kuna_lang::OutLang::C,
        );
        // commsorter.setupFunctionList(...) (C++ printc.cc:2799): place this
        // function's comments into their basic blocks so the body emitters can
        // pick them up in order.
        self.setup_comments(fd, arch);
        let markup = MarkupRef::none();

        // The preambles belong to the function's element: the Ghidra client
        // discards an answer that holds anything beside it.
        let id1 = self.emit.begin_function();
        self.emit_type_definition_preamble(fd);
        self.emit_bytearray_preamble(fd);
        let mmio_definitions = self.plan_mmio_masks(fd, arch);

        // emitCommentFuncHeader(fd): the header warning comments (C++
        // printc.cc:2801) — the `Comment::warningheader` lines the analysis
        // buffered into `glb->commentdb` (e.g. "Inlined function: X").  The full
        // CommentSorter is a separate item; the header subset that `print C`
        // renders before the prototype is emitted here from the comment database.
        self.emit_comment_func_header(fd, arch);
        self.emit.tag_line(); // emitCommentFuncHeader trailing tagLine

        // emitFunctionDeclaration shell (the prototype segment, shared with
        // `doc_prototype`).
        self.emit_prototype_declaration(fd, arch, &markup);
        // (kuna warnstyle, DIV-39) header-warning slugs collected by
        // emit_comment_func_header land at the end of the prototype line —
        // except under `braceformat function same`, where the brace shares
        // that line and must print BEFORE the comment (a `// slug {` would
        // swallow the brace).
        let id = if self.options.brace_func == BraceStyle::SameLine || self.out_lang == crate::kuna_lang::OutLang::Go {
            let id = self.emit.open_brace_indent("{", self.output_brace(self.options.brace_func));
            self.flush_eol_warnings();
            id
        } else {
            self.flush_eol_warnings();
            self.emit.open_brace_indent("{", self.output_brace(self.options.brace_func))
        };
        // emitLocalVarDecls(fd) (printc.cc:2805 / emitGlobalVarDeclsRecursive +
        // the scope walk): one `<type> <name>;` per named local HighVariable, in
        // name order, followed by a blank separating line before the body.  The
        // ScopeLocal symbol walk is the W4 surface; we emit from the named
        // HighVariables directly (the `kuna_name` stand-in), which is the same set
        // of locals the scope would declare.
        let atomic_return = if self.out_lang == crate::kuna_lang::OutLang::Go
            && !self.signature_param_names.values().any(|name| name == "atomic" || name == "unsafe")
        {
            super::kuna_goatomicreturn::plan(fd, arch)
        } else {
            None
        };
        if self.tasking_interrupt(fd).is_some() {
            // The compiler's interrupt epilogue owns both the latch and the mask.
            self.emit_comment_group(fd, None);
        } else if let Some(plan) = atomic_return {
            crate::kuna_renderfault::check(fd.get_address().get_offset());
            if let Some(block) = fd.obank().get(plan.atomic).and_then(|op| op.get_parent()) {
                self.commsorter.setup_block_list(fd.bblocks_ref().block(block).get_index());
            }
            self.emit.reset_pending_fired();
            self.emit_comment_group(fd, Some(plan.atomic));
            self.emit_go_atomic_return(fd, arch, &plan);
            self.emit_comment_group(fd, None);
        } else {
            debug_assert_eq!(fd.undecided_block(), None, "a block with two ways out has no branch");
            self.code_pairs = crate::kuna_codespace::pairs(fd, |op| {
                self.is_suppressed_statement(fd, op)
                    || fd.obank().get(op).and_then(|o| o.get_out()).and_then(|out| fd.vbank().get(out)).is_some_and(|v| v.is_implied())
            });
            debug_assert_eq!(fd.undecided_block(), None, "a block with two ways out has no branch");
            self.plan_wrapping(fd);
            self.store_sinks = self.plan_store_sinks(fd, arch);
            self.tasking_idioms = if self.out_lang == crate::kuna_lang::OutLang::C && fd.get_arch().tasking_c {
                super::kuna_taskingidioms::plan(fd)
            } else {
                Default::default()
            };
            self.tls_folds = if self.out_lang == crate::kuna_lang::OutLang::C {
                crate::p9_emit::kuna_tlsfold::plan(fd, arch)
            } else {
                Default::default()
            };
            // (kuna forstep) plan the loops first: a temporary the `for` update absorbs
            // is no longer declared.
            let plans = fd.sblocks_ref().root.map(|root| self.loop_plans(fd, arch, root));
            self.for_dead_temps = plans
                .as_ref()
                .map(|(_, steps)| crate::p8_structure::kuna_forstep::dead_temps(fd, steps.values()))
                .unwrap_or_default();
            self.pending_loop_plans = plans;
            let _emitted_decls = self.emit_local_var_decls(fd, arch);
            self.for_dead_temps.clear();
            self.emit_indirect_input_aliases(fd, arch);
            for (name, value) in &mmio_definitions {
                self.emit.tag_line();
                self.emit.print(&format!("#define {name} ({value})"), SyntaxHighlight::NoColor);
            }
            crate::kuna_renderfault::check(fd.get_address().get_offset());
            if fd.sblocks_get_size() != 0 {
                self.emit_entry_stack(fd, arch);
                self.emit_entry_guards(fd, arch);
                self.emit_word_parameters(fd);
                self.emit_function_body(fd, arch);
            } else {
                self.pending_loop_plans = None;
                // No structured tree: keep the brace-matched shell and name the real
                // cause.  A caught pipeline abort discards the analyzed Funcdata, so
                // what is being rendered is the previous, un-decompiled one — that is
                // a pipeline failure (the driver stamped its reason), NOT structuring
                // declining on analyzed IR.
                self.emit.tag_line();
                let warning = match fd.kuna_pipeline_failure() {
                    Some(reason) => format!("WARNING: decompilation failed: {reason}"),
                    None => "WARNING: structured blocks unavailable (structuring declined)".to_string(),
                };
                let text = format!("/* {warning} */");
                self.emit.print(&text, SyntaxHighlight::CommentColor);
                self.record_warning(crate::kuna_functionwarnings::Warning::new(None, &warning), &text);
            }
            self.store_sinks.clear();
            self.tls_folds.clear();
        }
        // (kuna warnstyle, DIV-39) drain any slug still pending from a
        // construct with no closer flush point onto the last body line, so no
        // warning is ever silently dropped or carried out of this function.
        self.flush_eol_warnings();
        self.emit_remaining_binder_notes(fd);
        for name in mmio_definitions.keys() {
            self.emit.tag_line();
            self.emit.print(&format!("#undef {name}"), SyntaxHighlight::NoColor);
        }
        self.emit.close_brace_indent("}", id);
        self.emit.tag_line();
        self.emit.end_function(id1);
        self.emit.flush().expect("PrintC::docFunction: emit flush");
        self.named_globals.finish_function();
        // (kuna) Retire the scoped fd pointer (see the field doc): it is valid
        // only for this call's dynamic extent.
        self.emit_fd = None;
    }

    fn bytearray_access(
        &self,
        fd: &Funcdata,
        vn: VarnodeId,
    ) -> Option<crate::kuna_bytearrayc::Access> {
        if !self.options.bytearray_c || self.out_lang != crate::kuna_lang::OutLang::C {
            return None;
        }
        crate::kuna_bytearrayc::access(fd, vn)
    }

    fn plan_mmio_masks(
        &mut self, fd: &Funcdata, arch: &Architecture,
    ) -> std::collections::BTreeMap<String, String> {
        self.mmio_masks.clear();
        let mut definitions = std::collections::BTreeMap::new();
        if arch.mmio_field_masks.is_empty() || self.out_lang != crate::kuna_lang::OutLang::C {
            return definitions;
        }
        for op in fd.obank().iter_alive() {
            let Some((vn, name)) = super::kuna_mmiomask::operand(fd, arch, op) else { continue };
            if fd.get_scope_local().is_some_and(|scope| scope.local_name_used(name))
                || arch.symboltab.get_global_scope().is_some_and(|scope| {
                    !arch.symboltab.find_by_name(scope, name).is_empty()
                })
            {
                continue;
            }
            let Some(value) = self.integer_constant_token(fd, arch, vn, op) else { continue };
            let definition = definitions.entry(name.to_owned()).or_insert_with(|| value.clone());
            if *definition == value {
                self.mmio_masks.insert(op, (vn, name.to_owned()));
            }
        }
        definitions
    }

    fn push_mmio_mask(&mut self, op: OpId, vn: VarnodeId) -> bool {
        let Some((mask_vn, name)) = self.mmio_masks.get(&op) else { return false };
        if *mask_vn != vn {
            return false;
        }
        self.push_atom(&Atom::with_op_vn(
            name.clone(), TagType::Syntax, crate::printlanguage::SyntaxHighlight::const_color, op_key(op), vn_key(vn),
        ));
        true
    }

    fn emit_bytearray_preamble(&mut self, fd: &Funcdata) {
        if !self.options.bytearray_c || self.out_lang != crate::kuna_lang::OutLang::C {
            return;
        }
        let pairs: std::collections::BTreeSet<_> = fd
            .vbank()
            .iter_loc()
            .filter_map(|vn| {
                self.bytearray_access(fd, vn)
                    .filter(|a| a.size > 1)
                    .map(|a| (a.size, a.big))
            })
            .collect();
        for (size, big) in pairs {
            for line in crate::kuna_bytearrayc::preamble(size, big).lines() {
                self.emit.tag_line();
                self.emit.print(line, SyntaxHighlight::NoColor);
            }
        }
    }

    fn push_bytearray_address(
        &mut self,
        access: &crate::kuna_bytearrayc::Access,
        op: OpId,
        vn: VarnodeId,
    ) {
        self.push_op(&tokens::ADDRESSOF, Some(op_key(op)));
        self.push_bytearray_element(access, op, vn);
    }

    /// `name[offset]`, in tokens: a markup client reads a name token as one identifier.
    fn push_bytearray_element(&mut self, access: &crate::kuna_bytearrayc::Access, op: OpId, vn: VarnodeId) {
        self.push_op(&tokens::SUBSCRIPT, Some(op_key(op)));
        self.push_atom(&Atom::with_op_vn(
            &access.name,
            TagType::VarToken,
            crate::printlanguage::SyntaxHighlight::var_color,
            op_key(op),
            vn_key(vn),
        ));
        self.push_atom(&Atom::syntax(
            access.offset.to_string(),
            TagType::Syntax,
            crate::printlanguage::SyntaxHighlight::const_color,
        ));
    }

    fn push_bytearray_read(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        vn: VarnodeId,
        op: OpId,
    ) -> bool {
        let Some(access) = self.bytearray_access(fd, vn) else {
            return false;
        };
        if access.size == 1 {
            self.named_globals.record(fd, arch, fd.vbank().get(vn).unwrap().get_addr(), &access.name);
            self.push_bytearray_element(&access, op, vn);
            return true;
        }
        let ty = fd.vbank().get(vn).unwrap().get_type_read_facing(op).clone();
        let ty = ty.get_stripped().unwrap_or(ty);
        let cast = if matches!(
            ty.get_metatype(),
            crate::dtype::type_metatype::TYPE_INT | crate::dtype::type_metatype::TYPE_UINT
        ) && ty.get_size() == access.size
        {
            ty.clone()
        } else {
            let Ok(ty) = arch
                .types()
                .get_base(access.size, crate::dtype::type_metatype::TYPE_UINT)
            else {
                return false;
            };
            ty
        };
        self.named_globals.record(fd, arch, fd.vbank().get(vn).unwrap().get_addr(), &access.name);
        self.push_cast_open(&cast, op);
        self.push_op(&tokens::FUNCTION_CALL, Some(op_key(op)));
        self.push_atom(&Atom::syntax(
            crate::kuna_bytearrayc::helper(access.size, access.big, false),
            TagType::FuncToken,
            crate::printlanguage::SyntaxHighlight::funcname_color,
        ));
        self.push_bytearray_address(&access, op, vn);
        self.push_cast_close(&cast);
        true
    }

    fn emit_bytearray_store(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) -> bool {
        let Some(out) = fd.obank().get(op).and_then(|o| o.get_out()) else {
            return false;
        };
        let Some(access) = self.bytearray_access(fd, out) else {
            return false;
        };
        let operation = fd.obank().get(op).unwrap();
        if matches!(operation.code(), OpCode::CPUI_COPY | OpCode::CPUI_CAST)
            && operation
                .get_in(0)
                .and_then(|vn| fd.vbank().get(vn))
                .is_some_and(|v| {
                    matches!(
                        v.get_type_read_facing(op).get_metatype(),
                        type_metatype::TYPE_FLOAT
                            | type_metatype::TYPE_PTR
                            | type_metatype::TYPE_PTRREL
                            | type_metatype::TYPE_STRUCT
                            | type_metatype::TYPE_UNION
                            | type_metatype::TYPE_CODE
                    )
                })
        {
            return false;
        }
        self.named_globals.record(fd, arch, fd.vbank().get(out).unwrap().get_addr(), &access.name);
        if access.size == 1 {
            self.push_op(&tokens::ASSIGNMENT, Some(op_key(op)));
            self.push_bytearray_element(&access, op, out);
            self.push_bytearray_store_value(fd, arch, op, out);
            return true;
        }
        self.push_op(&tokens::FUNCTION_CALL, Some(op_key(op)));
        self.push_atom(&Atom::syntax(
            crate::kuna_bytearrayc::helper(access.size, access.big, true),
            TagType::FuncToken,
            crate::printlanguage::SyntaxHighlight::funcname_color,
        ));
        self.push_op(&tokens::COMMA, Some(op_key(op)));
        self.push_bytearray_address(&access, op, out);
        self.push_bytearray_store_value(fd, arch, op, out);
        true
    }

    /// A same-width integer CAST changes the array view, not the stored bits.
    fn push_bytearray_store_value(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        op: OpId,
        out: VarnodeId,
    ) {
        let operation = fd.obank().get(op).unwrap();
        let input = operation.get_in(0).filter(|&vn| {
            fd.vbank().get(vn).map(|v| v.get_size()) == fd.vbank().get(out).map(|v| v.get_size())
        });
        self.stmt_op = Some(op);
        if operation.code() == OpCode::CPUI_CAST && input.is_some() {
            self.push_vn_ir(fd, arch, input.unwrap(), op);
        } else {
            self.op_push_ir(fd, arch, op, None);
        }
        self.stmt_op = None;
    }

    /// (kuna `structdefs`) Emit the definitions of the composite/enum/typedef
    /// types this function's C names, above the function.
    ///
    /// Off by default, and a no-op for a function that names none.  The text is
    /// [`render_type_definitions`] over the referenced subset — the SAME
    /// renderer `kuna decompile-project` builds its `.h` type block with, so a
    /// preamble line and a header line for one type are one line.  A project
    /// export's bodies therefore suppress it (they include that header);
    /// see [`crate::kuna_structdefs`].  Each record prints as the factory holds
    /// it, the definition the JSON `types` array lists: what this function's
    /// own calls through a field state is cast at those calls, never declared
    /// here (`kuna_calltargettype`); a finished batch declares the fields its
    /// calls agree on, in this text too.
    ///
    /// Emitted as whole lines rather than tokens: a type definition has no
    /// `Varnode`/`PcodeOp` to bind markup to, so there is nothing for the
    /// markup back-end to reference beyond the line itself.
    fn emit_type_definition_preamble(&mut self, fd: &Funcdata) {
        if !self.options.struct_defs {
            return;
        }
        // (kuna outlang) The renderer is C by contract -- it builds a `.h` --
        // and a `struct X { … };` block in a Rust document is neither valid
        // Rust nor readable C. `kuna decompile-project` refuses a non-C output
        // language for the same reason rather than half-honouring it; here the
        // preamble declines and the body is emitted as it would be anyway.
        // Teaching the definition renderer the language plane belongs to that
        // plane, not to this option.
        if self.out_lang != crate::kuna_lang::OutLang::C {
            return;
        }
        let types = crate::kuna_structdefs::referenced_types(fd);
        if types.is_empty() {
            return;
        }
        let text = render_type_definitions(&types, self.rt_ctx.clone());
        for line in text.trim_end_matches('\n').split('\n') {
            self.emit.tag_line();
            if !line.is_empty() {
                self.emit.print(line, SyntaxHighlight::NoColor);
            }
        }
        self.emit.tag_line();
    }

    /// Emit the function prototype declaration (the `emitFunctionDeclaration`
    /// shell of C++ `PrintC::docFunction`, printc.cc:2790 →
    /// `emitFunctionDeclaration`, printc.cc:2380): the recovered return type,
    /// the function name, and the parenthesised
    /// [`emit_prototype_inputs`](PrintC::emit_prototype_inputs) parameter list —
    /// `<ret> <name>(<params>)`, no trailing `;` or body.
    ///
    /// Pure code motion out of
    /// [`emit_function_document`](PrintC::emit_function_document) (byte-identical
    /// there) so [`doc_prototype`](PrintC::doc_prototype) can emit the IDENTICAL
    /// token sequence standalone — the `.h`-prototype == `.c`-definition-line
    /// contract of `kuna decompile-project`.
    fn emit_prototype_declaration(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        markup: &MarkupRef,
    ) {
        match self.lang().forms.proto {
            crate::kuna_lang::ProtoForm::CPrefixReturn => {
                self.emit_prototype_declaration_c(fd, arch, markup)
            }
            crate::kuna_lang::ProtoForm::RustFnArrow => {
                self.emit_prototype_declaration_rust(fd, arch, markup)
            }
            crate::kuna_lang::ProtoForm::GoFunc => self.emit_prototype_declaration_go(fd, arch, markup),
        }
    }

    /// A later storage override can replace the prototype seen during flow.
    fn tasking_interrupt(&self, fd: &Funcdata) -> Option<u8> {
        let vector = fd.carmel_empty_vector?;
        let proto = fd.get_func_proto();
        (self.out_lang == crate::kuna_lang::OutLang::C && proto.has_store()
            && proto.num_params() == 0 && !proto.is_dotdotdot()
            && proto.get_output_type()?.get_metatype() == crate::dtype::type_metatype::TYPE_VOID)
            .then_some(vector)
    }

    fn emit_prototype_declaration_c(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        markup: &MarkupRef,
    ) {
        let display = fd.get_display_name().to_string();
        // Return type from the recovered proto output (C++ `getFuncProto().
        // getOutputType()`), defaulting to "void".  The output storage/type is
        // recovered by `ActionOutputPrototype` (the stand-alone `ProtoStoreInternal`
        // path).  The TYPE NAME is the W8 `ActionInferTypes` surface: until it
        // lands the recovered output type is the size-correct but un-inferred
        // base (metatype UNKNOWN), rendered as `undefined<N>` — the documented
        // residual vs. the oracle's inferred `uint1`.
        let rt = self.rt_ctx.clone();
        let (ret_type, ret_back) = if fd.get_func_proto().has_store() {
            fd.get_func_proto()
                .get_output_type()
                .map(|t| type_name_for_decl(t, rt.clone()))
                .unwrap_or_else(|| ("void".to_string(), String::new()))
        } else {
            ("void".to_string(), String::new())
        };

        self.cast_implied.record_return(format!("{ret_type}{ret_back}"));
        let idp = self.emit.begin_func_proto();
        if self.caller_stack_function(fd, arch) {
            self.emit.print("__attribute__((noinline)) ", SyntaxHighlight::KeywordColor);
        }
        let idret = self.emit.begin_return_type(markup);
        self.emit.tag_type(&ret_type, SyntaxHighlight::TypeColor, markup);
        self.emit.end_return_type(idret);
        self.emit.spaces(1, 0);
        if let Some(vector) = self.tasking_interrupt(fd) {
            self.emit.print(&format!("_interrupt({vector})"), SyntaxHighlight::KeywordColor);
            self.emit.spaces(1, 0);
        }
        let id1g = self.emit.open_group();
        // emitSymbolScope(fd->getSymbol()): Ghidra mode's display name is bare.
        if let Some(remote) = arch.remote_scope.as_ref() {
            let scopes = remote
                .function_at(fd.get_address())
                .map(|f| {
                    crate::kuna_namespaces::declaration_prefix(
                        self.context.namespace_strategy(),
                        &f.scope_path,
                    )
                })
                .unwrap_or_default();
            for scope in scopes {
                self.emit.print(&scope, SyntaxHighlight::GlobalColor);
                self.emit.print("::", SyntaxHighlight::NoColor);
            }
        }
        self.emit.tag_func_name(&display, SyntaxHighlight::FuncnameColor, markup);
        let id2 = self.emit.open_paren("(", 0);
        // emitPrototypeInputs (printc.cc:2298): the recovered proto's parameter
        // list, or `void` when there are none.  Each `ProtoParameter` renders its
        // declared type + name (`twostruct *ptr`, `int8 a`) via the C-declarator
        // builder; the backing-`Symbol` path (`emitVarDecl`) is the W4 scope
        // surface, so the param's own stored name + type are used directly.
        self.emit_prototype_inputs(fd, arch, markup);
        self.emit.close_paren(")", id2);
        if !ret_back.is_empty() {
            self.emit.print(&ret_back, SyntaxHighlight::NoColor);
        }
        self.emit.close_group(id1g);
        self.emit.end_func_proto(idp);
    }

    /// Emit the function's header warning comments (C++
    /// `PrintC::emitCommentFuncHeader`, printc.cc:3434): the
    /// `Comment::warningheader` lines the analysis buffered into the comment
    /// database, indexed at the function entry address, rendered as
    /// `/* <text> */` lines before the prototype.
    ///
    /// The full `CommentSorter` (`header_basic`/`header_unplaced` sub-orderings,
    /// the `option_unplaced` / `option_nocasts` synthetic headers) is the comment
    /// item; this carries the `warningheader` subset `head_comment_type` shows by
    /// default, in insertion order (the order the analysis produced them, which is
    /// the order `CommentSorter` keeps for same-address header comments).
    fn emit_comment_func_header(&mut self, fd: &Funcdata, arch: &Architecture) {
        use crate::architecture::comment_type;
        let func_addr = fd.get_address();
        let space = match func_addr.get_space() {
            Some(s) => std::rc::Rc::clone(s),
            None => return,
        };
        let off = func_addr.get_offset();
        self.emit_binder_transactions(arch, &space, off);
        // (kuna, Phase 3) Plain HEADER (plate) comments render first — the C++
        // emitCommentFuncHeader handles `Comment::header` through the same
        // sorter.  These come from the ghidra-mode getComments fill (Java PLATE
        // comments) and the ghidra-mode `Kuna v…` banner; the standalone
        // pipeline never inserts HEADER-typed comments, so this arm is inert
        // there.  Header comments are informational, never inline-slugged.
        let plates: Vec<String> = arch
            .commentdb
            .for_function(func_addr)
            .filter(|c| c.tp == crate::comment::comment_type::HEADER)
            .map(|c| c.text.clone())
            .collect();
        for text in plates {
            self.emit.tag_line();
            self.emit.tag_comment(
                &format!("/* {text} */"),
                SyntaxHighlight::CommentColor,
                &space,
                off,
            );
        }
        let entry_stack = self.uses_saved_return(fd, arch).then(crate::kuna_callerstack::note);
        // Collect the matching header WARNING comments (the commentdb borrow is
        // released before the `&mut self.emit` writes).
        let headers: Vec<String> = arch
            .commentdb
            .for_function(func_addr)
            .filter(|c| c.tp == comment_type::warningheader)
            .map(|c| c.text.clone())
            .chain(arch.unset_reads.then(|| crate::kuna_unsetreads::warning(fd, arch)).flatten())
            .chain(crate::kuna_porterror::note(fd, arch))
            .chain(entry_stack)
            .collect();
        for text in headers {
            // (kuna compactc) A structuring note is left out in either style.
            if self.options.compact_c.drops_notes() && crate::kuna_compactc::is_restructure_note(&text) {
                continue;
            }
            // (kuna warnstyle, DIV-39) Inline mode: header warnings collect as
            // slugs and flush at the end of the prototype line.
            let warning = crate::kuna_functionwarnings::Warning::new(Some(off), &text);
            if self.options.warn_inline {
                self.eol_warns.push((warning_slug(&text), std::rc::Rc::clone(&space), off, Some(warning)));
                continue;
            }
            // emitLineComment(0, comm): a fresh line then the `/* text */` token.
            self.emit.tag_line();
            let token = format!("/* {text} */");
            self.emit.tag_comment(&token, SyntaxHighlight::CommentColor, &space, off);
            self.record_warning(warning, &token);
        }
    }

    /// Emit the function prototype's input parameter list (C++
    /// `PrintC::emitPrototypeInputs`, printc.cc:2298): `void` if there are no
    /// parameters, else the comma-separated `<type> <name>` declarations,
    /// followed by `, ...` for a vararg prototype.
    ///
    /// The C++ emits each parameter through its backing `Symbol` (`emitVarDecl`)
    /// when present, else the type with no name.  The merged-tree `ProtoParameter`
    /// has no backing `Symbol` (W4 scope), but it *does* carry the declared name +
    /// type (set by `update_all_types` from the parsed `PrototypePieces`), so the
    /// name + the C-declarator are rendered directly here — observationally the
    /// same text the C++ `emitVarDecl` produces for a named, typed parameter.
    fn emit_prototype_inputs(&mut self, fd: &Funcdata, arch: &Architecture, markup: &MarkupRef) {
        let proto = fd.get_func_proto();
        if !proto.has_store() {
            self.emit.tag_type("void", SyntaxHighlight::TypeColor, markup);
            return;
        }
        let sz = proto.num_params();
        // (kuna varargsave) a variadic list with no named parameter is `(...)`.
        if sz == 0 && !proto.is_dotdotdot() {
            self.emit.tag_type("void", SyntaxHighlight::TypeColor, markup);
        } else if sz != 0 {
            let mut print_comma = false;
            for i in 0..sz {
                let param = match proto.get_param(i) {
                    Some(p) => p,
                    None => continue,
                };
                // hide_thisparam + isThisPointer: the `this`-pointer hiding is the
                // C++ option/class-method surface (no `this` on the recovery path).
                // C++ `emit->print(COMMA)` with `COMMA = ","` — no trailing space.
                if print_comma {
                    self.emit.print(",", SyntaxHighlight::NoColor);
                }
                print_comma = true;
                // The function-being-decompiled's prototype is backed by a
                // `ProtoStoreSymbol` in C++; a recovered (unlocked) parameter with
                // an empty stored name resolves through its scope symbol to the
                // default name (`Scope::buildDefaultName`, the
                // `Symbol::function_parameter` branch).  kuna's merged-tree proto
                // store keeps the literal empty name, so reproduce that default
                // here: angr-style `a<i>`, ghidra-style `param_<i+1>`.
                let default_name;
                let mut name = param.get_name();
                if name.is_empty() {
                    default_name = crate::database::kuna_materialized_param_name(
                        arch.name_style_angr,
                        i,
                        "",
                    );
                    name = default_name.as_str();
                }
                self.signature_param_names.insert(i, name.to_string());
                let ty = if self.out_lang == crate::kuna_lang::OutLang::C {
                    crate::kuna_indirectargs::source_type(proto, param)
                } else { param.get_type().cloned() };
                match ty {
                    Some(ty) => {
                        let (front, back) = declarator_parts(&ty, self.rt_ctx.clone());
                        self.cast_implied.record_param(name, format!("{front}{back}"));
                        self.pointer_decls.record(name, &front, &back, false);
                        let kind = crate::kuna_pointerargs::parameter_kind(&ty).filter(|_| back.is_empty());
                        if !self.emit.emits_markup() && self.emit_fd.is_some() && kind.is_some()
                        {
                            let slot = self
                                .pointer_record
                                .as_mut()
                                .filter(|r| Some(&r.entry) == crate::kuna_pointerargs::entry(fd.get_address()).as_ref())
                                .and_then(|r| r.parameters.get_mut(i as usize));
                            if let (Some(slot), Some(address)) =
                                (slot, crate::kuna_pointerargs::entry(&param.get_address()))
                            {
                                *slot = kind.map(|kind| crate::kuna_pointerargs::Parameter {
                                    storage: (address, param.get_size()),
                                    spelling: format!("{front}{back}"),
                                    kind,
                                });
                            }
                        }
                        // C++ `pushTypeStart(type, noident)`: the separating token is
                        // `type_expr_nospace` only when there is no identifier AND no
                        // declarator modifier (`noident && typestack.size()==1`); else
                        // `type_expr_space`.  A `*` front glues to the name (no space).
                        let has_modifier = front.ends_with('*') || !back.is_empty();
                        self.emit.tag_type(&front, SyntaxHighlight::TypeColor, markup);
                        let want_space =
                            !front.ends_with('*') && (!name.is_empty() || has_modifier);
                        if want_space {
                            self.emit.spaces(1, 0);
                        }
                        if !name.is_empty() {
                            self.emit.tag_variable(name, SyntaxHighlight::VarColor, markup);
                        }
                        if !back.is_empty() {
                            self.emit.print(&back, SyntaxHighlight::NoColor);
                        }
                    }
                    None => {
                        self.emit.tag_type("void", SyntaxHighlight::TypeColor, markup);
                    }
                }
            }
        }
        if proto.is_dotdotdot() {
            if sz != 0 {
                self.emit.print(",", SyntaxHighlight::NoColor);
            }
            self.emit.print("...", SyntaxHighlight::NoColor);
        }
    }

    /// Emit one `<type> <name>;  // <storage>` declaration per named local
    /// HighVariable, in the order `declorder` picks, returning `true` if any were emitted (C++
    /// `emitLocalVarDecls` + `emitVarDeclStatement`, printc.cc:2652).  The W4
    /// ScopeLocal symbol walk is the missing surface; the named HighVariables
    /// (`kuna_name`) are the same locals the scope would declare.  A trailing
    /// blank `tag_line` separates the decl block from the body (the C++ blank line
    /// `emitVarDecl`s produce before the statement list).
    pub fn emit_local_var_decls(&mut self, fd: &Funcdata, arch: &Architecture) -> bool {
        // Collect (name, type_name, storage_comment) for each named local high,
        // de-duplicated by high and ordered by name.
        let mut decls: Vec<(crate::context::HighVariableId, String)> = Vec::new();
        let mut seen: std::collections::BTreeSet<crate::context::HighVariableId> =
            std::collections::BTreeSet::new();
        // (kuna) The authoritative signature-parameter name set. The `is_param`
        // storage-containment test below false-positives on a LOCAL high that merely
        // has an instance overlapping a parameter register (a merge artifact: an
        // un-coalesced phi output that picked up a param-register varnode). Such a
        // local was then SKIPPED from body declarations yet still emitted in the
        // statements -> an **undeclared variable / invalid C** (e.g. tar
        // make_directory's `v5`). Ghidra keys declarations on the Symbol category, so a
        // no_category local is always declared even when it overlaps a parameter; gate
        // the skip on the high's name actually being one of the prototype's parameters.
        // This only makes the skip STRICTER (never removes a declaration) — byte-identical
        // on any function that was already valid C.
        let param_names: std::collections::BTreeSet<String> = {
            let proto = fd.get_func_proto();
            let mut s = std::collections::BTreeSet::new();
            if proto.has_store() {
                for i in 0..proto.num_params() {
                    if let Some(p) = proto.get_param(i) {
                        let n = p.get_name();
                        let nm = if n.is_empty() {
                            crate::database::kuna_materialized_param_name(
                                arch.name_style_angr,
                                i,
                                "",
                            )
                        } else {
                            n.to_string()
                        };
                        s.insert(nm);
                    }
                }
            }
            s
        };
        // (kuna) Accumulators that hold a parameter and a byte that is not part of it.
        let mut guards = Vec::new();
        let named = SameNamed::new(fd);
        let vlist: Vec<crate::context::VarnodeId> = fd.vbank().iter_loc().collect();
        for (k, vn) in vlist.into_iter().enumerate() {
            if k % 256 == 0 && crate::decompile_drive::deadline_passed_in("rendering C") {
                break;
            }
            let high = match fd.vbank().get(vn).and_then(|v| v.get_high()) {
                Some(h) => h,
                None => continue,
            };
            if seen.contains(&high) {
                continue;
            }
            let name = match fd.high_bank().get(high).and_then(|h| h.kuna_name()) {
                Some(n) => n.to_string(),
                None => continue,
            };
            seen.insert(high);
            // (kuna stackguard fold) A TLS base printed as its register is not declared.
            if self.tls_folds.contains(&high) {
                continue;
            }
            // (kuna storesink) A select printed as stores in its arms is no longer read.
            if self.store_sinks.iter().any(|sink| sink.high == high) || self.for_dead_temps.contains(&high) {
                continue;
            }
            // (kuna `carmelc`) A part of a value that a call computes is not set.
            if self.tasking_idioms.leaves_unused(high) {
                continue;
            }
            // A `&symbol` reference's offset is a CONSTANT operand of the PTRSUB
            // markup, not a scope Symbol.  When a constant-only reference high
            // SHADOWS a real local that is already declared from its own storage —
            // i.e. there is a whole-symbol sibling (`kuna_symbol_offset == -1`) with
            // the same name — the constant reference must NOT be declared a second
            // time (C++ `emitScopeVarDecls` walks the ScopeLocal Symbols once
            // (printc.cc:2667); the `&val` reference renders inline via the PTRSUB
            // markup).  Skipping it removes the spurious `int8 val;` shadow of the
            // real `int4 val` stack local.  The whole-sibling guard is load-bearing:
            // a constant-only reference with NO real sibling (the stack array `c` in
            // passPtrToArray, materialized only through `&c`) IS the symbol's sole
            // declaration and must still print.
            let all_constant = fd
                .high_bank()
                .get(high)
                .map(|h| {
                    let n = h.num_instances();
                    n > 0
                        && (0..n).all(|i| {
                            fd.vbank()
                                .get(h.get_instance(i))
                                .map(|v| v.is_constant())
                                .unwrap_or(false)
                        })
                })
                .unwrap_or(false);
            // A real local with the same name exists when another HighVariable
            // carries that name and has at least one NON-constant (storage)
            // instance — the stack/register varnodes the printer declares from.
            let has_storage_sibling = all_constant
                && same_named(fd, named.get(&name)).any(|(id, h)| {
                    id != high
                        && h.kuna_name() == Some(name.as_str())
                        && (0..h.num_instances()).any(|i| {
                            fd.vbank()
                                .get(h.get_instance(i))
                                .map(|v| !v.is_constant())
                                .unwrap_or(false)
                        })
                });
            if has_storage_sibling {
                if let Some(owner) = reference_owner(fd, named.get(&name), high, &name) {
                    self.local_name_aliases.insert(high, owner);
                }
                continue;
            }
            // C++ `emitLocalVarDecls` -> `emitScopeVarDecls(fd->getScopeLocal(),
            // no_category)` walks the LOCAL scope only (printc.cc:2336/2667).  A
            // global-mapped Symbol (`glob1`, `globalfree`, `myarray`) lives in the
            // GLOBAL scope, so it is never declared in a function body — it is named
            // in the body's statements but carries no local declaration.  Two global
            // discriminators, both faithful to "not in `fd->getScopeLocal()`":
            //   * `Varnode::isPersist` — a persistent global RAM store/load high
            //     (`glob1 = 0`), whose member varnodes are flagged persist; and
            //   * `HighVariable::kuna_global` — a `&symbol` reference whose
            //     `linkSpacebaseSymbol` resolved through the GLOBAL scope
            //     (`sb->getMap()` == the global scope for a ram spacebase, e.g.
            //     `myarray` materialized as a const base address).  A *local*-frame
            //     spacebase reference (`&a`, `&myval.b`, `&c` in passPtrToArray) is
            //     NOT flagged, so its stack-symbol decl still prints.
            if high_is_global(fd, high) {
                continue;
            }
            if self.prints_words()
                && param_names.contains(name.as_str())
                && crate::p9_emit::kuna_widedouble::is_guard_input(fd, high)
            {
                guards.push((high, name));
                continue;
            }
            // STUB A — C++ `emitScopeVarDecls`: `if (entry->isPiece()) continue;`
            // (printc.cc:2688) plus the multi-entry `getFirstWholeMap() != entry`
            // skip (printc.cc:2697).  A register-returned struct is split into
            // per-field proto-partial pieces (`RulePieceStructure`); each piece's
            // HighVariable is bound to the ROOT's name + the ROOT's whole-struct type
            // + its own in-symbol byte offset (`bind_proto_partial_piece`,
            // coreaction_cleanup.rs).  C++ shares ONE declaration for the whole
            // Symbol (the `getFirstWholeMap()` entry, type `foo`); the pieces are
            // partial entries and emit none.
            //
            // The kuna stand-in for "this entry is a piece of a multi-entry Symbol
            // whose first-whole-map is a different entry": the piece carries a
            // composite `kuna_symbol_type` (the root's struct/array/union whole type,
            // which a scalar field varnode never has on its own) AND a sibling ROOT
            // high exists — same shared name, `kuna_symbol_offset == -1` (the whole
            // keeps the `-1` default; pieces carry `>= 0`).  The sibling root IS the
            // `getFirstWholeMap()` entry and declares the shared `foo v1;` from its
            // own whole-struct varnode type.  A referenced *whole* local (`&a`,
            // `&myval.b` in passPtrToArray) carries a composite `kuna_symbol_type`
            // too but has NO `-1` sibling of the same name, so it stays declarable.
            let is_proto_partial_piece = fd.high_bank().get(high).is_some_and(|h| {
                let composite = h.kuna_symbol_type().is_some_and(|t| {
                    use crate::dtype::type_metatype::*;
                    matches!(t.get_metatype(), TYPE_STRUCT | TYPE_ARRAY | TYPE_UNION)
                });
                composite
                    && h.kuna_symbol_offset() >= 0
                    && high_name_has_whole_sibling(fd, named.get(&name), high, &name)
            });
            if is_proto_partial_piece {
                if let Some(root) = owner_in_group(fd, named.get(&name), high, &name, |_, h| h.kuna_symbol_offset() == -1) {
                    self.local_name_aliases.insert(high, root);
                }
                continue;
            }
            // STUB A (scalar analogue) — C++ `emitScopeVarDecls` walks the ScopeLocal
            // *Symbol* table ONCE per Symbol (printc.cc:2667/2696), so a tied SCALAR
            // local read at several widths (the int8 `local` of LOSS-245, accessed as
            // int4/int2 sub-fields that `mergeAddrTied`/`groupWith` grouped) yields ONE
            // declaration (`int8 local;`) — not one per partial high.  The kuna printer
            // walks HighVariables, so each partial cover of the one scalar Symbol shows
            // up as its own would-be decl.  Skip a high that is a STRICT PARTIAL of a
            // scalar mapped Symbol (its storage rep is narrower than the whole Symbol
            // type, or it is offset into the symbol) when a WHOLE-cover sibling of the
            // same name exists (an instance-0 storage rep of exactly the symbol type's
            // size at offset 0) — that sibling is the C++ `getFirstWholeMap()` entry and
            // emits the single declaration.  Composites are handled above; this targets
            // the scalar tied-local case only and is inert when no whole sibling exists
            // (the partial then remains the symbol's sole declaration, e.g. a lone
            // mapped sub-access).
            let is_scalar_partial_piece = fd.high_bank().get(high).is_some_and(|h| {
                let scalar_sym = h.kuna_symbol_type().is_some_and(|t| {
                    use crate::dtype::type_metatype::*;
                    !matches!(t.get_metatype(), TYPE_STRUCT | TYPE_ARRAY | TYPE_UNION)
                });
                if !scalar_sym {
                    return false;
                }
                let sym_size = h.kuna_symbol_type().map(|t| t.get_size()).unwrap_or(0);
                let rep_size = if h.num_instances() > 0 {
                    fd.vbank().get(h.get_instance(0)).map(|v| v.get_size()).unwrap_or(0)
                } else {
                    0
                };
                // A strict partial: offset into the symbol, or narrower than the whole.
                let is_strict_partial = h.kuna_symbol_offset() > 0 || rep_size < sym_size;
                is_strict_partial && high_name_has_scalar_whole_sibling(fd, named.get(&name), high, &name)
            });
            if is_scalar_partial_piece {
                if let Some(whole) = owner_in_group(fd, named.get(&name), high, &name, is_scalar_whole) {
                    self.local_name_aliases.insert(high, whole);
                }
                continue;
            }
            // C++ `emitLocalVarDecls` -> `emitScopeVarDecls(scope, no_category)`:
            // only `no_category` Symbols are declared in the body.  A high bound to
            // a `function_parameter` Symbol renders in the signature, never as a body
            // local — skip it. Prefer the linked Symbol's own category; storage
            // containment is a fallback only for highs without a linked Symbol.
            let scope = fd.get_scope_local();
            let is_param = scope
                .map(|lm| {
                    let h = fd.high_bank().get(high);
                    if let Some(sym) = h.and_then(|h| h.kuna_link_symbol()) {
                        return lm.symbol_category(sym)
                            == crate::database::symbol_category::FUNCTION_PARAMETER;
                    }
                    let n = h.map(|h| h.num_instances()).unwrap_or(0);
                    if h.is_some_and(|h| {
                            h.kuna_link_symbol().is_some_and(|symbol| {
                                lm.symbol_category(symbol)
                                    == crate::database::symbol_category::FUNCTION_PARAMETER
                            }) && (0..n).any(|index| {
                                fd.vbank().get(h.get_instance(index))
                                    .is_some_and(|value| value.is_input())
                            })
                        })
                    {
                        return true;
                    }
                    // A high is a parameter (declared in the signature, not the body)
                    // only when a `function_parameter` Symbol *contains* a member's
                    // whole storage — the C++ `emitScopeVarDecls(no_category)` walks
                    // Symbols by their own category, not by storage overlap.  Using a
                    // containing query (not bare overlap) is load-bearing: a wider
                    // local merged onto a register that also holds a narrower
                    // parameter (a `float8` cast result on `XMM0`, which also carries
                    // the `float4` arg) overlaps the parameter entry but is its own
                    // `no_category` local (the C++ `handleSymbolConflict` conflict
                    // spawns a fresh Symbol), so it must still be declared.
                    (0..n).any(|i| {
                        let m = h.unwrap().get_instance(i);
                        fd.vbank()
                            .get(m)
                            .map(|v| (v.get_addr().clone(), v.get_size()))
                            .and_then(|(addr, size)| lm.containing_category_for_varnode(&addr, size))
                            == Some(crate::database::symbol_category::FUNCTION_PARAMETER)
                    })
                })
                .unwrap_or(false);
            // Only skip as a signature parameter when the high is ALSO named as one of
            // the prototype's parameters (see `param_names` above): the storage test
            // alone false-positives on a local overlapping a param register, which would
            // then be emitted UNDECLARED (invalid C).
            if is_param && param_names.contains(name.as_str()) {
                continue;
            }
            // (kuna paramrefdecl) The Symbol-identity half of the same C++
            // predicate: an `&parameter` reference high has only the PTRSUB offset
            // CONSTANT as storage, so the containment test above cannot see that it
            // IS the parameter -- and declaring it re-declares the signature
            // parameter under its own name (invalid C).  See
            // `crate::kuna_paramrefdecl`.  The `param_names` guard is the same one
            // the storage arm carries: it only ever makes the skip stricter.
            if param_names.contains(name.as_str())
                && crate::kuna_paramrefdecl::references_parameter_symbol(fd, high)
            {
                continue;
            }
            decls.push((high, name));
        }
        // (kuna `signedness`) A rounded declaration is only written for a high
        // that owns its declaration line.  Every collapse below pairs two
        // candidates that render the same NAME, so restricting the plan to
        // sole-named candidates keeps a flip from moving a collapse key or
        // re-signing a line a non-flipped sibling reads through.
        self.sign_plan
            .retain_sole_named(decls.iter().map(|(h, n)| (*h, n.as_str())));
        // C++ `emitScopeVarDecls` walks the ScopeLocal *Symbol* table and emits
        // exactly one declaration per multi-entry Symbol (the `getFirstWholeMap()`
        // entry; printc.cc:2696).  The kuna printer instead walks HighVariables and
        // dedups by high id, so a single mapped composite Symbol that is
        // represented by several `&symbol`-reference highs (each a piece of the
        // array/struct, all constant-only PTRSUB operands) is declared once per
        // high — a spurious repeat like `int2 arr [32]; int2 arr [32];`.
        //
        // Collapse to one declaration per Symbol: two declared highs are the same
        // Symbol when they share a name AND the same *composite* mapped type by Rc
        // identity.  The type factory interns array/struct/union types, so one
        // mapped Symbol's pieces all carry the identical `kuna_symbol_type` Rc;
        // distinct same-shaped locals are disambiguated by their (unique) names.
        // Restricting to composites is load-bearing: primitive types are shared by
        // every scalar local of that type, so `(name, int4-Rc)` would not identify
        // a single Symbol — scalars keep the per-high behavior.
        {
            let mut seen_sym: std::collections::BTreeMap<(String, usize), crate::context::HighVariableId> =
                std::collections::BTreeMap::new();
            let mut collapsed = Vec::new();
            decls.retain(|(high, name)| {
                let composite_rc = fd.high_bank().get(*high).and_then(|h| {
                    let t = h.kuna_symbol_type()?;
                    use crate::dtype::type_metatype::*;
                    matches!(t.get_metatype(), TYPE_ARRAY | TYPE_STRUCT | TYPE_UNION)
                        .then(|| std::rc::Rc::as_ptr(t) as usize)
                });
                let Some(rc) = composite_rc else {
                    return true;
                };
                match seen_sym.entry((name.clone(), rc)) {
                    std::collections::btree_map::Entry::Occupied(first) => {
                        collapsed.push((*high, *first.get()));
                        false
                    }
                    std::collections::btree_map::Entry::Vacant(slot) => {
                        slot.insert(*high);
                        true
                    }
                }
            });
            self.local_name_aliases.extend(collapsed);
        }
        decls.sort_by(|a, b| a.1.cmp(&b.1));
        if decls.is_empty() && guards.is_empty() {
            return false;
        }
        // (kuna) The scalar analogue of the composite collapse above, keyed on the
        // ScopeLocal *Symbol* rather than on the interned type Rc: several highs of
        // one mapped scalar Symbol yield ONE declaration, as C++ `emitScopeVarDecls`
        // does by construction.  Shares `option dedupvardecls` with the rendered-line
        // collapse it generalises.  Returns the `sym->getType()` override for a
        // surviving declaration whose group disagreed on the type.
        let symbol_decl_type = if arch.dedup_var_decls {
            self.collapse_symbol_decls(fd, arch, &mut decls)
        } else {
            std::collections::HashMap::new()
        };
        // Run the rendered-line collapse before unique spellings make genuinely
        // distinct declarations differ by construction.  It is lossless only
        // within one object: a shared name is not evidence of shared identity.
        if arch.dedup_var_decls {
            let mut dedup = crate::kuna_dedupvardecls::DeclDedup::new();
            let mut collapsed = Vec::new();
            decls.retain(|(high, name)| {
                let (mut decl_type, mut decl_back, mut array_count, comment, _) =
                    self.rendered_local_decl(fd, arch, *high);
                if let Some((t, b, a, _)) = symbol_decl_type.get(high) {
                    decl_type = t.clone();
                    decl_back = b.clone();
                    array_count = a.clone();
                }
                let array_sig = array_count.as_ref().map(|(t, c)| (t.clone(), *c));
                let comment_sig = if arch.name_style_angr {
                    comment.as_ref().map(|(c, _, off)| (c.clone(), *off))
                } else {
                    None
                };
                let identity = crate::kuna_dedupvardecls::DeclIdentity::of(fd, *high);
                let sig = (decl_type, decl_back, name.clone(), array_sig, comment_sig);
                match dedup.earlier(identity, sig, *high) {
                    Some(first) => {
                        collapsed.push((*high, first));
                        false
                    }
                    None => true,
                }
            });
            self.local_name_aliases.extend(collapsed);
        }
        // A VariableGroup can describe AL/AH/AX-style overlap without a mapped
        // ScopeLocal Symbol. After the ordinary Symbol/identity collapses have
        // chosen their survivors, suppress a strict subpiece only when exactly
        // one surviving same-named piece contains every piece in the group. The
        // owner is guaranteed to remain declared, and references alias through it.
        let declared_names: std::collections::HashMap<crate::context::HighVariableId, String> =
            decls.iter().cloned().collect();
        decls.retain(|(high, name)| {
            let owner = fd.high_bank().unique_group_covering_high(*high);
            match owner.filter(|owner| owner != high).and_then(|owner| {
                declared_names
                    .get(&owner)
                    .filter(|owner_name| *owner_name == name)
                    .map(|_| owner)
            }) {
                Some(owner) => {
                    self.local_name_aliases.insert(*high, owner);
                    false
                }
                None => true,
            }
        });
        self.settle_local_name_aliases();
        // If every semantic collapse declined, repeated grouped names are
        // distinct declarations. Their accesses must be relative to their own
        // piece-sized objects; retaining the group's offset/type decoration would
        // produce forms such as `byte_2._1_1_` against a one-byte declaration.
        {
            let mut remaining_name_count = std::collections::HashMap::<&str, usize>::new();
            for (_, name) in &decls {
                *remaining_name_count.entry(name.as_str()).or_default() += 1;
            }
            for (high, name) in &decls {
                if remaining_name_count.get(name.as_str()).copied().unwrap_or(0) > 1
                    && fd.high_bank().high_piece_id(*high).is_some()
                {
                    self.local_name_standalones.insert(*high);
                }
            }
        }
        // One local each: the parameter's name denotes neither.
        self.local_name_standalones.extend(guards.iter().map(|(high, _)| *high));
        decls.append(&mut guards);
        // Existing collapses remove declarations proven to denote one Symbol.
        // Repeated names left here are distinct HighVariables: suffix them in
        // deterministic declaration order, reserving parameters, global/callee
        // identifiers, and every original local spelling. Reserving non-locals is
        // semantic: a generated `value_1` local must not capture an existing
        // `value_1` global or direct call. The override is also read by all body
        // render paths.
        let base_names: std::collections::HashMap<crate::context::HighVariableId, String> =
            decls.iter().cloned().collect();
        {
            let occupied = declaration_occupied_names(fd, param_names);
            let mut names = crate::kuna_dedupvardecls::DeclNameUniquifier::new(
                decls.iter().map(|(_, name)| name.as_str()),
                occupied.iter().map(String::as_str),
            );
            let taken = global_names_taken(fd, arch);
            for (high, name) in &mut decls {
                let unique = names.unique_with(name, &taken);
                if unique != *name {
                    self.local_name_overrides.insert(*high, unique.clone());
                    *name = unique;
                }
            }
        }
        crate::kuna_declorder::order_decls(&mut decls, arch.decl_order, arch.name_style_angr);
        let mut source_comments = self.storage_comments(fd, arch, decls.iter().map(|(high, _)| *high));
        // (kuna `carmelc tasking`) One line for the locals of a type.
        let mut lines = (self.prints_words() && arch.tasking_c).then(super::kuna_wordhelpers::DeclarationLines::default);
        for (high, name) in &decls {
            // C++ `emitVarDecl(sym)` always writes the declared symbol's id
            // (prettyprint.cc:154 `writeUnsignedInteger(ATTRIB_SYMREF, sym->getId())`),
            // and Ghidra's `ClangVariableDecl.decode` does a REQUIRED read of `symref`:
            // an ABSENT attribute aborts the whole markup decode with "Attribute symref
            // is not present", so the Decompiler window shows nothing for any function
            // that declares a local.
            //
            // (kuna, ghidra Phase 4) The id must be the LocalSymbolMap id the
            // `<localdb>` encodes — Java resolves `symref` through that map
            // (`ClangVariableDecl.decode` → `pfactory.getSymbol(symref)`), and
            // right-click rename/retype ON THE DECLARATION LINE resolves the
            // HighSymbol exclusively through it.  Phase 2 wrote the
            // declaration representative's varnode create index here as a
            // stand-in (no symbols existed yet); now that real symbols do, an
            // unresolvable create index would log "Invalid symbol reference"
            // once per declaration per decompile AND leave declaration-token
            // rename/retype dead.  The create index survives only as the
            // fallback for a high the naming pass deliberately left
            // symbol-less.
            //
            // NO `varref`: upstream's `emitVarDecl` pushes an explicitly null
            // Varnode (`pushSymbol(sym,(Varnode *)0,(PcodeOp *)0)`,
            // printc.cc:2629-2640), and the omission is load-bearing —
            // `ClangVariableToken.getHighVariable` returns `inst.getHigh()`
            // from INSIDE its `inst != null` block, so a declaration carrying a
            // varref whose Varnode has no `<high>` yields a NULL HighVariable
            // where the (unconditional) parent-declaration fallback would have
            // supplied the symbol's own.
            let mut markup = MarkupRef::none();
            let decl_rep = decl_rep_varnode(fd, *high);
            let decl_rep_index = decl_rep
                .and_then(|vn| fd.vbank().get(vn))
                .map(|v| v.get_create_index() as uintb);
            // The declaration may be keyed on a GROUP MEMBER high while the
            // name (and therefore the Symbol) resolved on the group's naming
            // high — resolve through the declaration representative's own
            // high as well before falling back.
            markup.symref = fd
                .kuna_high_symbol_wire_id(*high)
                .or_else(|| {
                    decl_rep
                        .and_then(|vn| fd.vbank().get(vn))
                        .and_then(|v| v.get_high())
                        .and_then(|h| fd.kuna_high_symbol_wire_id(h))
                })
                .or(decl_rep_index);
            let (mut decl_type, mut decl_back, mut array_count, comment, mut declared) =
                self.rendered_local_decl(fd, arch, *high);
            let comment = source_comments.remove(high).or(comment);
            // (kuna) The Symbol-keyed collapse arbitrated a type disagreement between
            // the several highs of one Symbol.
            if let Some((t, b, a, ty)) = symbol_decl_type.get(high) {
                decl_type = t.clone();
                decl_back = b.clone();
                array_count = a.clone();
                declared = ty.clone();
            }
            // (kuna `signedness`) A cast on this local may only be dropped as
            // redundant when the rounded type is what actually reached the
            // declaration line - not when a Symbol/array/collapse override took
            // it back.
            if let Some(rounded) = self.sign_plan.decl_type(*high).cloned() {
                let want = type_name_for_decl(&rounded, self.rt_ctx.clone());
                if decl_type == want.0 && decl_back == want.1 && array_count.is_none() {
                    self.sign_plan.record_applied(*high, rounded);
                }
            }
            if array_count.is_none() {
                self.cast_implied.record_local(*high, name, format!("{decl_type}{decl_back}"));
            }
            self.declared_local_index.entry(*high).or_insert(self.declared_locals.len());
            self.declared_locals.push(DeclaredLocal {
                high: *high,
                base: base_names.get(high).cloned().unwrap_or_else(|| name.clone()),
                name: name.clone(),
                decl: match &array_count {
                    Some((_, count)) => format!("{decl_type} [{count}]{decl_back}"),
                    None => format!("{decl_type}{decl_back}"),
                },
                ty: declared,
            });
            self.pointer_decls.record(name, &decl_type, &decl_back, array_count.is_some());
            if let Some(lines) = lines.as_mut().filter(|_| array_count.is_none() && decl_back.is_empty()) {
                lines.add(&decl_type, name, markup);
                continue;
            }
            self.emit.tag_line();
            let id = self.emit.begin_var_decl(&markup);
            match self.lang().forms.decl {
                crate::kuna_lang::DeclForm::CTypeThenName => {
                    self.emit.tag_type(&decl_type, SyntaxHighlight::TypeColor, &markup);
                    // C++ `ptr_expr` glues the `*` directly to the identifier (no
                    // space); every other base type gets the single
                    // `type_expr_space`.  A pointer declarator front already ends
                    // in `*`, so suppress the separator.
                    if !decl_type.ends_with('*') {
                        self.emit.spaces(1, 0);
                    }
                    self.emit.tag_variable(name, SyntaxHighlight::VarColor, &markup);
                    if let Some((_, count)) = &array_count {
                        // ` [count]` (C++ `emitArrayDecl`: a space then the
                        // bracketed count).
                        self.emit.spaces(1, 0);
                        self.emit.print("[", SyntaxHighlight::NoColor);
                        self.emit.print(&format!("{count}"), SyntaxHighlight::ConstColor);
                        self.emit.print("]", SyntaxHighlight::NoColor);
                    }
                    if !decl_back.is_empty() {
                        self.emit.print(&decl_back, SyntaxHighlight::NoColor);
                    }
                }
                crate::kuna_lang::DeclForm::RustLetColon => {
                    let count = array_count.as_ref().map(|(_, c)| *c);
                    self.emit_var_decl_rust(name, &decl_type, count, &markup);
                }
                crate::kuna_lang::DeclForm::GoVar => {
                    self.emit_var_decl_go(name, &decl_type, array_count.as_ref().map(|(_, c)| *c), &markup);
                }
            }
            self.emit.end_var_decl(id);
            self.emit.print(self.lang().kw_semicolon, SyntaxHighlight::NoColor);
            if arch.name_style_angr && !self.options.compact_c.drops_notes() {
                if let Some((ctext, spc, off)) = comment {
                    self.emit.spaces(1, 0);
                    self.emit.tag_comment(&format!("// {ctext}"), SyntaxHighlight::CommentColor, &spc, off);
                }
            }
        }
        if let Some(lines) = &lines {
            self.emit_declaration_lines(lines);
        }
        // Blank separating line before the body (C++ emits a tag_line after the
        // last decl; the body's first statement then starts on its own line).
        self.emit.tag_line();
        true
    }

    /// The storage comment of each declaration, over the declared high and the
    /// highs declared through it.
    fn storage_comments(
        &self,
        fd: &Funcdata,
        arch: &Architecture,
        declared: impl Iterator<Item = crate::context::HighVariableId>,
    ) -> std::collections::HashMap<crate::context::HighVariableId, crate::kuna_varsources::StorageComment> {
        use crate::kuna_varsources::{combine_comments, high_comment};
        if !arch.name_style_angr {
            return Default::default();
        }
        let mut through = self.declared_through();
        declared
            .filter_map(|high| {
                let mut highs = vec![high];
                highs.extend(through.remove(&high).unwrap_or_default());
                let comment = match self.options.var_homes {
                    crate::kuna_varhomes::VarHomes::Primary => crate::kuna_varhomes::home_comment(fd, arch, &highs),
                    crate::kuna_varhomes::VarHomes::All if highs.len() == 1 => high_comment(fd, arch, high),
                    crate::kuna_varhomes::VarHomes::All => {
                        combine_comments(highs.iter().filter_map(|&high| high_comment(fd, arch, high)))
                    }
                };
                comment.map(|comment| (high, comment))
            })
            .collect()
    }

    /// Point every declared-through high at the end of its owner chain, so a body
    /// reference reads the spelling of the declaration that finally survived.  An
    /// owner is a declared high or a whole the walk declares through, never a high
    /// that points back, so a chain cannot revisit a high; if one ever did, its
    /// highs keep their own names rather than borrowing an unrelated one.
    fn settle_local_name_aliases(&mut self) {
        let aliases = &self.local_name_aliases;
        let settled: Vec<(crate::context::HighVariableId, Option<crate::context::HighVariableId>)> =
            aliases
                .keys()
                .map(|&start| {
                    let mut visited = std::collections::BTreeSet::from([start]);
                    let mut owner = aliases[&start];
                    while let Some(&next) = aliases.get(&owner) {
                        if !visited.insert(owner) {
                            return (start, None);
                        }
                        owner = next;
                    }
                    (start, Some(owner))
                })
                .collect();
        for (start, owner) in settled {
            match owner {
                Some(owner) => {
                    self.local_name_aliases.insert(start, owner);
                }
                None => {
                    debug_assert!(false, "declaration owner chain revisits {start:?}");
                    self.local_name_aliases.remove(&start);
                }
            }
        }
    }

    /// (kuna) The locals the last printed document declared.
    pub fn declared_locals(&self) -> &[DeclaredLocal] {
        &self.declared_locals
    }

    /// (kuna) The entry of the function the last printed document is of.
    pub fn declared_entry(&self) -> Option<&Address> {
        self.declared_entry.as_ref()
    }

    /// (kuna) A printer of its own that has printed `fd` with `arch`'s
    /// options, so [`declared_locals`](Self::declared_locals) and
    /// [`declared_local`](Self::declared_local) say what a print of `fd` names
    /// each local while `arch`'s printer keeps its state.
    pub fn declarations_of(arch: &Architecture, fd: &Funcdata) -> PrintC {
        Self::document_of(arch, fd).0
    }

    /// (kuna) The printer of [`declarations_of`](Self::declarations_of), with what it printed.
    pub fn document_of(arch: &Architecture, fd: &Funcdata) -> (PrintC, String) {
        let mut print = PrintC::new();
        print.set_name(&arch.print().name);
        print.options = arch.print().options;
        let text = print.doc_function_full(fd, arch);
        (print, text)
    }

    /// (kuna) The highs of the last printed document that read through another
    /// high's declaration, keyed by the declared high (which is not repeated).
    pub fn declared_through(
        &self,
    ) -> std::collections::BTreeMap<crate::context::HighVariableId, Vec<crate::context::HighVariableId>> {
        let mut out: std::collections::BTreeMap<_, Vec<_>> = std::collections::BTreeMap::new();
        for (&high, &owner) in &self.local_name_aliases {
            out.entry(owner).or_default().push(high);
        }
        for highs in out.values_mut() {
            highs.sort();
        }
        out
    }

    /// (kuna) The declaration `high` reads through in the last printed document:
    /// its own, or the one it was collapsed into.
    pub fn declared_local(&self, high: crate::context::HighVariableId) -> Option<&DeclaredLocal> {
        let owner = self.local_name_aliases.get(&high).copied().unwrap_or(high);
        self.declared_local_index.get(&owner).and_then(|&i| self.declared_locals.get(i))
    }

    /// Resolve the emitted spelling of a named HighVariable in this function.
    pub(super) fn emitted_high_name(
        &self,
        fd: &Funcdata,
        high: crate::context::HighVariableId,
    ) -> Option<String> {
        let high = self.local_name_aliases.get(&high).copied().unwrap_or(high);
        self.local_name_overrides
            .get(&high)
            .cloned()
            .or_else(|| fd.high_bank().get(high)?.kuna_name().map(str::to_string))
    }

    /// Resolve the emitted name plus the symbol-relative geometry used to render
    /// partial accesses. Independently declared fallback pieces deliberately have
    /// no shared-symbol geometry: their declared identifier denotes the piece.
    pub(crate) fn emitted_high_symbol(
        &self,
        fd: &Funcdata,
        high: crate::context::HighVariableId,
    ) -> Option<(String, int4, Option<std::rc::Rc<crate::dtype::Datatype>>)> {
        let name = self.emitted_high_name(fd, high)?;
        if self.local_name_standalones.contains(&high) {
            return Some((name, -1, None));
        }
        let h = fd.high_bank().get(high)?;
        Some((name, h.kuna_symbol_offset(), h.kuna_symbol_type().cloned()))
    }

    /// (kuna) The fully-rendered declaration of one local high: the final declarator
    /// type, the declarator suffix that follows the name (`)[16]` for a pointer to
    /// an array, else empty), the `[count]` array adornment (when the mapped Symbol
    /// — or the declaration representative itself — is an array), the storage
    /// comment, and the datatype the declarator spells (the array itself for an
    /// array declaration).
    ///
    /// Shared by [`Self::collapse_symbol_decls`] and the emit loop so the collapse
    /// compares exactly the bytes the emit loop would write.
    fn rendered_local_decl(
        &self,
        fd: &Funcdata,
        arch: &Architecture,
        high: crate::context::HighVariableId,
    ) -> (
        String,
        String,
        Option<(String, int4)>,
        Option<(String, std::rc::Rc<kuna_base::space::AddrSpace>, u64)>,
        Option<std::rc::Rc<crate::dtype::Datatype>>,
    ) {
        // Type: the high's recovered type name (W8-unknown -> `undefined<N>`).
        let ((mut type_name, comment), mut declared) =
            self.local_decl_type_and_comment(fd, arch, high);
        let rt = self.rt_ctx.clone(); // (kuna) realtypes ctx for the composite/array relabel
        if let Some(object) = crate::kuna_addressdecl::object_type(fd, high) {
            type_name = type_name_for_decl(&object, rt.clone());
            declared = Some(object);
        }

        let locked = crate::kuna_resizedlocal::declared_type(fd, high)
            .or_else(|| locked_scalar_local_type(fd, high));
        if let Some(locked) = locked {
            type_name = type_name_for_decl(&locked, rt.clone());
            declared = Some(locked);
        }

        // C++ `emitVarDecl` declares the whole *Symbol*'s type (printc.cc:1719
        // `sym->getType()`), not the partial member Varnode's type.  When the
        // high is a non-array partial cover of a composite Symbol (a struct/
        // union member, `kuna_symbol_offset() >= 0`), the local storage
        // representative carries only the truncated member type (e.g. the
        // 1-byte `flagfield` read => `undefined1`); declare the composite Symbol
        // type (`enumstruct`) so the member access `v1.flagfield` has a base of
        // the right type.  (The array case is handled by `array_count` below, so
        // it is excluded here.)
        if let Some(st) = fd.high_bank().get(high).and_then(|h| {
            if h.kuna_symbol_offset() >= 0 {
                h.kuna_symbol_type()
            } else {
                None
            }
        }) {
            let mt = st.get_metatype();
            if mt == crate::dtype::type_metatype::TYPE_STRUCT
                || mt == crate::dtype::type_metatype::TYPE_UNION
            {
                type_name = type_name_for_decl(st, rt.clone());
                declared = Some(std::rc::Rc::clone(st));
            }
        }
        // Array member: if the mapped Symbol is an array, declare the base
        // type and an `[count]` adornment after the name (C++ `emitVarDecl`'s
        // array branch).
        let array_decl = fd
            .high_bank()
            .get(high)
            .and_then(|h| {
                let st = h.kuna_symbol_type()?;
                array_decl_parts(st, rt.clone()).map(|parts| (parts, std::rc::Rc::clone(st)))
            })
            // No mapped-Symbol array: fall back to the declaration representative's
            // own data-type.  An anonymous `undefined1 [N]` array (an oversize
            // unknown - e.g. a 32-byte YMM FMA accumulator, GH-9184 - that
            // `getBase` widened past `max_basetype_size`) lives on the Varnode
            // itself, never a Symbol; declare it `<base> name [N]` instead of
            // flattening it to a scalar `undefined<N>`.
            .or_else(|| {
                // A partial array member cannot replace the whole record that
                // supplies the base for this variable's member accesses.
                if declared.as_ref().is_some_and(|ty| matches!(
                    ty.get_metatype(),
                    crate::dtype::type_metatype::TYPE_STRUCT
                        | crate::dtype::type_metatype::TYPE_UNION
                )) {
                    return None;
                }
                let v = decl_rep_varnode(fd, high).and_then(|vn| fd.vbank().get(vn))?;
                array_decl_parts(v.get_type(), rt.clone()).map(|parts| (parts, std::rc::Rc::clone(v.get_type())))
            });
        let ((decl_type, decl_back), array_count) = match array_decl {
            Some((((front, back), count), array)) => {
                declared = Some(array);
                ((front.clone(), back), Some((front, count)))
            }
            None => (type_name, None),
        };
        if self.options.partial_access && self.out_lang == crate::kuna_lang::OutLang::C
            && arch.types().get_size_of_pointer() == 8
            && crate::kuna_widelocal::scalar_bits(fd, high)
        {
            return ("unsigned __int128".into(), String::new(), None, comment, None);
        }
        (decl_type, decl_back, array_count, comment, declared)
    }

    /// (kuna) Collapse the declarations of the several HighVariables that share one
    /// ScopeLocal **Symbol** into a single declaration, and report the type the
    /// survivor should carry.
    ///
    /// C++ `PrintC::emitScopeVarDecls` walks the Symbol table (printc.cc:2667/2696),
    /// so one Symbol is one declaration by construction; the kuna printer walks
    /// HighVariables, so a stack slot whose live ranges did not merge is declared once
    /// per high — the same identifier declared twice with two recovered types, which
    /// is invalid C.  Two declarations are the same Symbol when the storage of their
    /// declaration representatives resolves to the same containing ScopeLocal Symbol
    /// **and** they render the same identifier; requiring the name to match keeps the
    /// collapse from ever removing the sole declaration of a referenced name (the
    /// undeclared-variable failure mode of the `declmerge` gate).
    ///
    /// The survivor is the first in emission order.  A group that already agreed on a
    /// rendered type keeps it — the highs recovered it, which is sharper information
    /// than the (usually `undefined<N>`) Symbol type.  A group that did NOT agree is
    /// arbitrated by the returned type override: the Symbol's own type, the direct
    /// analogue of C++ `emitVarDecl`'s `sym->getType()` (printc.cc:1719), unless that
    /// type is **narrower** than the widest storage the group covers, in which case
    /// the widest member's rendering wins.  kuna's `ScopeLocal` ranges can be narrower
    /// than the accesses that reach them (upstream `restructure` would have grown the
    /// Symbol), and a declaration smaller than the object the body writes through is a
    /// fresh correctness bug, not a faithful one.
    fn collapse_symbol_decls(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        decls: &mut Vec<(crate::context::HighVariableId, String)>,
    ) -> std::collections::HashMap<crate::context::HighVariableId, DeclTypeOverride> {
        let mut overrides: std::collections::HashMap<
            crate::context::HighVariableId,
            DeclTypeOverride,
        > = std::collections::HashMap::new();
        let scope = match fd.get_scope_local() {
            Some(s) => s,
            None => return overrides,
        };
        // A collapse needs two declarations of one identifier, so nothing outside a
        // repeated name can move.  `decls` is sorted by name, so the repeats are
        // adjacent; when there are none (the overwhelming majority of functions) the
        // Symbol lookups below are skipped entirely.
        let repeated: std::collections::HashSet<&str> = decls
            .windows(2)
            .filter(|w| w[0].1 == w[1].1)
            .map(|w| w[0].1.as_str())
            .collect();
        if repeated.is_empty() {
            return overrides;
        }
        // The Symbol identity of each repeated-name declaration, plus the Symbol's own
        // type.  A high with no containing Symbol (a register/unique temp that never
        // reached the local scope) keeps the per-high behavior.
        let keys: Vec<Option<(crate::database::SymbolId, Option<std::rc::Rc<crate::dtype::Datatype>>)>> =
            decls
                .iter()
                .map(|(high, name)| {
                    if !repeated.contains(name.as_str()) {
                        return None;
                    }
                    let v = decl_rep_varnode(fd, *high).and_then(|vn| fd.vbank().get(vn))?;
                    scope.containing_symbol_for_storage(v.get_addr())
                })
                .collect();
        let mut groups: std::collections::HashMap<(crate::database::SymbolId, String), Vec<usize>> =
            std::collections::HashMap::new();
        for (i, key) in keys.iter().enumerate() {
            if let Some((sym, _)) = key {
                groups.entry((*sym, decls[i].1.clone())).or_default().push(i);
            }
        }
        let mut dropped: std::collections::HashSet<usize> = std::collections::HashSet::new();
        for idxs in groups.values() {
            if idxs.len() < 2 {
                continue;
            }
            let keep = idxs[0];
            for &i in &idxs[1..] {
                dropped.insert(i);
                self.local_name_aliases.insert(decls[i].0, decls[keep].0);
            }
            let (rendered, rendered_types): (Vec<_>, Vec<_>) = idxs
                .iter()
                .map(|&i| {
                    let (t, b, a, _, ty) = self.rendered_local_decl(fd, arch, decls[i].0);
                    ((t, b, a), ty)
                })
                .unzip();
            if rendered.iter().all(|r| *r == rendered[0]) {
                continue;
            }
            // The group disagrees about the slot's type.  The widest storage any
            // member covers is the floor: the declared object must hold every access
            // the body renders through this name.
            let widths: Vec<int4> = idxs
                .iter()
                .map(|&i| {
                    decl_rep_varnode(fd, decls[i].0)
                        .and_then(|vn| fd.vbank().get(vn))
                        .map(|v| v.get_size())
                        .unwrap_or(0)
                })
                .collect();
            let wmax = widths.iter().copied().max().unwrap_or(0);
            // C++ declares the Symbol's own type.  A composite Symbol is already
            // collapsed by the type-Rc retain and declares through the array/struct
            // branches, so only a wide-enough scalar Symbol type arbitrates here.
            let symbol_type = keys[keep].as_ref().and_then(|(_, t)| t.as_ref()).filter(|st| {
                use crate::dtype::type_metatype::*;
                !matches!(st.get_metatype(), TYPE_ARRAY | TYPE_STRUCT | TYPE_UNION)
                    && st.get_size() >= wmax
            });
            match symbol_type {
                Some(st) => {
                    let (front, back) = type_name_for_decl(st, self.rt_ctx.clone());
                    overrides.insert(decls[keep].0, (front, back, None, Some(std::rc::Rc::clone(st))));
                }
                // No usable Symbol type: declare the widest member's own rendering.
                None => {
                    let pos = widths.iter().position(|&w| w == wmax).unwrap_or(0);
                    if rendered[pos] != rendered[0] {
                        let (t, b, a) = rendered[pos].clone();
                        overrides.insert(decls[keep].0, (t, b, a, rendered_types[pos].clone()));
                    }
                }
            }
        }
        if !dropped.is_empty() {
            let mut i = 0;
            decls.retain(|_| {
                let keep = !dropped.contains(&i);
                i += 1;
                keep
            });
        }
        overrides
    }

    /// The declaration type and original storage key used by declaration collapse,
    /// and the datatype that type spells.
    fn local_decl_type_and_comment(
        &self,
        fd: &Funcdata,
        arch: &Architecture,
        high: crate::context::HighVariableId,
    ) -> (
        ((String, String), Option<(String, std::rc::Rc<kuna_base::space::AddrSpace>, u64)>),
        Option<std::rc::Rc<crate::dtype::Datatype>>,
    ) {
        if fd.high_bank().get(high).is_none() {
            return ((("undefined1".to_string(), String::new()), None), None);
        }
        let rep = decl_rep_varnode(fd, high);
        // (kuna declhightype) The declared type is the merged high's own -- the
        // one `ActionSetCasts` checked every use in the body against -- not
        // whichever member happens to be address-tied or first.  See
        // `crate::kuna_declhightype`.
        let type_rep = crate::kuna_declhightype::type_representative(fd, high)
            .filter(|_| crate::kuna_declhightype::declares_from_high(fd, high));
        match rep.and_then(|vn| fd.vbank().get(vn)) {
            Some(v) => {
                let decl_ty = type_rep
                    .and_then(|vn| fd.vbank().get(vn))
                    .map(|tv| tv.get_type())
                    .unwrap_or_else(|| v.get_type());
                // (kuna `signedness`) The rounded declaration, when the operation
                // set decided one for this high.
                let decl_ty = self.sign_plan.decl_type(high).unwrap_or(decl_ty);
                let tn = type_name_for_decl(decl_ty, self.rt_ctx.clone());
                let comment = crate::kuna_varsources::representative_comment(fd, arch, high, v);
                ((tn, comment), Some(std::rc::Rc::clone(decl_ty)))
            }
            None => ((("undefined1".to_string(), String::new()), None), None),
        }
    }

    /// Emit the structured function body into the open brace (C++
    /// `emitLocalVarDecls(fd)` + `emitBlockGraph(&fd->getStructure())`,
    /// printc.cc:2805-2809).  Local var decls need the Symbol table (the merge/
    /// naming layer); the structured block graph walk is driven here.
    pub fn emit_function_body(&mut self, fd: &Funcdata, arch: &Architecture) {
        let sroot = match fd.sblocks_ref().root {
            Some(r) => r,
            None => return,
        };
        // Drop any pending-brace fire log from a previous function so the
        // per-registration `pend_fired` record cannot accumulate across a
        // load-once/decompile-many run (generations are globally unique, so this
        // is purely to bound memory, not for correctness).
        self.emit.reset_pending_fired();
        self.void_tail_return = if arch.voidtailreturn {
            elidable_void_tail_return(fd)
        } else {
            None
        };
        self.void_tail_default = if arch.voidtailreturn {
            crate::p9_emit::kuna_voidtailswitch::elidable_tail_default(fd, self.void_tail_return)
        } else {
            None
        };
        let c_switch = matches!(self.lang().forms.switch, crate::kuna_lang::SwitchForm::CSwitch);
        self.switch_plans = if arch.switchmerge && c_switch {
            let facts = crate::p8_structure::kuna_switchmerge::PrintFacts {
                prints_nothing: &|head| self.header_prints_nothing(fd, head),
                labels: &|sw| self.switch_label_set(fd, arch, sw),
                arm_labels: &|sw, index| {
                    let case = &fd.sblocks_ref().block(sw).switch_caseblocks()[index];
                    self.switch_case_labels(fd, arch, sw, case).into_iter().map(|l| l.0).collect()
                },
                block_prints_nothing: &|bb| self.ops_print_nothing(fd, bb),
            };
            crate::p8_structure::kuna_switchmerge::switch_plans(fd, sroot, &facts)
        } else {
            Default::default()
        };
        self.goto_rewrites = if arch.goto_next && c_switch {
            crate::p8_structure::kuna_gotonext::goto_rewrites(
                fd.sblocks_ref(),
                sroot,
                arch.recover_loop_break,
                &self.switch_plans,
            )
        } else {
            Default::default()
        };
        let (loop_tests, for_steps) = match self.pending_loop_plans.take() {
            Some(plans) => plans,
            None => self.loop_plans(fd, arch, sroot),
        };
        self.loop_tests = loop_tests;
        self.for_steps = for_steps;
        let skip_base = self.select_skip.len();
        self.select_skip.extend(self.for_steps.values().filter_map(|st| st.init));
        if let Some(&ret) = self.void_tail_return.and_then(|op| self.loop_tests.tail_returns.get(&op)) {
            self.void_tail_return = Some(ret);
        }
        let exits = if arch.voidtailbreak && self.out_lang == crate::kuna_lang::OutLang::C {
            crate::p9_emit::kuna_voidtailloop::void_exits(fd, self.void_tail_return, &self.loop_tests.top)
        } else {
            Default::default()
        };
        self.loop_breaks = exits.breaks;
        self.loop_exit_returns = exits.exits;
        self.assign_label_names(fd, sroot);
        self.emit_block_graph(fd, arch, sroot);
        self.select_skip.truncate(skip_base);
        self.for_steps = Default::default();
        self.loop_tests = Default::default();
        self.void_tail_return = None;
        self.void_tail_default = None;
        self.loop_breaks = Vec::new();
        self.loop_exit_returns = Default::default();
        self.goto_rewrites = Default::default();
        self.switch_plans = Default::default();
        self.label_names.clear();
    }

    /// Give every printed label a distinct name.  Block duplication (return
    /// splitting, tail duplication, const-return peeling) leaves two leaves
    /// with the same entry address, and both can be goto targets.  Labeled
    /// leaves are visited in tree order; the first keeps `label_<addr>`, the
    /// n-th copy becomes `label_<addr>_<n>`, and a goto resolves its target
    /// leaf through the same map.
    fn assign_label_names(&mut self, fd: &Funcdata, sroot: BlockId) {
        use crate::block::BlockType;
        self.label_names.clear();
        let sb = fd.sblocks_ref();
        let mut targets = Vec::new();
        let mut stack = vec![sroot];
        while let Some(b) = stack.pop() {
            let blk = sb.block(b);
            if blk.get_type() == BlockType::Copy {
                if blk.is_unstructured_target() && !self.goto_rewrites.labels.contains(&b) {
                    targets.push(b);
                }
                continue;
            }
            stack.extend(blk.get_list().iter().rev().copied());
        }
        if targets.len() < 2 {
            return;
        }
        let mut seen: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
        for b in targets {
            let base = self.address_label_name(fd, b);
            let n = seen.entry(base.clone()).or_insert(0);
            *n += 1;
            if *n > 1 {
                self.label_names.insert(b, format!("{base}_{n}"));
            }
        }
    }

    /// C++ `PrintC::emitBlockGraph` (printc.cc:2895): emit each component block.
    fn emit_block_graph(&mut self, fd: &Funcdata, arch: &Architecture, graph: BlockId) {
        let scope = (fd.sblocks_ref().block(graph).get_flags() & crate::block::block_flags::f_stack_scope != 0)
            .then(|| self.emit.open_brace_indent("{", EmitBraceStyle::NextLine));
        let list: Vec<BlockId> = fd.sblocks_ref().block(graph).get_list().to_vec();
        for blk in list {
            let id = self.emit.begin_block(0);
            self.emit_block(fd, arch, blk);
            self.emit.end_block(id);
        }
        if let Some(scope) = scope {
            self.emit.close_brace_indent("}", scope);
        }
    }

    /// Dispatch one structured block to its emitter (C++ the virtual
    /// `FlowBlock::emit(PrintLanguage*)` -> `PrintC::emitBlock*`).
    pub(crate) fn emit_block(&mut self, fd: &Funcdata, arch: &Architecture, blk: BlockId) {
        use crate::block::BlockType;
        if self.context.is_set(modifiers::ONLY_BRANCH | modifiers::COMMA_SEPARATE)
            && !crate::kuna_switchcond::renders_branch(fd.sblocks_ref(), blk)
        {
            self.emit_misplaced_condition();
            return;
        }
        match fd.sblocks_ref().block(blk).get_type() {
            BlockType::Copy if self.loop_tests.hidden.contains(&blk) => {} // (kuna looptest)
            BlockType::Copy => self.emit_block_copy(fd, arch, blk),
            BlockType::Basic => self.emit_block_basic(fd, arch, blk),
            BlockType::Ls => self.emit_block_ls(fd, arch, blk),
            BlockType::If => match self.switch_plans.ifs.get(&blk) {
                Some(&sw) => self.emit_block_switch(fd, arch, sw),
                None => self.emit_block_if(fd, arch, blk),
            },
            BlockType::Graph => self.emit_block_graph(fd, arch, blk),
            BlockType::Goto => self.emit_block_goto(fd, arch, blk),
            BlockType::WhileDo => self.emit_block_while_do(fd, arch, blk),
            BlockType::DoWhile => self.emit_block_do_while(fd, arch, blk),
            BlockType::InfLoop => self.emit_block_inf_loop(fd, arch, blk),
            BlockType::Condition => self.emit_block_condition(fd, arch, blk),
            BlockType::Switch => self.emit_block_switch(fd, arch, blk),
            // multigoto: its emitter is the next structuring layer.  Fall through
            // to the component blocks.
            _ => {
                let list: Vec<BlockId> = fd.sblocks_ref().block(blk).get_list().to_vec();
                for c in list {
                    self.emit_block(fd, arch, c);
                }
            }
        }
    }

    /// A condition slot holding a block with no branch to print (see
    /// [`crate::kuna_switchcond`]): its statements already printed, so print a
    /// warning where the condition belongs rather than the statements again.
    fn emit_misplaced_condition(&mut self) {
        let warning = crate::kuna_switchcond::MISPLACED_CONDITION_WARNING;
        let text = format!("/* {warning} */");
        self.emit.print(&text, SyntaxHighlight::CommentColor);
        self.record_warning(crate::kuna_functionwarnings::Warning::new(None, warning), &text);
    }

    /// C++ `PrintC::emitBlockCondition` (printc.cc:2985): emit a `BlockCondition`
    /// (the two short-circuited `&&`/`||` clauses).
    ///
    /// The condition node has no statement body of its own; it is only emitted as
    /// the boolean expression of an enclosing `if`/loop.  In the `no_branch`
    /// state (the "statements before the branch" pass of `emitBlockIf`) only the
    /// first clause's leading statements print.  In the `only_branch`/
    /// `comma_separate` state (the branch-condition pass) the two clauses print
    /// glued by ` && ` / ` || `, each wrapped in parens — matching the C++
    /// `(a && b)` form.
    fn emit_block_condition(&mut self, fd: &Funcdata, arch: &Architecture, blk: BlockId) {
        let b0 = fd.sblocks_ref().block(blk).get_block(0);
        // no_branch: emit only the first clause's leading statements.
        if self.context.is_set(modifiers::NO_BRANCH) {
            let id = self.emit.begin_block(0);
            self.emit_block(fd, arch, b0);
            self.emit.end_block(id);
            return;
        }
        if self.context.is_set(modifiers::ONLY_BRANCH) || self.context.is_set(modifiers::COMMA_SEPARATE)
        {
            let b1 = fd.sblocks_ref().block(blk).get_block(1);
            let opc = fd
                .sblocks_ref()
                .block(blk)
                .get_condition_opcode()
                .unwrap_or(OpCode::CPUI_BOOL_AND);

            if self.out_lang == crate::kuna_lang::OutLang::Go
                && opc == OpCode::CPUI_BOOL_AND
                && crate::p9_emit::kuna_goorderedcompare::redundant_right(fd, arch, b0, b1).is_some()
                && !self.cond_block_emits_statements(fd, b1)
            {
                self.emit_block(fd, arch, b0);
                return;
            }

            // (kuna loopexitcond) A negated condition swaps the operator.
            let and = (opc == OpCode::CPUI_BOOL_AND) != self.negate_condition_ops;
            let tok: &'static crate::printlanguage::OpToken = if and {
                &tokens::BOOLEAN_AND
            } else {
                &tokens::BOOLEAN_OR
            };
            // comma_separate is placed only on the second block, and the && / ||
            // token is emitted as if it were on the RPN stack (C++ builds a
            // ReversePolish with op==0, visited==1, and calls emitOp).
            let id = self.emit.open_paren(crate::printlanguage::OPEN_PAREN, 0);
            self.emit_chain_clauses(fd, arch, blk, tok, false);
            self.emit.close_paren(crate::printlanguage::CLOSE_PAREN, id);
        }
    }

    /// C++ `PrintC::emitBlockCopy` (printc.cc:2908): emit the underlying basic
    /// block (the `BlockCopy.copy` points back into `bblocks`).
    fn emit_block_copy(&mut self, fd: &Funcdata, arch: &Architecture, blk: BlockId) {
        // emitBlockCopy -> emitAnyLabelStatement(bl) (printc.cc:2894): a label line
        // for an unstructured-goto target.  Its `tag_line(0)` fires any pending
        // `else if` brace, forcing `else { label: if ... }` (the `else if`
        // collapse is suppressed when the clause carries a goto label).  Routing
        // through `emit_any_label_statement` skips the label when it was hoisted up
        // to an enclosing loop head (`isLabelBumpUp`).
        self.emit_any_label_statement(fd, blk);
        let as_break = std::mem::replace(&mut self.return_as_break, self.loop_breaks.contains(&blk));
        self.emit_block_copy_ops(fd, arch, blk);
        self.return_as_break = as_break;
    }

    fn emit_block_copy_ops(&mut self, fd: &Funcdata, arch: &Architecture, blk: BlockId) {
        if let Some(under) = fd.sblocks_ref().block(blk).get_copy() {
            // (kuna `boolbranch tree`) A return leaf that is an operand of a
            // folded return prints its value; it has no statement.
            if let Some(ret) = crate::p8_structure::kuna_boolret::value_leaf(fd, blk) {
                if self.context.is_set(modifiers::ONLY_BRANCH) || self.context.is_set(modifiers::COMMA_SEPARATE) {
                    self.emit_return_value(fd, arch, ret);
                }
                return;
            }
            // (kuna tailform) A leaf that prints only its return.
            if let Some(ret) = crate::p8_structure::kuna_tailform::only_return(fd, blk) {
                self.emit.tag_line();
                self.emit_statement(fd, arch, ret);
                self.flush_eol_warnings();
                return;
            }
            let skip = crate::p8_structure::kuna_tailform::skipped_return(fd, blk);
            let saved = std::mem::replace(&mut self.tailform_skip, skip);
            // (kuna tailjoin) The arm's copy of the function tail is not printed.
            let joined = crate::p8_structure::kuna_tailjoin::skipped(fd, blk).unwrap_or_default();
            let skip_base = self.select_skip.len();
            self.select_skip.extend(joined);
            // The copy's `copy` field is a *bblocks* BlockId.
            self.emit_basic_block_ops(fd, arch, under, true);
            self.select_skip.truncate(skip_base);
            self.tailform_skip = saved;
        }
    }

    /// The display name for a goto target / label line (C++ `PrintC::emitLabel`,
    /// printc.cc:3328): the **entry address** of the block's front-leaf basic
    /// block, rendered in kuna's angr style as `label_<addr>`
    /// ([`kuna_label_name`](crate::database::kuna_label_name)).  Falls back to the
    /// reverse-post `LAB_<index>` form only when the block has no resolvable entry
    /// address, keeping a `goto`/target pair always consistent.  A duplicated
    /// leaf takes the suffixed name [`assign_label_names`](PrintC::assign_label_names)
    /// gave it.
    pub(crate) fn block_label_name(&self, fd: &Funcdata, bl: BlockId) -> String {
        if !self.label_names.is_empty() {
            if let Some(name) = fd.sblocks_ref().get_front_leaf(bl).and_then(|f| self.label_names.get(&f)) {
                return name.clone();
            }
        }
        self.address_label_name(fd, bl)
    }

    fn address_label_name(&self, fd: &Funcdata, bl: BlockId) -> String {
        let addr = fd.sblock_entry_addr(bl);
        if addr.is_invalid() {
            let idx = fd.sblocks_ref().block(bl).get_index();
            format!("LAB_{idx:08x}")
        } else if fd.get_arch().kuna_name_style() == crate::database::KunaNameStyle::Ghidra {
            // (kuna, Phase 3) ghidra-mode: the GUI label convention LAB_%08x.
            crate::database::ghidra_label_name(&addr)
        } else {
            crate::database::kuna_label_name(&addr)
        }
    }

    /// C++ `PrintC::emitLabelStatement` (printc.cc:3355), structured-print arm: a
    /// `LABEL:` line for a `t_copy` block that is the target of an unstructured
    /// goto.  The label name is the block's entry-address-based `label_<addr>`
    /// ([`block_label_name`]) so a `goto`/target pair render the same name.
    fn emit_label_statement(&mut self, fd: &Funcdata, bl: BlockId) {
        if self.out_lang == crate::kuna_lang::OutLang::Go && self.go_suppressed_labels.contains(&bl) { return; }
        match self.lang().forms.label {
            crate::kuna_lang::LabelForm::CColon => self.emit_label_statement_c(fd, bl),
            crate::kuna_lang::LabelForm::CommentOnly => self.emit_label_statement_rust(fd, bl),
        }
    }

    fn emit_label_statement_c(&mut self, fd: &Funcdata, bl: BlockId) {
        use crate::block::BlockType;
        if self.context.is_set(modifiers::ONLY_BRANCH) {
            return;
        }
        // Structured: only print labels for unstructured-jump targets that are
        // t_copy leaves.
        if !fd.sblocks_ref().block(bl).is_unstructured_target() || self.goto_rewrites.labels.contains(&bl) {
            return;
        }
        if fd.sblocks_ref().block(bl).get_type() != BlockType::Copy {
            return;
        }
        self.emit.tag_line_indent(0);
        self.emit_label(fd, bl);
        self.emit.print(self.lang().kw_colon, SyntaxHighlight::NoColor);
        self.emit.note_label();
    }

    /// C++ `PrintC::emitLabel` (printc.cc:3328): the label name as a label
    /// token carrying the block's entry address, so a markup consumer can tell
    /// it from syntax and follow it. A block with no entry address prints the
    /// name alone.
    fn emit_label(&mut self, fd: &Funcdata, bl: BlockId) {
        let name = self.block_label_name(fd, bl);
        let addr = fd.sblock_entry_addr(bl);
        match addr.get_space().filter(|_| !addr.is_invalid()) {
            Some(spc) => self.emit.tag_label(&name, SyntaxHighlight::NoColor, spc, addr.get_offset()),
            None => self.emit.print(&name, SyntaxHighlight::NoColor),
        }
    }

    /// C++ `PrintC::emitAnyLabelStatement` (printc.cc:3354): find the entry basic
    /// block of `bl` and emit any required label statement for it — unless the
    /// label was hoisted up the hierarchy (`isLabelBumpUp`), in which case the
    /// enclosing loop emitter prints it above the loop head instead (so a
    /// loop-head label never lands inside the loop condition).  The block does not
    /// have to be a basic block; `get_front_leaf` finds the entry `t_copy` leaf.
    pub(crate) fn emit_any_label_statement(&mut self, fd: &Funcdata, bl: BlockId) {
        // Label printed by someone else.
        if fd.sblocks_ref().block(bl).is_label_bump_up() {
            return;
        }
        let Some(front) = fd.sblocks_ref().get_front_leaf(bl) else {
            return;
        };
        self.emit_label_statement(fd, front);
    }

    /// Seed [`commsorter`](PrintC::commsorter) with this function's comments (C++
    /// `CommentSorter::setupFunctionList`, printc.cc:2799).  The architecture's
    /// warning sink stores comments as flat `ArchWarning` records; rebuild a real
    /// `CommentDatabaseInternal` (which sorts/uniqs by `(fad, addr, uniq)`) from
    /// them so the sorter's block placement reads the same ordered set C++ does.
    fn setup_comments(&mut self, fd: &Funcdata, arch: &Architecture) {
        use crate::comment::comment_type as ct;
        use crate::comment::{CommentDatabase, CommentDatabaseInternal};
        // head_comment_type | instr_comment_type (printlanguage.cc:586-589).
        let tp = ct::HEADER | ct::WARNINGHEADER | ct::USER2 | ct::WARNING;
        let mut db = CommentDatabaseInternal::new();
        let fad = fd.get_address();
        for w in arch.commentdb.for_function(fad) {
            db.add_comment(w.tp, &w.func_addr, &w.addr, w.text.as_bytes());
        }
        // option_unplaced is off by default (C++ resetDefaultsPrintC).
        if let Err(_e) = self.commsorter.setup_function_list(tp, fd, &db, false) {
            // A dead op reaching the sorter is a C++ LowlevelError; degrade to
            // "no comments placed" rather than aborting the whole print.
            self.commsorter = crate::comment::CommentSorter::new();
        }
    }

    /// C++ `PrintC::emitCommentGroup` (printc.cc:3388): emit the comment lines the
    /// sorter has associated with the statement rooted at `inst` (or, for `None`,
    /// any remaining comments in the current block).  Only `instr_comment_type`
    /// comments are shown.
    fn emit_comment_group(&mut self, fd: &Funcdata, inst: Option<OpId>) {
        use crate::comment::comment_type as ct;
        let instr_comment_type = ct::USER2 | ct::WARNING;
        let landmark = inst.and_then(|op| {
            let o = fd.obank().get(op)?;
            let parent = o.get_parent()?;
            Some(crate::comment::OpListLandmark {
                index: fd.bblocks_ref().block(parent).get_index(),
                order: o.get_seq_num().get_order(),
            })
        });
        self.commsorter.setup_op_list(landmark);
        while self.commsorter.has_next() {
            let (emitted, tp, text, addr) = {
                let comm = self.commsorter.get_next();
                (
                    comm.is_emitted(),
                    comm.get_type(),
                    comm.get_text().to_vec(),
                    comm.get_addr().clone(),
                )
            };
            if emitted {
                continue;
            }
            if (instr_comment_type & tp) == 0 {
                continue;
            }
            // (kuna compactc) A structuring note is left out in either style.
            if self.options.compact_c.drops_notes()
                && (tp & ct::WARNING) != 0
                && crate::kuna_compactc::is_restructure_note(&String::from_utf8_lossy(&text))
            {
                self.commsorter.mark_last_emitted();
                continue;
            }
            let warning = (tp == ct::WARNING && addr.get_space().is_some()).then(|| {
                crate::kuna_functionwarnings::Warning::new(Some(addr.get_offset()), &String::from_utf8_lossy(&text))
            });
            // (kuna warnstyle, DIV-39) Inline mode: a WARNING comment becomes a
            // terse `// slug` collected for the owning line's end; every other
            // comment type keeps the banner-line render.
            if self.options.warn_inline && (tp & ct::WARNING) != 0 {
                if let (Some(space), text_str) =
                    (addr.get_space().map(std::rc::Rc::clone), String::from_utf8_lossy(&text))
                {
                    self.eol_warns.push((
                        warning_slug(&text_str),
                        space,
                        addr.get_offset(),
                        warning,
                    ));
                    self.commsorter.mark_last_emitted();
                    continue;
                }
            }
            self.emit_line_comment(-1, &text, &addr);
            if let Some(warning) = warning {
                self.record_warning(warning, &String::from_utf8_lossy(&text));
            }
            // emitLineComment sets comm->setEmitted(true) (printlanguage.cc:655),
            // so a later walk over the same window skips it.
            self.commsorter.mark_last_emitted();
        }
    }

    /// (kuna warnstyle, DIV-39) Append the collected warning slugs to the
    /// current line as one `// slug, slug` comment token.  Call sites are the
    /// last token of the line the warnings describe: the statement semicolon,
    /// the `if (cond)` header (brace / goto / elided forms), the loop header
    /// brace, the ternary statement, and the function prototype.  No-op when
    /// nothing was collected.
    pub(crate) fn flush_eol_warnings(&mut self) {
        if self.eol_warns.is_empty() {
            return;
        }
        let warns = std::mem::take(&mut self.eol_warns);
        let (space, off) = (std::rc::Rc::clone(&warns[0].1), warns[0].2);
        let joined =
            warns.iter().map(|w| w.0.as_str()).collect::<Vec<_>>().join(", ");
        self.emit.spaces(1, 0);
        let token = format!("// {joined}");
        self.emit.tag_comment(&token, SyntaxHighlight::CommentColor, &space, off);
        for warning in warns.into_iter().filter_map(|w| w.3) {
            self.record_warning(warning, &token);
        }
    }

    /// C++ `PrintLanguage::emitLineComment` (printlanguage.cc:596): a fresh line
    /// (at the comment indent) carrying `/* <text> */`.  The default C delimiters
    /// are `/* ` / ` */`; a negative `indent` uses the configured comment indent.
    fn emit_line_comment(&mut self, indent: int4, text: &[u8], addr: &kuna_base::address::Address) {
        let indent = if indent < 0 { self.context.line_comment_indent() } else { indent };
        let (space, off) = match addr.get_space() {
            Some(s) => (std::rc::Rc::clone(s), addr.get_offset()),
            None => return,
        };
        self.emit.tag_line_indent(indent);
        let body = String::from_utf8_lossy(text);
        self.emit.tag_comment(
            &format!("/* {body} */"),
            SyntaxHighlight::CommentColor,
            &space,
            off,
        );
    }

    /// C++ `PrintC::emitCommentBlockTree` (printc.cc:3404): emit any comments
    /// attached to basic blocks under the structured subtree rooted at the sblocks
    /// node `bl`.  Used where statements from several basic blocks land on one
    /// line (the `if (cond)` header) and a normal in-line comment would otherwise
    /// print mid-line — here it forces the pending `else if` brace.
    pub(crate) fn emit_comment_block_tree(&mut self, fd: &Funcdata, bl: BlockId) {
        use crate::block::BlockType;
        match fd.sblocks_ref().block(bl).get_type() {
            // BlockCopy: descend to the underlying bblocks BlockBasic.
            BlockType::Copy => {
                if let Some(under) = fd.sblocks_ref().block(bl).get_copy() {
                    // The copy's `copy` is a *bblocks* id (a BlockBasic).
                    self.commsorter.setup_block_list(fd.bblocks_ref().block(under).get_index());
                    self.emit_comment_group(fd, None);
                }
            }
            BlockType::Plain => {}
            // A bare sblocks BlockBasic (rare): its own index.
            BlockType::Basic => {
                self.commsorter.setup_block_list(fd.sblocks_ref().block(bl).get_index());
                self.emit_comment_group(fd, None);
            }
            // BlockGraph subtype: recurse into every component.
            _ => {
                let n = fd.sblocks_ref().block(bl).get_size();
                for i in 0..n {
                    let child = fd.sblocks_ref().block(bl).get_block(i);
                    self.emit_comment_block_tree(fd, child);
                }
            }
        }
    }

    /// C++ `PrintC::emitBlockBasic` for an sblocks Basic node (rare in the
    /// structured tree, but handled for completeness): the node *is* a basic
    /// block in the sblocks arena.
    fn emit_block_basic(&mut self, fd: &Funcdata, arch: &Architecture, blk: BlockId) {
        let as_break = std::mem::replace(&mut self.return_as_break, self.loop_breaks.contains(&blk));
        self.emit_basic_block_ops(fd, arch, blk, false);
        self.return_as_break = as_break;
    }

    /// C++ `PrintC::emitBlockLs` (printc.cc:2930): emit a list of blocks in
    /// sequence.  The first block keeps its branch suppressed (`no_branch`); the
    /// last block keeps the caller's branch state.  The per-edge `nextInFlow`
    /// goto-insertion (the `nofallthru` arm) is the goto-labeling layer; the
    /// structured list emitted here flows in declaration order.
    fn emit_block_ls(&mut self, fd: &Funcdata, arch: &Architecture, blk: BlockId) {
        let list: Vec<BlockId> = fd.sblocks_ref().block(blk).get_list().to_vec();
        self.emit_block_list(fd, arch, &list);
    }

    pub(crate) fn emit_block_list(&mut self, fd: &Funcdata, arch: &Architecture, list: &[BlockId]) {
        if self.context.is_set(modifiers::ONLY_BRANCH) {
            if let Some(&last) = list.last() {
                self.emit_block(fd, arch, last);
            }
            return;
        }
        if list.is_empty() {
            return;
        }
        let n = list.len();
        let id1 = self.emit.begin_block(0);
        // C++ `PrintC::emitBlockLs` (printc.cc:2929-2933): a single-element list
        // emits its one block **once**, in the caller's branch state (before the
        // `no_branch` push), and returns.  Without this early-return the block is
        // emitted a second time below as the "Final block" (`list[0] == list[n-1]`),
        // duplicating it — e.g. the single-block `abort(); return;` tail that
        // `taildup`/`gotoreduce` wrap in a 1-element `BlockList`, which otherwise
        // renders `abort(); abort();`.  The datatest corpus never produces a
        // size-1 `Ls`, so this only surfaced under the kuna structuring passes.
        if n == 1 {
            self.emit_block(fd, arch, list[0]);
            self.emit.end_block(id1);
            return;
        }
        // First block: no_branch (unless flat).
        self.context.push_mod();
        if !self.is_flat() {
            self.context.set_mod(modifiers::NO_BRANCH);
        }
        self.emit_block(fd, arch, list[0]);
        self.emit.end_block(id1);
        // Middle blocks: no_branch.
        for &subbl in list.iter().take(n.saturating_sub(1)).skip(1) {
            let id2 = self.emit.begin_block(0);
            self.emit_block(fd, arch, subbl);
            self.emit.end_block(id2);
        }
        self.context.pop_mod();
        // Final block: caller's branch state.
        let id3 = self.emit.begin_block(0);
        self.emit_block(fd, arch, list[n - 1]);
        self.emit.end_block(id3);
    }

    /// C++ `PrintC::emitBlockIf` (printc.cc:3027): the `if (cond) { ... }` form
    /// (with optional `else`).  Block 0 is the condition, block 1 the true body,
    /// block 2 (optional) the else body.
    fn emit_block_if(&mut self, fd: &Funcdata, arch: &Architecture, blk: BlockId) {
        use crate::prettyprint::Emit;
        // (kuna) iteregion: a two-arm assignment diamond the S8 `iteregion` pass
        // marked (its condition `CBRANCH` carries the `kuna_iteregion` addl-flag)
        // renders as a single `dest = ( cond ) ? A : B;` ternary instead of the
        // if/else.  The mark is set only with `option iteregion on`, so when off
        // this is never taken and the if/else render is byte-identical.
        // (kuna) iteboolean: a `0`/`1` select diamond whose condition is a folded
        // short-circuit chain renders as the single boolean assignment
        // `dest = ( cond );`.  Checked BEFORE the ternary so the more specific
        // form wins when both match; the mark is set only with
        // `option iteboolean on`.
        if let Some(&guard) = self.loop_tests.guards.get(&blk) {
            self.emit_dropped_guard(fd, arch, blk, guard); // (kuna looptest)
            return;
        }
        if let Some(m) = self.ite_boolean_match(fd, blk) {
            self.emit_block_if_bool(fd, arch, m);
            return;
        }
        if let Some((ret, negate)) = crate::p8_structure::kuna_boolret::returned(fd, blk) {
            self.emit_block_if_return(fd, arch, blk, ret, negate);
            return;
        }
        if let Some(m) = self.ite_ternary_match(fd, arch, blk) {
            self.emit_block_if_ite(fd, arch, m);
            return;
        }
        let size = fd.sblocks_ref().block(blk).get_size();
        let cond_block = fd.sblocks_ref().block(blk).get_block(0);
        // (kuna nullelse) The null default printed last in the condition leaf
        // moves to an `else` arm.
        let null_else = crate::p8_structure::kuna_nullelse::matched(fd, blk)
            .map(|m| m.default_op)
            .filter(|&op| !self.needs_storage_assignment(fd, op));

        // When *this* BlockIf is the else-clause of a parent if, the parent set
        // the pending_brace mod; register a brace that opens lazily so a real
        // `else if` collapses.
        let mut registered_pending = false;
        let mut my_pending_gen = 0u64;
        if self.context.is_set(modifiers::PENDING_BRACE) {
            self.emit.set_pending_brace(self.output_brace(self.options.brace_ifelse));
            // Remember *our* registration's generation so the close decision below
            // asks whether OUR brace fired, not whether the shared slot holds any
            // fired id (which could be a nested/sibling BlockIf's brace).
            my_pending_gen = self.emit.pending_reg_gen();
            registered_pending = true;
        }

        // if-block never prints final branch: clear no_branch/only_branch/pending_brace.
        self.context.push_mod();
        self.context.unset_mod(
            modifiers::NO_BRANCH | modifiers::ONLY_BRANCH | modifiers::PENDING_BRACE,
        );

        // Emit the condition block's statements (no_branch) ...
        self.context.push_mod();
        self.context.set_mod(modifiers::NO_BRANCH);
        self.select_skip.extend(null_else);
        self.emit_block(fd, arch, cond_block);
        if null_else.is_some() {
            self.select_skip.pop();
        }
        self.context.pop_mod();
        // emitCommentBlockTree(condBlock): emit any comments under the condition
        // subtree before deciding `else if` vs `else {` — a comment forces the
        // pending brace to fire (suppressing the `else if` collapse).
        self.emit_comment_block_tree(fd, cond_block);

        // If a pending brace was issued but did not emit (no statements forced a
        // tag_line), cancel it to get `else if`; otherwise start `if` on a new
        // line.  When it *did* fire, snapshot the indent
        // id it opened into a local — the shared emitter slot can be overwritten
        // by a deeper BlockIf's own pending brace before we read it back.
        //
        // C++ asks `emit->hasPendingPrint(&pendingBrace)` — a *pointer-identity*
        // test against this frame's own `PendingBrace`, not "is any brace
        // pending".  Only the frame that registered the brace may collapse it into
        // `else if`; a nested `BlockIf` reached while emitting this if's condition
        // block (a condition list can lead with a whole `if` statement) must let
        // the ancestor's brace fire instead, or the ancestor's own `if` header
        // lands outside the `else` and its body escapes the arm.
        let mut my_pending_indent = -1;
        let my_brace_pending =
            registered_pending && self.emit.has_pending_brace() && self.emit.pending_reg_gen() == my_pending_gen;
        let mut my_brace_canceled = false;
        if my_brace_pending {
            self.emit.cancel_pending_brace();
            self.emit.spaces(1, 0);
            my_brace_canceled = true;
        } else {
            if registered_pending {
                // C++ `pendingBrace.getIndentId()`: close a lazy `else { … }`
                // brace only if OUR OWN registration fired.  Reading the shared
                // `pending_brace_indent_id()` here would pick up a stale id left by
                // a nested BlockIf's fire and emit an unmatched `}` (dumping code to
                // file scope) whenever our brace was shadowed but never opened.
                my_pending_indent = self.emit.pending_fired_indent(my_pending_gen);
            }
            self.emit.tag_line();
        }
        // Guard rail for the whole pending-brace family (debug builds only): a
        // frame that registers a lazy `else` brace must resolve its OWN
        // registration — either it fired (a real `else { … }`) or the frame
        // canceled it (the `else if` collapse).  Neither holding means some other
        // frame consumed the brace and this if's header is about to print outside
        // the `else` it belongs to.
        debug_assert!(
            !registered_pending || my_brace_canceled || my_pending_indent >= 0,
            "emit_block_if: pending else-brace consumed by another frame"
        );

        // ... then `if ` + the branch condition (only_branch).
        self.emit.tag_op(self.lang().kw_if, SyntaxHighlight::KeywordColor, &MarkupRef::none());
        self.emit.spaces(1, 0);
        self.context.push_mod();
        self.context.set_mod(modifiers::ONLY_BRANCH);
        if !self.emit_rust_option_condition(fd, arch, cond_block) {
            self.emit_block(fd, arch, cond_block);
        }
        self.context.pop_mod();

        // If the if has an unstructured-branch target, emit a goto/break/continue
        // instead of a braced body.
        let goto_target = fd.sblocks_ref().block(blk).get_if_goto_target();
        if let Some(target) = goto_target {
            let gototype = self.goto_rewrites.gototype(blk, fd.sblocks_ref().block(blk).get_if_goto_type());
            // (kuna outlang) C's one-line `if (cond) goto L;` needs no braces; a
            // language that requires block braces gets `if cond { goto-form }`.
            if self.lang().caps.brace_elision {
                self.emit.spaces(1, 0);
                self.emit_goto_statement(fd, cond_block, target, gototype);
                // (kuna warnstyle, DIV-39) condition-attached warnings land at the
                // end of the one-line `if (cond) goto L;` form.
                self.flush_eol_warnings();
            } else {
                let id = self
                    .emit
                    .open_brace_indent(self.lang().kw_open_curly, self.output_brace(self.options.brace_ifelse));
                self.flush_eol_warnings();
                self.emit.tag_line();
                self.emit_goto_statement(fd, cond_block, target, gototype);
                self.emit.close_brace_indent(self.lang().kw_close_curly, id);
            }
        } else if self.if_body_elides(fd, arch, fd.sblocks_ref().block(blk).get_block(1)) {
            // (kuna braceelide, DIV-38) A single-statement then-body drops its
            // braces: the statement prints on the next line at one extra indent
            // (its own tag_line in emit_basic_block_ops breaks the line).  The
            // predicate is Copy-leaf-only, so the body can never itself be an
            // `if` and the dangling-else hazard cannot arise; the else arm (if
            // any) opens with its own tag_line below, unchanged.
            self.context.set_mod(modifiers::NO_BRANCH);
            // (kuna warnstyle, DIV-39) condition-attached warnings land at the
            // end of the braceless `if (cond)` header line.
            self.flush_eol_warnings();
            let body = fd.sblocks_ref().block(blk).get_block(1);
            let id = self.emit.start_indent();
            let id1 = self.emit.begin_block(0);
            self.emit_block(fd, arch, body);
            self.emit.end_block(id1);
            self.emit.stop_indent(id);
            if let Some(op) = null_else {
                self.emit_null_else(fd, arch, op);
            }
            if size == 3 {
                if self.out_lang == crate::kuna_lang::OutLang::Go { self.emit.print(" ", SyntaxHighlight::NoColor); } else { self.emit.tag_line(); }
                self.emit.print(self.lang().kw_else, SyntaxHighlight::KeywordColor);
                let else_block = fd.sblocks_ref().block(blk).get_block(2);
                let else_is_if = fd.sblocks_ref().block(else_block).get_type()
                    == crate::block::BlockType::If;
                if else_is_if {
                    self.context.set_mod(modifiers::PENDING_BRACE);
                    let id2 = self.emit.begin_block(0);
                    self.emit_block(fd, arch, else_block);
                    self.emit.end_block(id2);
                } else {
                    let id2 = self
                        .emit
                        .open_brace_indent(self.lang().kw_open_curly, self.output_brace(self.options.brace_ifelse));
                    let id3 = self.emit.begin_block(0);
                    self.emit_block(fd, arch, else_block);
                    self.emit.end_block(id3);
                    self.emit.close_brace_indent(self.lang().kw_close_curly, id2);
                }
            }
        } else {
            // The true body in braces.
            self.context.set_mod(modifiers::NO_BRANCH);
            let id = self
                .emit
                .open_brace_indent(self.lang().kw_open_curly, self.output_brace(self.options.brace_ifelse));
            // (kuna warnstyle, DIV-39) condition-attached warnings land after
            // the `if (cond) {` header brace.
            self.flush_eol_warnings();
            let id1 = self.emit.begin_block(0);
            self.emit_block(fd, arch, fd.sblocks_ref().block(blk).get_block(1));
            self.emit.end_block(id1);
            self.emit.close_brace_indent(self.lang().kw_close_curly, id);
            if let Some(op) = null_else {
                self.emit_null_else(fd, arch, op);
            }

            // Optional else.
            if size == 3 {
                if self.out_lang == crate::kuna_lang::OutLang::Go { self.emit.print(" ", SyntaxHighlight::NoColor); } else { self.emit.tag_line(); }
                self.emit.print(self.lang().kw_else, SyntaxHighlight::KeywordColor);
                let else_block = fd.sblocks_ref().block(blk).get_block(2);
                let else_is_if = fd.sblocks_ref().block(else_block).get_type()
                    == crate::block::BlockType::If;
                if else_is_if {
                    // Attempt to merge the "else" and "if" syntax: set pending_brace
                    // so the child BlockIf registers a lazy brace.
                    self.context.set_mod(modifiers::PENDING_BRACE);
                    let id2 = self.emit.begin_block(0);
                    self.emit_block(fd, arch, else_block);
                    self.emit.end_block(id2);
                } else {
                    let id2 = self
                        .emit
                        .open_brace_indent(self.lang().kw_open_curly, self.output_brace(self.options.brace_ifelse));
                    let id3 = self.emit.begin_block(0);
                    self.emit_block(fd, arch, else_block);
                    self.emit.end_block(id3);
                    self.emit.close_brace_indent(self.lang().kw_close_curly, id2);
                }
            }
        }
        self.context.pop_mod();

        // When our own pending brace actually fired (the else-clause had
        // statements before its `if`, so it rendered `else { ... if`), close
        // that brace.
        if my_pending_indent >= 0 {
            self.emit.close_brace_indent(self.lang().kw_close_curly, my_pending_indent);
        }
    }

    /// (kuna nullelse) The `else` arm holding the one statement `op`, the null
    /// default [`crate::p8_structure::kuna_nullelse`] moved out of the condition.
    fn emit_null_else(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) {
        use crate::prettyprint::Emit;
        if self.out_lang == crate::kuna_lang::OutLang::Go {
            self.emit.print(" ", SyntaxHighlight::NoColor);
        } else {
            self.emit.tag_line();
        }
        self.emit.print(self.lang().kw_else, SyntaxHighlight::KeywordColor);
        let id = self.emit.open_brace_indent(self.lang().kw_open_curly, self.output_brace(self.options.brace_ifelse));
        let id1 = self.emit.begin_block(0);
        self.emit.tag_line();
        self.emit_statement(fd, arch, op);
        self.flush_eol_warnings();
        self.emit.end_block(id1);
        self.emit.close_brace_indent(self.lang().kw_close_curly, id);
    }

    /// (kuna braceelide, DIV-38) Does this if-body render braceless?  True when
    /// `option braceelide` is on and the body is a plain single-statement
    /// `BlockCopy` leaf: no label line (an unstructured-goto target keeps its
    /// braces), exactly ONE op that `emit_basic_block_ops` would print under
    /// NO_BRANCH (not-printed ops, branches, and implied-output ops are
    /// skipped, exactly mirroring its filter), and no comment positioned in the
    /// block (a comment renders as its own line).  Copy-leaf-only also rules
    /// out a nested `if` body, so eliding can never capture a dangling else.
    pub(crate) fn if_body_elides(&mut self, fd: &Funcdata, arch: &Architecture, body: BlockId) -> bool {
        use crate::block::BlockType;
        // (kuna outlang) braceelide (DIV-38) drops the braces from a
        // single-statement body; a language that requires block braces must
        // never take that path, whatever the option says.
        if !self.options.brace_elide || !self.lang().caps.brace_elision {
            return false;
        }
        if fd.sblocks_ref().block(body).get_type() != BlockType::Copy {
            return false;
        }
        // Would emit_any_label_statement print a `label_xxx:` line?
        if !fd.sblocks_ref().block(body).is_label_bump_up() {
            if let Some(front) = fd.sblocks_ref().get_front_leaf(body) {
                if fd.sblocks_ref().block(front).is_unstructured_target()
                    && !self.goto_rewrites.labels.contains(&front)
                {
                    return false;
                }
            }
        }
        let Some(under) = fd.sblocks_ref().block(body).get_copy() else {
            return false;
        };
        let tailform_skip = crate::p8_structure::kuna_tailform::skipped_return(fd, body);
        let joined = crate::p8_structure::kuna_tailjoin::skipped(fd, body).unwrap_or_default();
        let mut printed = 0;
        let mut cur = fd.bb_op_head(under);
        while let Some(inst) = cur {
            cur = fd.bb_op_next(inst);
            let o = match fd.obank().get(inst) {
                Some(o) => o,
                None => continue,
            };
            if self.is_suppressed_statement(fd, inst) || Some(inst) == tailform_skip || joined.contains(&inst) {
                continue;
            }
            // The body always prints under NO_BRANCH: every branch op is skipped.
            if o.is_branch() {
                continue;
            }
            if let Some(out) = o.get_out() {
                if fd.vbank().get(out).map(|v| v.is_implied()).unwrap_or(false)
                    && !(self.out_lang == crate::kuna_lang::OutLang::C
                        && crate::kuna_stackbytes::materializes(fd, inst))
                {
                    continue;
                }
            }
            printed += 1;
            // (kuna `selectarith`) A returned select printed as two returns is two statements.
            if o.code() == OpCode::CPUI_RETURN
                && self.select_site(fd, arch, inst).is_some_and(|(_, _, two)| two)
            {
                printed += 1;
            }
            if printed > 1 {
                return false;
            }
        }
        if printed != 1 {
            return false;
        }
        // A comment positioned in this block forces its own line; keep braces.
        // (kuna warnstyle, DIV-39: a WARNING comment under `warn_inline`
        // renders at end-of-line instead, so it does NOT force braces.)
        // The probe re-positions the sorter window without marking anything
        // emitted; emit_basic_block_ops sets the window again for the real walk.
        let bb_index = fd.bblocks_ref().block(under).get_index();
        self.commsorter.setup_block_list(bb_index);
        // setup_block_list sets start/stop but NOT the has_next() bound
        // (opstop); setup_op_list(None) widens it to the whole block window,
        // exactly as the real statement walk does before its has_next loop.
        self.commsorter.setup_op_list(None);
        let compact = self.options.compact_c.drops_notes();
        while self.commsorter.has_next() {
            let (emitted, tp, dropped) = {
                let c = self.commsorter.get_next();
                let warning = (c.get_type() & crate::comment::comment_type::WARNING) != 0;
                // (kuna compactc) A structuring note left out prints nothing either.
                let dropped = compact
                    && warning
                    && crate::kuna_compactc::is_restructure_note(&String::from_utf8_lossy(c.get_text()));
                (c.is_emitted(), c.get_type(), dropped)
            };
            if emitted || dropped {
                continue;
            }
            let inline_ok =
                self.options.warn_inline && (tp & crate::comment::comment_type::WARNING) != 0;
            if !inline_ok {
                return false;
            }
        }
        true
    }

    /// (kuna) Is `blk` a two-arm assignment diamond that the S8 `iteregion` pass
    /// selected for `?:` rendering?  Returns the [`IteAssignMatch`] iff both (a) the
    /// structure still matches the narrow diamond schema and (b) its condition
    /// `CBRANCH` carries the [`kuna_iteregion`](crate::op::pcodeop_addlflags::kuna_iteregion)
    /// mark (set only under `option iteregion on`).  The flag is the gate, so with
    /// the option off this is always `None` and the if/else render is byte-identical.
    fn ite_ternary_match(
        &self,
        fd: &Funcdata,
        arch: &Architecture,
        blk: BlockId,
    ) -> Option<crate::p8_structure::kuna_iteregion::IteAssignMatch> {
        if self.out_lang == crate::kuna_lang::OutLang::Go { return None; }
        let m = crate::p8_structure::kuna_iteregion::match_ite_assignment(fd, blk)?;
        let marked = fd
            .obank()
            .get(m.cbranch)
            .map(|o| (o.get_addlflags() & crate::op::pcodeop_addlflags::kuna_iteregion) != 0)
            .unwrap_or(false);
        let arms = [Some(m.true_op), m.else_op];
        if marked
            && arms.into_iter().flatten().all(|op| {
                !self.needs_storage_assignment(fd, op) && !self.converts_storage_load(fd, arch, op)
            })
        {
            Some(m)
        } else {
            None
        }
    }

    fn needs_storage_assignment(&self, fd: &Funcdata, op: OpId) -> bool {
        self.out_lang == crate::kuna_lang::OutLang::C
            && crate::kuna_stackviews::enabled(fd)
            && (crate::kuna_stackbytes::materializes(fd, op)
                || crate::kuna_stackassign::assignment(fd, op).is_some())
    }

    fn is_suppressed_statement(&self, fd: &Funcdata, op: OpId) -> bool {
        let Some(operation) = fd.obank().get(op) else {
            return true;
        };
        if operation.not_printed()
            && !(self.out_lang == crate::kuna_lang::OutLang::C
                && crate::kuna_stackbytes::materializes(fd, op))
        {
            return true;
        }
        crate::kuna_entryregister::restates_shared_storage(fd, op)
            || crate::p9_emit::kuna_stackmarkers::nonprinting(fd, op)
            || self.tasking_idioms.absorbs(op)
    }

    /// (kuna) Is `blk` a `0`/`1` select diamond that the S8 `iteboolean` pass
    /// selected for boolean-assignment rendering?  Returns the [`IteBoolMatch`] iff
    /// both (a) the structure still matches the schema and (b) the condition's
    /// terminal `CBRANCH` carries the
    /// [`kuna_iteboolean`](crate::op::pcodeop_addlflags::kuna_iteboolean) mark (set
    /// only under `option iteboolean on`).  The flag is the gate, so with the option
    /// off this is always `None` and the if/else render is byte-identical.
    fn ite_boolean_match(
        &self,
        fd: &Funcdata,
        blk: BlockId,
    ) -> Option<crate::p8_structure::kuna_iteboolean::IteBoolMatch> {
        let m = crate::p8_structure::kuna_iteboolean::match_ite_boolean(fd, blk)?;
        let marked = fd
            .obank()
            .get(m.cbranch)
            .map(|o| (o.get_addlflags() & crate::op::pcodeop_addlflags::kuna_iteboolean) != 0)
            .unwrap_or(false);
        if marked && !self.needs_storage_assignment(fd, m.assign_op) {
            Some(m)
        } else {
            None
        }
    }

    /// (kuna) Emit an `iteboolean`-selected `0`/`1` select diamond as the single
    /// statement `dest = ( cond );` — or `dest = !( cond );` when the true arm is the
    /// `0` one.  The condition goes through the *same* `ONLY_BRANCH` renderer that
    /// produced the `if (...)` header (a `CBRANCH` leaf via `op_cbranch`, a folded
    /// `&&`/`||` chain via `emit_block_condition`), so it is always parenthesized and
    /// its evaluation order, short-circuiting and comma-expression side effects are
    /// preserved verbatim.  Mirrors [`emit_block_if_ite`]'s pending-brace handling so
    /// a diamond that is itself an `else` clause renders `else { dest = ...; }`.
    fn emit_block_if_bool(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        m: crate::p8_structure::kuna_iteboolean::IteBoolMatch,
    ) {
        use crate::prettyprint::Emit;

        let mut registered_pending = false;
        let mut my_pending_gen = 0u64;
        if self.context.is_set(modifiers::PENDING_BRACE) {
            self.emit.set_pending_brace(self.output_brace(self.options.brace_ifelse));
            my_pending_gen = self.emit.pending_reg_gen();
            registered_pending = true;
        }
        self.context.push_mod();
        self.context.unset_mod(
            modifiers::NO_BRANCH | modifiers::ONLY_BRANCH | modifiers::PENDING_BRACE,
        );

        // The condition block's leading statements, exactly as emit_block_if does.
        self.context.push_mod();
        self.context.set_mod(modifiers::NO_BRANCH);
        self.emit_block(fd, arch, m.cond_block);
        self.context.pop_mod();
        self.emit_comment_block_tree(fd, m.cond_block);

        self.emit.tag_line();
        let mut my_pending_indent = -1;
        if registered_pending {
            my_pending_indent = self.emit.pending_fired_indent(my_pending_gen);
        }

        // dest = ( cond ) ;   /   dest = !( cond ) ;
        let stmt_markup = self.op_markup(fd, m.assign_op);
        let sid = self.emit.begin_statement(&stmt_markup);
        self.push_vn_explicit_ir(fd, arch, m.dest, m.assign_op);
        self.emit.spaces(1, 0);
        self.emit.tag_op(tokens::ASSIGNMENT.print1, SyntaxHighlight::NoColor, &MarkupRef::none());
        self.emit.spaces(1, 0);
        if m.negate {
            self.emit.tag_op(
                tokens::BOOLEAN_NOT.print1,
                SyntaxHighlight::NoColor,
                &MarkupRef::none(),
            );
        }
        self.context.push_mod();
        self.context.set_mod(modifiers::ONLY_BRANCH);
        self.emit_block(fd, arch, m.cond_block);
        self.context.pop_mod();
        self.emit.end_statement(sid);
        self.emit.print(self.lang().kw_semicolon, SyntaxHighlight::NoColor);
        // (kuna warnstyle, DIV-39) condition-attached warnings land at the end of
        // the assignment line.
        self.flush_eol_warnings();

        if my_pending_indent >= 0 {
            self.emit.close_brace_indent(self.lang().kw_close_curly, my_pending_indent);
        }
        self.context.pop_mod();
    }

    /// (kuna `boolbranch return`) Emit a flagged guard `if` as `return ( cond );`
    /// (`return !( cond );` when `negate`), the condition through the same
    /// `ONLY_BRANCH` renderer as the `if` header and the statement anchored on
    /// the guard's `RETURN`.
    fn emit_block_if_return(&mut self, fd: &Funcdata, arch: &Architecture, blk: BlockId, ret: OpId, negate: bool) {
        use crate::prettyprint::Emit;

        let cond = fd.sblocks_ref().block(blk).get_block(0);
        self.context.push_mod();
        self.context.unset_mod(modifiers::NO_BRANCH | modifiers::ONLY_BRANCH | modifiers::PENDING_BRACE);
        self.context.push_mod();
        self.context.set_mod(modifiers::NO_BRANCH);
        self.emit_block(fd, arch, cond);
        self.context.pop_mod();
        self.emit_comment_block_tree(fd, cond);

        self.emit.tag_line();
        let markup = self.op_markup(fd, ret);
        let sid = self.emit.begin_statement(&markup);
        self.emit.tag_op(self.lang().kw_return, SyntaxHighlight::KeywordColor, &markup);
        self.emit.spaces(1, 0);
        if negate {
            self.emit.tag_op(tokens::BOOLEAN_NOT.print1, SyntaxHighlight::NoColor, &MarkupRef::none());
        }
        self.context.push_mod();
        self.context.set_mod(modifiers::ONLY_BRANCH);
        self.emit_block(fd, arch, cond);
        self.context.pop_mod();
        self.emit.end_statement(sid);
        self.emit.print(self.lang().kw_semicolon, SyntaxHighlight::NoColor);
        self.flush_eol_warnings();
        self.context.pop_mod();
    }

    /// (kuna `boolbranch tree`) The value `RETURN` `ret` hands back, as the
    /// last operand of a folded `&&`/`||` return (the chain printer puts it in
    /// parentheses).
    fn emit_return_value(&mut self, fd: &Funcdata, arch: &Architecture, ret: OpId) {
        self.chain_clause = None;
        if let Some(vn) = fd.obank().get(ret).and_then(|o| o.get_in(1)) {
            self.push_vn_ir(fd, arch, vn, ret);
        }
    }

    /// (kuna) Emit an `iteregion`-selected assignment diamond as a single ternary
    /// statement `dest = ( cond ) ? A : B;` (angr `ITERegionConverter`).  Reuses the
    /// existing renderers: the LHS via `push_vn_explicit_ir`, the condition via the
    /// normal `ONLY_BRANCH` `CBRANCH` render (`( cond )`, honouring boolean-flip),
    /// and each arm's RHS via `op_push_ir` on the arm's `COPY` — every sub-expression
    /// drains on an empty RPN stack (the direct-resolution engine, as in
    /// `opCbranch`), interleaved with the raw `=`/`?`/`:` tokens (the same
    /// block-then-token pattern as `emit_block_condition`).  Honours the parent's
    /// pending brace so a diamond that is itself an `else` clause renders
    /// `else { dest = ...; }`.
    fn emit_block_if_ite(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        m: crate::p8_structure::kuna_iteregion::IteAssignMatch,
    ) {
        use crate::prettyprint::Emit;

        // Mirror emit_block_if's pending-brace handling: if this diamond is a
        // parent if's else-clause, register the lazy brace so the ternary statement
        // renders `else { ... }` (a statement can never be `else if`).
        let mut registered_pending = false;
        let mut my_pending_gen = 0u64;
        if self.context.is_set(modifiers::PENDING_BRACE) {
            self.emit.set_pending_brace(self.output_brace(self.options.brace_ifelse));
            my_pending_gen = self.emit.pending_reg_gen();
            registered_pending = true;
        }
        self.context.push_mod();
        self.context.unset_mod(
            modifiers::NO_BRANCH | modifiers::ONLY_BRANCH | modifiers::PENDING_BRACE,
        );

        // Emit the condition block's leading statements (everything before the
        // CBRANCH — e.g. the `flags &= ~IFF_x` in front of each `_PF` diamond)
        // exactly as emit_block_if does (NO_BRANCH), so nothing is lost.  For a
        // clean condition (only the CBRANCH) this emits nothing.
        self.context.push_mod();
        self.context.set_mod(modifiers::NO_BRANCH);
        let hoisted = m.else_op.filter(|_| m.hoisted);
        self.select_skip.extend(hoisted);
        self.emit_block(fd, arch, m.cond_block);
        if hoisted.is_some() {
            self.select_skip.pop();
        }
        self.context.pop_mod();
        self.emit_comment_block_tree(fd, m.cond_block);

        // Start the ternary statement on a fresh line; the tag_line fires any
        // pending brace (so an else-clause diamond renders `else { v = ...; }`).
        // Read whether OUR registration fired only *after* the tag_line that fires
        // it, and key it to our own generation (per-frame, like emit_block_if) so a
        // nested/sibling fire can never leave us closing a brace we never opened.
        self.emit.tag_line();
        let mut my_pending_indent = -1;
        if registered_pending {
            my_pending_indent = self.emit.pending_fired_indent(my_pending_gen);
        }

        // dest = ( cond ) ? A : B ;  (opref = the ternary's true-branch assign op)
        let stmt_markup = self.op_markup(fd, m.true_op);
        let sid = self.emit.begin_statement(&stmt_markup);
        // LHS assignment target (drains as a leaf on the empty stack).
        self.push_vn_explicit_ir(fd, arch, m.dest, m.true_op);
        // ` = `
        self.emit.spaces(1, 0);
        self.emit.tag_op(tokens::ASSIGNMENT.print1, SyntaxHighlight::NoColor, &MarkupRef::none());
        self.emit.spaces(1, 0);
        // (kuna outlang) C spells the选 selection `cond ? A : B`; a language
        // without a ternary spells it `if cond { A } else { B }` -- which in Rust
        // is an EXPRESSION, so the `iteregion` recovery is not lost here, it is
        // rendered in the more natural form. Only the punctuation differs: the
        // condition and both arms are the same three emissions either way.
        let ternary = self.lang().caps.ternary;
        if !ternary {
            self.emit.tag_op(self.lang().kw_if, SyntaxHighlight::KeywordColor, &MarkupRef::none());
            self.emit.spaces(1, 0);
        }
        // ` ( cond ) ` — the normal ONLY_BRANCH CBRANCH render (boolean-flip aware).
        self.context.push_mod();
        self.context.set_mod(modifiers::ONLY_BRANCH);
        self.emit_block(fd, arch, m.cond_block);
        self.context.pop_mod();
        // ` ? A ` / ` { A }`
        self.emit.spaces(1, 0);
        self.emit.tag_op(if ternary { "?" } else { "{" }, SyntaxHighlight::NoColor, &MarkupRef::none());
        self.emit.spaces(1, 0);
        let arm_drops = self.conditional_arm_drops(fd, arch, &m);
        self.cast_implied.set_arm_drops(arm_drops);
        self.long_constant = m.else_op.and_then(|other| self.long_assignment(fd, arch, [m.true_op, other]));
        self.op_push_ir(fd, arch, m.true_op, None);
        if !ternary {
            // The arm has to be fully drained before the `}` token, which is
            // emitted directly rather than through the RPN stack.
            self.recurse();
        }
        // ` : B ` / ` } else { B }`
        self.emit.spaces(1, 0);
        self.emit.tag_op(
            if ternary { ":" } else { "} else {" },
            SyntaxHighlight::NoColor,
            &MarkupRef::none(),
        );
        self.emit.spaces(1, 0);
        match m.else_op {
            Some(op) => self.op_push_ir(fd, arch, op, None),
            None => self.push_vn_explicit_ir(fd, arch, m.dest, m.true_op),
        }
        self.long_constant = None;
        self.cast_implied.set_arm_drops(Vec::new());
        if !ternary {
            self.recurse();
            self.emit.spaces(1, 0);
            self.emit.print("}", SyntaxHighlight::NoColor);
        }
        self.emit.end_statement(sid);
        self.emit.print(self.lang().kw_semicolon, SyntaxHighlight::NoColor);
        // (kuna warnstyle, DIV-39) condition-attached warnings land at the end
        // of the ternary statement line.
        self.flush_eol_warnings();

        // Close the pending brace if it fired (the else-clause `{ ... }`).
        if my_pending_indent >= 0 {
            self.emit.close_brace_indent(self.lang().kw_close_curly, my_pending_indent);
        }
        self.context.pop_mod();
    }

    /// (kuna `selectarith`) The select the statement `inst` prints: the variable
    /// it assigns (`None` for a returned value), the select, and whether a
    /// returned one prints as two returns. C output only, never inside a comma
    /// expression. A returned select narrower than an `int` keeps its
    /// arithmetic: a compiler may return a narrow constant in the low bytes of
    /// the register alone, while the arithmetic is computed at `int` width as
    /// the machine code computes it.
    fn select_site(
        &self,
        fd: &Funcdata,
        arch: &Architecture,
        inst: OpId,
    ) -> Option<(Option<VarnodeId>, crate::kuna_selectarith::Select, bool)> {
        if self.context.is_set(modifiers::COMMA_SEPARATE) {
            return None;
        }
        let auto = self.select_mode(fd, arch)?;
        let (dest, sel) = crate::kuna_selectarith::site(fd, inst)?;
        if dest.is_none() && sel.size < 4 {
            return None;
        }
        Some((dest, sel, auto))
    }

    /// (kuna `selectarith`) Whether selects print as selects in this function, and
    /// whether under `auto`; C output only.
    fn select_mode(&self, fd: &Funcdata, arch: &Architecture) -> Option<bool> {
        use crate::kuna_selectarith::SelectArith;
        if self.out_lang != crate::kuna_lang::OutLang::C {
            return None;
        }
        let auto = match arch.select_arith {
            SelectArith::Keep => return None,
            SelectArith::Ternary => false,
            SelectArith::Auto => true,
        };
        if auto && crate::p3_dataflow::kuna_unoptimized::is_unoptimized(fd) {
            return None;
        }
        Some(auto)
    }

    /// (kuna `selectarith`) A call argument of at most four bytes that is a select
    /// prints as `( C ) ? A : B`: the conditional is an `int` or `unsigned int`
    /// whose low bytes are the argument whatever the callee declares.
    fn push_select_argument(&mut self, fd: &Funcdata, arch: &Architecture, vn: VarnodeId, call: OpId) -> bool {
        if self.select_mode(fd, arch).is_none() {
            return false;
        }
        let Some(v) = fd.vbank().get(vn) else { return false };
        if !v.is_implied() || v.get_size() > 4 {
            return false;
        }
        let Some(def) = v.get_def() else { return false };
        let Some(sel) = crate::kuna_selectarith::select(fd, def) else { return false };
        let ty = fd.vn_type_read_facing(vn, call);
        if !crate::kuna_selectarith::integer_destination(&ty) || ty.get_size() != sel.size {
            return false;
        }
        let [a, b] = self.conditional_arms(self.select_arms(&sel, &ty), sel.size);
        self.push_op(&tokens::CONDITIONAL, Some(op_key(def)));
        self.push_op(&tokens::GROUPING, Some(op_key(def)));
        self.context.push_mod();
        self.context.set_mod(modifiers::CONDITION_CONTEXT);
        self.push_vn_ir(fd, arch, sel.cond, sel.reader);
        self.context.pop_mod();
        self.push_select_arm(a, def);
        self.push_select_arm(b, def);
        true
    }

    /// (kuna `selectarith`) The literal one value of a select prints as in a
    /// destination of type `ty`.
    fn select_arm_token(&self, value: uintb, size: int4, ty: &crate::dtype::Datatype, signed: bool) -> String {
        let fmt = if ty.is_char_print() && size == 1 && value < 0x80 && !ty.is_enum_type() {
            display_format::FORCE_CHAR
        } else {
            display_format::NONE
        };
        self.integer_token(value, size, fmt, signed, false, false, "")
    }

    fn push_select_condition(&mut self, fd: &Funcdata, arch: &Architecture, sel: &crate::kuna_selectarith::Select) {
        let id = self.emit.open_paren(crate::printlanguage::OPEN_PAREN, 0);
        self.context.push_mod();
        self.context.set_mod(modifiers::CONDITION_CONTEXT);
        self.push_vn_ir(fd, arch, sel.cond, sel.reader);
        self.context.pop_mod();
        self.emit.close_paren(crate::printlanguage::CLOSE_PAREN, id);
    }

    fn push_select_arm(&mut self, arm: SelectArm, op: OpId) {
        match arm {
            SelectArm::Literal(tok) => self.push_atom(&Atom::with_op(
                tok, TagType::Syntax, crate::printlanguage::SyntaxHighlight::const_color, op_key(op),
            )),
            SelectArm::Wide(value) => self.push_wide_constant(op, value),
        }
    }

    /// The two values of `sel` in a destination of type `ty`.
    fn select_arms(&self, sel: &crate::kuna_selectarith::Select, ty: &crate::dtype::Datatype) -> [SelectArm; 2] {
        if self.is_structure_constant(sel.size) {
            return [sel.on_true, sel.on_false].map(SelectArm::Wide);
        }
        let signed = ty.get_metatype() == crate::dtype::type_metatype::TYPE_INT;
        let signs = crate::kuna_selectarith::arm_signs([sel.on_true, sel.on_false], sel.size, signed);
        [
            self.select_arm_token(sel.on_true, sel.size, ty, signs[0]),
            self.select_arm_token(sel.on_false, sel.size, ty, signs[1]),
        ]
        .map(SelectArm::Literal)
    }

    /// The literals of a select of these values.
    #[cfg(test)]
    pub(super) fn printed_arms(&self, values: [uintb; 2], size: int4, ty: &crate::dtype::Datatype) -> [String; 2] {
        let sel = crate::kuna_selectarith::Select {
            cond: VarnodeId::default(), reader: OpId::default(), size, on_true: values[0], on_false: values[1],
        };
        self.conditional_arms(self.select_arms(&sel, ty), size).map(|arm| match arm {
            SelectArm::Literal(text) => text,
            SelectArm::Wide(value) => value.to_string(),
        })
    }

    /// `arms` as the operands of one `?:`, whose type is that of both.
    fn conditional_arms(&self, mut arms: [SelectArm; 2], size: int4) -> [SelectArm; 2] {
        if let [SelectArm::Literal(a), SelectArm::Literal(b)] = &mut arms {
            let long = self.prints_words().then(|| super::kuna_wordhelpers::long_arm([a, b], size)).flatten();
            if let Some(arm) = long {
                [a, b][arm].push('L');
            }
        }
        arms
    }

    /// `( C ) ? A : B` on an empty RPN stack.
    fn emit_select_value(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        op: OpId,
        sel: &crate::kuna_selectarith::Select,
        arms: [SelectArm; 2],
    ) {
        use crate::prettyprint::Emit;
        let [a, b] = self.conditional_arms(arms, sel.size);
        self.push_select_condition(fd, arch, sel);
        self.emit.spaces(1, 0);
        self.emit.tag_op(tokens::CONDITIONAL.print1, SyntaxHighlight::NoColor, &MarkupRef::none());
        self.emit.spaces(1, 0);
        self.push_select_arm(a, op);
        self.emit.spaces(1, 0);
        self.emit.tag_op(tokens::CONDITIONAL.print2, SyntaxHighlight::NoColor, &MarkupRef::none());
        self.emit.spaces(1, 0);
        self.push_select_arm(b, op);
    }

    /// (kuna `selectarith`) `v = ( C ) ? A : B` for the assignment `op` of a
    /// select to the integer variable `out` of the select's width; `false`, and
    /// nothing emitted, for any other destination.
    fn emit_select_assignment(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        op: OpId,
        out: VarnodeId,
        sel: crate::kuna_selectarith::Select,
    ) -> bool {
        use crate::prettyprint::Emit;
        let ty = self.printed_operand_type(fd, out, op);
        if !crate::kuna_selectarith::integer_destination(&ty) || ty.get_size() != sel.size {
            return false;
        }
        let arms = self.select_arms(&sel, &ty);
        self.push_vn_explicit_ir(fd, arch, out, op);
        self.emit.spaces(1, 0);
        self.emit.tag_op(tokens::ASSIGNMENT.print1, SyntaxHighlight::NoColor, &MarkupRef::none());
        self.emit.spaces(1, 0);
        self.emit_select_value(fd, arch, op, &sel, arms);
        true
    }

    /// (kuna `selectarith`) A returned select: `return ( C ) ? A : B;`, or with
    /// `two`, `if ( C ) return A; return B;`; `false`, and nothing emitted, when
    /// the function states no return type.
    fn emit_select_return(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        ret: OpId,
        sel: crate::kuna_selectarith::Select,
        two: bool,
    ) -> bool {
        use crate::prettyprint::Emit;
        let Some(ty) = fd.get_func_proto().get_output_type().cloned() else { return false };
        let arms = self.select_arms(&sel, &ty);
        let markup = self.op_markup(fd, ret);
        let statement = |pc: &mut Self, value: Option<SelectArm>, arms: Option<[SelectArm; 2]>| {
            let sid = pc.emit.begin_statement(&markup);
            pc.emit.tag_op(pc.lang().kw_return, SyntaxHighlight::KeywordColor, &markup);
            pc.emit.spaces(1, 0);
            match (value, arms) {
                (Some(arm), _) => pc.push_select_arm(arm, ret),
                (None, Some(arms)) => pc.emit_select_value(fd, arch, ret, &sel, arms),
                (None, None) => {}
            }
            pc.emit.end_statement(sid);
            pc.emit.print(pc.lang().kw_semicolon, SyntaxHighlight::NoColor);
        };
        if !two {
            statement(self, None, Some(arms));
            return true;
        }
        let [a, b] = arms;
        self.emit.tag_op(self.lang().kw_if, SyntaxHighlight::KeywordColor, &MarkupRef::none());
        self.emit.spaces(1, 0);
        self.push_select_condition(fd, arch, &sel);
        if self.options.brace_elide && self.lang().caps.brace_elision {
            let id = self.emit.start_indent();
            self.emit.tag_line();
            statement(self, Some(a), None);
            self.emit.stop_indent(id);
        } else {
            let id = self.emit.open_brace_indent(self.lang().kw_open_curly, self.output_brace(self.options.brace_ifelse));
            self.emit.tag_line();
            statement(self, Some(a), None);
            self.emit.close_brace_indent(self.lang().kw_close_curly, id);
        }
        self.emit.tag_line();
        statement(self, Some(b), None);
        true
    }

    /// C++ `PrintC::emitBlockSwitch` (printc.cc:3470): emit a `BlockSwitch` — the
    /// statements before the switch, the `switch(v)` header, then the braced body
    /// of `case N:` / `default:` arms.
    fn emit_block_switch(&mut self, fd: &Funcdata, arch: &Architecture, blk: BlockId) {
        match self.lang().forms.switch {
            crate::kuna_lang::SwitchForm::CSwitch => self.emit_block_switch_c(fd, arch, blk),
            crate::kuna_lang::SwitchForm::RustMatch => self.emit_block_match_rust(fd, arch, blk),
            crate::kuna_lang::SwitchForm::GoSwitch => self.emit_block_switch_go(fd, arch, blk),
        }
    }

    fn emit_block_switch_c(&mut self, fd: &Funcdata, arch: &Architecture, blk: BlockId) {
        // getSwitchBlock() == getBlock(0) (the switch component).
        let switch_block = fd.sblocks_ref().block(blk).get_block(0);

        self.context.push_mod();
        self.context.unset_mod(modifiers::NO_BRANCH | modifiers::ONLY_BRANCH);
        // Statements before the branch (no_branch).
        self.context.push_mod();
        self.context.set_mod(modifiers::NO_BRANCH);
        self.emit_block(fd, arch, switch_block);
        self.context.pop_mod();
        self.emit.tag_line();
        // The `switch(v)` header (only_branch|comma_separate).
        self.context.push_mod();
        self.context.set_mod(modifiers::ONLY_BRANCH | modifiers::COMMA_SEPARATE);
        self.emit_block(fd, arch, switch_block);
        self.context.pop_mod();
        let brace_id =
            self.emit.open_brace_indent(self.lang().kw_open_curly, self.output_brace(self.options.brace_switch));
        // (kuna warnstyle, DIV-39) warnings pending from the switch block land
        // after the `switch (v) {` header brace.
        self.flush_eol_warnings();

        let mut arms = self.switch_arms(fd, blk);
        if let Some((sw, index)) = self.void_tail_default {
            arms.retain(|a| !(a.owner == sw && a.index == index && a.guard.is_none() && a.skip == 0));
        }
        let ncase = arms.len();
        for (i, arm) in arms.iter().enumerate() {
            let owner = arm.owner;
            if owner != blk && arms[..i].iter().all(|a| a.owner != owner) {
                self.emit_comment_block_tree(fd, fd.sblocks_ref().block(owner).get_block(0));
            }
            self.emit_switch_case(fd, arch, *arm);
            let id = self.emit.start_indent();
            let case = fd.sblocks_ref().block(owner).switch_caseblocks()[arm.index].clone();
            if let Some((guard, _)) = arm.guard {
                let id2 = self.emit.begin_block(0);
                self.emit_block(fd, arch, fd.sblocks_ref().block(guard).get_block(1));
                self.emit.end_block(id2);
            } else if case.gototype != 0 {
                self.emit.tag_line();
                let gototype = self.goto_rewrites.case_gototype(owner, case.block, case.gototype);
                let head = fd.sblocks_ref().block(owner).get_block(0);
                self.emit_goto_statement(fd, head, case.block, gototype);
            } else {
                let caseblk = case.block;
                let id2 = self.emit.begin_block(0);
                if arm.skip > 0 {
                    self.emit_arm_rest(fd, arch, caseblk, arm.skip);
                } else {
                    self.emit_block(fd, arch, caseblk);
                }
                // Blocks that formally exit the switch need an explicit `break;`
                // (unless it is the last case, whose fall-through is the close).
                let isexit = case.isexit;
                let last = i == ncase - 1;
                if (isexit && !last) || (last && self.emit.label_dangling()) {
                    self.emit.tag_line();
                    self.emit_goto_statement(fd, caseblk, caseblk, crate::block::block_flags::f_break_goto);
                }
                self.emit.end_block(id2);
            }
            self.emit.stop_indent(id);
        }
        self.emit.tag_line();
        self.emit.close_brace_indent(self.lang().kw_close_curly, brace_id);
        self.context.pop_mod();
    }

    /// C++ `PrintC::emitSwitchCase` (printc.cc:3278): emit the `case N:` /
    /// `default:` label(s) for one case arm.
    pub(crate) fn emit_switch_case(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        arm: crate::p8_structure::kuna_switchmerge::PlannedCase,
    ) {
        let blk = arm.owner;
        let case = fd.sblocks_ref().block(blk).switch_caseblocks()[arm.index].clone();
        // The case block's first op — used only for markup tagging.
        let firstop = self.case_first_op(fd, case.block);

        if let Some((guard, value)) = arm.guard {
            let (_, sz, signed) = self.switch_case_label(fd, arch, blk, &case, 0);
            self.emit_numeric_case_label(value, sz, signed, None);
            if !self.binder_notes.is_empty() {
                let condition = fd.sblocks_ref().block(guard).get_block(0);
                if let Some(branch) = structured_leaf_tail(fd, condition) {
                    self.emit_binder_branch_note(fd, branch);
                }
            }
        } else if case.isdefault || arm.as_default {
            // default: (the label value is informational; default emits no value).
            // C++ `emit->tagCaseLabel(..., op, ...)` with op = the case's first op —
            // `opref = firstop->getTime()`, the `<ast>` `<seqnum uniq>`.
            let case_markup = match firstop {
                Some(o) => self.op_markup(fd, o),
                None => MarkupRef::none(),
            };
            self.emit_default_case_label(case.label, &case_markup);
        } else {
            // case <label>: — one line per index targeting this case.
            let char_selector = lowered_char_selector(fd, blk);
            for i in 0..self.switch_case_label_count(fd, blk, &case) {
                let (val, sz, signed) = self.switch_case_label(fd, arch, blk, &case, i);
                let op = firstop.or_else(|| self.any_op(fd, case.block));
                if let (Some((ct, vn)), Some(op)) = (char_selector.as_ref().filter(|_| val < 0x80), op) {
                    self.emit.tag_line();
                    self.emit.print(self.lang().kw_case, SyntaxHighlight::KeywordColor);
                    self.emit.spaces(1, 0);
                    self.push_char_constant_ir(fd, ct, val, op, *vn);
                    self.recurse();
                    self.emit.print(self.lang().kw_colon, SyntaxHighlight::NoColor);
                    self.emit.note_label();
                } else {
                    self.emit_numeric_case_label(val, sz, signed, op);
                }
                self.emit_binder_case_note(fd, blk, &case, i, val);
            }
        }
    }

    /// How many labels a non-default case arm prints: one per jump-table index
    /// that targets its block.
    pub(crate) fn switch_case_label_count(
        &self,
        fd: &Funcdata,
        blk: BlockId,
        case: &crate::block::CaseOrder,
    ) -> int4 {
        match (fd.sblocks_ref().block(blk).switch_jt_index(), case.basicblock) {
            (Some(j), Some(bb)) => {
                fd.get_jump_table(j as int4).num_indices_by_block(fd, bb).unwrap_or(1).max(1)
            }
            _ => 1,
        }
    }

    /// The `i`th label of a non-default case arm as the value, byte size and
    /// signedness it prints with. Both output languages print labels from this,
    /// so a label always names the value the printed selector holds.
    pub(crate) fn switch_case_label(
        &self,
        fd: &Funcdata,
        arch: &Architecture,
        blk: BlockId,
        case: &crate::block::CaseOrder,
        i: int4,
    ) -> (uintb, int4, bool) {
        let jt_index = fd.sblocks_ref().block(blk).switch_jt_index();
        let val = match (jt_index, case.basicblock) {
            (Some(j), Some(bb)) => {
                let jt = fd.get_jump_table(j as int4);
                jt.get_label_by_index(jt.get_index_by_block(fd, bb, i).unwrap_or(0))
            }
            _ => case.label,
        };
        let (sz, mask, signed) = self.switch_label_form(fd, arch, blk);
        (val & mask, sz, signed)
    }

    /// (kuna `switchmerge`) Every label of a non-default case arm, as
    /// [`switch_case_label`](PrintC::switch_case_label) gives them for
    /// `0..switch_case_label_count`, reading the table once instead of once per
    /// label.
    pub(crate) fn switch_case_labels(
        &self,
        fd: &Funcdata,
        arch: &Architecture,
        blk: BlockId,
        case: &crate::block::CaseOrder,
    ) -> Vec<(uintb, int4, bool)> {
        let n = self.switch_case_label_count(fd, blk, case) as usize;
        let raw: Vec<uintb> = match (fd.sblocks_ref().block(blk).switch_jt_index(), case.basicblock) {
            (Some(j), Some(bb)) => {
                let jt = fd.get_jump_table(j as int4);
                let indices = jt.kuna_indices_by_block(fd, bb).unwrap_or_default();
                (0..n).map(|i| jt.get_label_by_index(indices.get(i).copied().unwrap_or(0))).collect()
            }
            _ => vec![case.label; n],
        };
        let (sz, mask, signed) = self.switch_label_form(fd, arch, blk);
        raw.into_iter().map(|val| (val & mask, sz, signed)).collect()
    }

    /// Whether the text byte the output declares (C's `char`, Rust's `u8`) holds a
    /// signed value: C's does not where plain `char` is unsigned (kuna
    /// `signedchar`), so a `switch` over one needs `case 0xff:`, never `case -1:`.
    fn text_byte_signed(&self) -> bool {
        self.lang().caps.signed_text_byte && !self.signed_char
    }

    /// The byte size, value mask and signedness every label of switch `blk`
    /// prints with.
    fn switch_label_form(&self, fd: &Funcdata, arch: &Architecture, blk: BlockId) -> (int4, uintb, bool) {
        let sz = self.switch_var_size(fd, blk);
        let Some(j) = fd.sblocks_ref().block(blk).switch_jt_index() else {
            return (sz, uintb::MAX, false);
        };
        let jt = fd.get_jump_table(j as int4);
        let mask = if jt.kuna_lowered_var().is_none() { calc_mask(sz) } else { uintb::MAX };
        let text_signed = self.text_byte_signed();
        let lowered = jt.get_indirect_op().and_then(|op| lowered_switch_label_form(fd, arch, op, text_signed));
        let signed = match lowered {
            Some((signed, _)) => signed,
            None if jt.kuna_lowered_var().is_some() => jt.kuna_has_signed_labels(),
            None => jt
                .get_indirect_op()
                .and_then(|op| native_switch_label_signedness(fd, arch, op, text_signed))
                .unwrap_or(jt.kuna_has_signed_labels()),
        };
        (sz, mask, signed)
    }

    /// (kuna `switchmerge`) The arms `emit_block_switch_c` prints for `blk`.
    fn switch_arms(&self, fd: &Funcdata, blk: BlockId) -> Vec<crate::p8_structure::kuna_switchmerge::PlannedCase> {
        if let Some(arms) = self.switch_plans.plans.get(&blk) {
            return arms.clone();
        }
        let n = fd.sblocks_ref().block(blk).switch_caseblocks().len();
        (0..n)
            .map(|index| crate::p8_structure::kuna_switchmerge::PlannedCase::new(blk, index))
            .collect()
    }

    /// (kuna `switchmerge`) Print a switch arm from the `skip`th block of its
    /// list, keeping the trailing jump of a `BlockGoto` around the list.
    fn emit_arm_rest(&mut self, fd: &Funcdata, arch: &Architecture, caseblk: BlockId, skip: usize) {
        let (list, _) = crate::p8_structure::kuna_switchmerge::arm_list(fd.sblocks_ref(), caseblk);
        if list.is_empty() {
            return;
        }
        if fd.sblocks_ref().block(caseblk).get_type() == crate::block::BlockType::Goto {
            self.emit_block_goto_from(fd, arch, caseblk, skip);
        } else {
            let list = fd.sblocks_ref().block(caseblk).get_list().to_vec();
            self.emit_block_list(fd, arch, &list[skip..]);
        }
    }

    /// (kuna `switchmerge`) Does the switch header block `head` print no
    /// statement before its `switch`?  Mirrors the skips of
    /// [`emit_basic_block_ops`](PrintC::emit_basic_block_ops) in `NO_BRANCH` mode.
    pub(crate) fn header_prints_nothing(&self, fd: &Funcdata, head: BlockId) -> bool {
        let graph = fd.sblocks_ref();
        let mut head = head;
        while graph.block(head).get_type() == crate::block::BlockType::MultiGoto && graph.block(head).get_size() == 1 {
            head = graph.block(head).get_block(0);
        }
        graph.block(head).get_copy().is_some_and(|bb| self.ops_print_nothing(fd, bb))
    }

    /// (kuna `switchmerge`) Does the basic block `bb` print no statement
    /// besides its branch?
    pub(crate) fn ops_print_nothing(&self, fd: &Funcdata, bb: BlockId) -> bool {
        let mut cur = fd.bb_op_head(bb);
        while let Some(inst) = cur {
            cur = fd.bb_op_next(inst);
            let Some(o) = fd.obank().get(inst) else {
                continue;
            };
            if self.is_suppressed_statement(fd, inst) || o.is_branch() {
                continue;
            }
            let implied = o.get_out().and_then(|out| fd.vbank().get(out)).is_some_and(|v| v.is_implied());
            if !implied || crate::kuna_stackbytes::materializes(fd, inst) {
                return false;
            }
        }
        true
    }

    /// (kuna `switchmerge`) The label values the non-default arms of `sw` print,
    /// with their byte size and signedness.
    pub(crate) fn switch_label_set(
        &self,
        fd: &Funcdata,
        arch: &Architecture,
        sw: BlockId,
    ) -> Option<crate::p8_structure::kuna_switchmerge::LabelSet> {
        let mut values = std::collections::BTreeSet::new();
        let mut form = None;
        for case in fd.sblocks_ref().block(sw).switch_caseblocks().iter().filter(|c| !c.isdefault) {
            for (val, sz, signed) in self.switch_case_labels(fd, arch, sw, case) {
                if form.is_some_and(|f| f != (sz, signed)) || !values.insert(val) {
                    return None;
                }
                form = Some((sz, signed));
            }
        }
        let (sz, signed) = form?;
        Some((values, sz, signed))
    }

    fn emit_default_case_label(&mut self, value: uintb, markup: &MarkupRef) {
        self.emit.tag_line();
        self.emit.tag_case_label(
            self.lang().kw_default,
            SyntaxHighlight::KeywordColor,
            markup,
            value,
        );
        self.emit.print(self.lang().kw_colon, SyntaxHighlight::NoColor);
        self.emit.note_label();
    }

    fn emit_numeric_case_label(&mut self, value: uintb, size: int4, signed: bool, op: Option<OpId>) {
        self.emit.tag_line();
        self.emit.print(self.lang().kw_case, SyntaxHighlight::KeywordColor);
        self.emit.spaces(1, 0);
        match op {
            Some(op) => {
                if signed {
                    self.push_constant_ir_fmt_sign(value, size, op, display_format::NONE, true);
                } else {
                    self.push_constant_ir(value, size, op);
                }
                self.recurse();
            }
            None => {
                let force_dec = self.context.is_set(modifiers::FORCE_DEC);
                let force_hex = self.context.is_set(modifiers::FORCE_HEX);
                let (print_negsign, value, display_fmt) = resolve_integer_format(
                    value,
                    size,
                    signed,
                    display_format::NONE,
                    force_hex,
                    force_dec,
                );
                let token = format_integer_token(
                    print_negsign,
                    value,
                    display_fmt,
                    size,
                    false,
                    false,
                    true,
                    "",
                );
                self.emit.print(&token, SyntaxHighlight::ConstColor);
            }
        }
        self.emit.print(self.lang().kw_colon, SyntaxHighlight::NoColor);
        self.emit.note_label();
    }

    /// First op of a case block (C++ `FlowBlock::firstOp` → front-leaf basic
    /// block's first op), used only for case-label markup tagging.
    pub(crate) fn case_first_op(&self, fd: &Funcdata, caseblk: BlockId) -> Option<OpId> {
        let front = fd.sblocks_ref().get_front_leaf(caseblk)?;
        let bb = fd.sblocks_ref().sub_block(front, 0)?;
        fd.bb_op_head(bb)
    }

    /// Any op tag in a case block (fallback for markup when the block is empty).
    pub(crate) fn any_op(&self, fd: &Funcdata, caseblk: BlockId) -> Option<OpId> {
        self.case_first_op(fd, caseblk)
    }

    /// The byte-size of the switch variable (C++ `getSwitchType()` size), used to
    /// format the case-label constant.  Resolved from the BRANCHIND's `in0`.
    pub(crate) fn switch_var_size(&self, fd: &Funcdata, blk: BlockId) -> int4 {
        let jt_index = match fd.sblocks_ref().block(blk).switch_jt_index() {
            Some(j) => j,
            None => return 4,
        };
        let indop = match fd.get_jump_table(jt_index as int4).get_indirect_op() {
            Some(op) => op,
            None => return 4,
        };
        fd.obank()
            .get(indop)
            .and_then(|o| o.get_in(0))
            .and_then(|vn| fd.vbank().get(vn))
            .map(|v| v.get_size())
            .unwrap_or(4)
    }

    /// C++ `PrintC::emitBlockGoto` (printc.cc:2915): emit the block's body
    /// (no_branch) then the trailing `goto`/`break`/`continue` statement.
    ///
    /// `BlockGoto::gotoPrints` is honoured under option `gotonext`
    /// ([`goto_rewrites`](PrintC::goto_rewrites)); off, the goto is emitted whenever
    /// a target is present.
    fn emit_block_goto(&mut self, fd: &Funcdata, arch: &Architecture, blk: BlockId) {
        self.emit_block_goto_from(fd, arch, blk, 0);
    }

    /// `emit_block_goto`, printing the body list from its `skip`th block when
    /// `skip > 0` (the rest of a switch arm whose leading switches merged).
    fn emit_block_goto_from(&mut self, fd: &Funcdata, arch: &Architecture, blk: BlockId, skip: usize) {
        self.context.push_mod();
        self.context.set_mod(modifiers::NO_BRANCH);
        let inner = fd.sblocks_ref().block(blk).get_block(0);
        if skip > 0 {
            let list = fd.sblocks_ref().block(inner).get_list().to_vec();
            self.emit_block_list(fd, arch, &list[skip..]);
        } else {
            self.emit_block(fd, arch, inner);
        }
        self.context.pop_mod();
        if self.goto_rewrites.silent.contains(&blk) {
            self.flush_eol_warnings();
            return;
        }
        if let Some(target) = fd.sblocks_ref().block(blk).get_goto_target() {
            self.emit.tag_line();
            let gototype = self.goto_rewrites.gototype(blk, fd.sblocks_ref().block(blk).get_goto_type());
            self.emit_goto_statement(fd, inner, target, gototype);
            // (kuna warnstyle, DIV-39) pending block warnings land after the
            // trailing goto/break/continue.
            self.flush_eol_warnings();
        }
    }

    /// C++ `PrintC::emitForLoop` (printc.cc:3106): emit a `for (init; cond; iter)`
    /// header (with the init/iterate statements hoisted out of the body) followed
    /// by the loop body.  Reached from [`emit_block_while_do`] when the whiledo
    /// node carries an `iterateOp` (set by `Funcdata::finalize_forloop_*`).
    fn emit_for_loop(&mut self, fd: &Funcdata, arch: &Architecture, blk: BlockId) {
        self.context.push_mod();
        self.context.unset_mod(modifiers::NO_BRANCH | modifiers::ONLY_BRANCH);
        // emitAnyLabelStatement(bl): hoist the loop-head label to its own line
        // above the `for` (it was marked f_label_bumpup, so the inline
        // emit_block_copy suppresses it).
        self.emit_any_label_statement(fd, blk);
        let cond_block = fd.sblocks_ref().block(blk).get_block(0);
        self.emit_comment_block_tree(fd, cond_block);
        self.emit.tag_line();
        self.emit.tag_op(self.lang().kw_for, SyntaxHighlight::KeywordColor, &MarkupRef::none());
        self.emit.spaces(1, 0);
        let id1 = self.emit.open_paren(crate::printlanguage::OPEN_PAREN, 0);
        self.context.push_mod();
        self.context.set_mod(modifiers::COMMA_SEPARATE);
        // Emit the (optional) initializer statement.
        if let Some(op) = fd.sblocks_ref().block(blk).get_initialize_op() {
            let id3 = self.emit.begin_statement(&MarkupRef::none());
            self.emit_expression_ir(fd, arch, op);
            self.emit.end_statement(id3);
        }
        self.emit.print(self.lang().kw_semicolon, SyntaxHighlight::NoColor);
        self.emit.spaces(1, 0);
        // Emit the conditional statement (the condition block, comma-separated).
        self.context.push_mod();
        self.context.set_mod(modifiers::LOOP_CONDITION);
        self.emit_block(fd, arch, cond_block);
        self.context.pop_mod();
        self.emit.print(self.lang().kw_semicolon, SyntaxHighlight::NoColor);
        self.emit.spaces(1, 0);
        // Emit the iterator statement.
        if let Some(op) = fd.sblocks_ref().block(blk).get_iterate_op() {
            let id4 = self.emit.begin_statement(&MarkupRef::none());
            self.emit_expression_ir(fd, arch, op);
            self.emit.end_statement(id4);
        }
        self.context.pop_mod();
        self.emit.close_paren(crate::printlanguage::CLOSE_PAREN, id1);
        let indent =
            self.emit.open_brace_indent(self.lang().kw_open_curly, self.output_brace(self.options.brace_loop));
        // (kuna warnstyle, DIV-39) condition-attached warnings land after the
        // `for (...) {` header brace.
        self.flush_eol_warnings();
        self.context.set_mod(modifiers::NO_BRANCH); // Don't print goto at bottom of clause
        let id2 = self.emit.begin_block(0);
        self.emit_block(fd, arch, fd.sblocks_ref().block(blk).get_block(1));
        self.emit.end_block(id2);
        self.emit.close_brace_indent(self.lang().kw_close_curly, indent);
        self.context.pop_mod();
    }

    /// C++ `PrintC::emitBlockWhileDo` (printc.cc:3150): the top-tested loop.
    /// Block 0 is the condition, block 1 the body.  When the loop carries an
    /// `iterateOp` (recorded by the for-loop reroll), it is emitted as a `for`
    /// loop ([`emit_for_loop`]); otherwise the plain `while` form is emitted.
    fn emit_block_while_do(&mut self, fd: &Funcdata, arch: &Architecture, blk: BlockId) {
        match self.lang().forms.while_loop {
            crate::kuna_lang::WhileForm::CParenWhile => self.emit_block_while_do_c(fd, arch, blk),
            crate::kuna_lang::WhileForm::GoForCondition => self.emit_block_while_go(fd, arch, blk),
            crate::kuna_lang::WhileForm::RustBareWhile => {
                self.emit_block_while_do_rust(fd, arch, blk)
            }
        }
    }

    fn emit_block_while_do_c(&mut self, fd: &Funcdata, arch: &Architecture, blk: BlockId) {
        if fd.sblocks_ref().block(blk).get_iterate_op().is_some() {
            self.emit_for_loop(fd, arch, blk);
            return;
        }
        if let Some(fold) = (self.options.loop_exit_cond != crate::kuna_loopexitcond::LoopExitCond::Off)
            .then(|| self.while_exit_fold(fd, blk))
            .flatten()
        {
            self.emit_exit_fold_loop(fd, arch, blk, fold); // (kuna loopexitcond)
            return;
        }
        // whiledo block NEVER prints the final branch.
        self.context.push_mod();
        self.context.unset_mod(modifiers::NO_BRANCH | modifiers::ONLY_BRANCH);
        // emitAnyLabelStatement(bl) (printc.cc:3146): hoist the loop-head label
        // above the `while` (suppressed inline via f_label_bumpup).
        self.emit_any_label_statement(fd, blk);
        let cond_block = fd.sblocks_ref().block(blk).get_block(0);
        let indent;
        if fd.sblocks_ref().block(blk).has_overflow_syntax() {
            // Renders: while( true ) { conditionbody...; break-on-branch }
            self.emit.tag_line();
            self.emit.tag_op(self.lang().kw_while, SyntaxHighlight::KeywordColor, &MarkupRef::none());
            let id1 = self.emit.open_paren(crate::printlanguage::OPEN_PAREN, 0);
            self.emit.spaces(1, 0);
            self.emit.print(self.lang().kw_true, SyntaxHighlight::ConstColor);
            self.emit.spaces(1, 0);
            self.emit.close_paren(crate::printlanguage::CLOSE_PAREN, id1);
            indent = self.emit.open_brace_indent(self.lang().kw_open_curly, self.output_brace(self.options.brace_loop));
            self.context.push_mod();
            self.context.set_mod(modifiers::NO_BRANCH);
            self.emit_block(fd, arch, cond_block);
            self.context.pop_mod();
            self.emit.tag_line();
            self.emit.tag_op(self.lang().kw_if, SyntaxHighlight::KeywordColor, &MarkupRef::none());
            self.emit.spaces(1, 0);
            self.context.push_mod();
            self.context.set_mod(modifiers::ONLY_BRANCH);
            self.emit_block(fd, arch, cond_block);
            self.context.pop_mod();
            self.emit.spaces(1, 0);
            self.emit_goto_statement(fd, cond_block, cond_block, crate::block::block_flags::f_break_goto);
        } else {
            // Renders: while(condition) { ... }
            self.emit_comment_block_tree(fd, cond_block);
            self.emit.tag_line();
            self.emit.tag_op(self.lang().kw_while, SyntaxHighlight::KeywordColor, &MarkupRef::none());
            self.emit.spaces(1, 0);
            let id1 = self.emit.open_paren(crate::printlanguage::OPEN_PAREN, 0);
            self.context.push_mod();
            self.context.set_mod(modifiers::COMMA_SEPARATE | modifiers::LOOP_CONDITION);
            self.emit_block(fd, arch, cond_block);
            self.context.pop_mod();
            self.emit.close_paren(crate::printlanguage::CLOSE_PAREN, id1);
            indent = self.emit.open_brace_indent(self.lang().kw_open_curly, self.output_brace(self.options.brace_loop));
            // (kuna warnstyle, DIV-39) condition-attached warnings land after
            // the `while (cond) {` header brace.
            self.flush_eol_warnings();
        }
        self.context.set_mod(modifiers::NO_BRANCH); // don't print goto at bottom of clause
        let id2 = self.emit.begin_block(0);
        self.emit_block(fd, arch, fd.sblocks_ref().block(blk).get_block(1));
        self.emit.end_block(id2);
        self.emit.close_brace_indent(self.lang().kw_close_curly, indent);
        self.context.pop_mod();
    }

    /// C++ `PrintC::emitBlockDoWhile` (printc.cc:3217): the bottom-tested loop.
    /// `do { block0-body } while (block0-branch);`.
    fn emit_block_do_while(&mut self, fd: &Funcdata, arch: &Architecture, blk: BlockId) {
        match self.lang().forms.do_while {
            crate::kuna_lang::DoWhileForm::CDoWhile => self.emit_block_do_while_c(fd, arch, blk),
            crate::kuna_lang::DoWhileForm::GoBottomTest => self.emit_block_do_while_go(fd, arch, blk),
            crate::kuna_lang::DoWhileForm::RustLoopBreakIf => {
                self.emit_block_do_while_rust(fd, arch, blk)
            }
        }
    }

    fn emit_block_do_while_c(&mut self, fd: &Funcdata, arch: &Architecture, blk: BlockId) {
        if let Some(&st) = self.for_steps.get(&blk) {
            self.emit_block_do_while_for(fd, arch, blk, st); // (kuna forstep)
            return;
        }
        if self.loop_tests.top.contains(&blk) {
            self.emit_block_do_while_top(fd, arch, blk); // (kuna looptest)
            return;
        }
        let lec = self.options.loop_exit_cond;
        if let Some(fold) = lec
            .folds_tail(fd)
            .then(|| self.do_while_tail_fold(fd, blk))
            .flatten()
            .filter(|fold| !lec.tail_after_call_only(fd) || self.tail_follows_call(fd, fold))
        {
            self.emit_tail_fold_loop(fd, arch, blk, fold); // (kuna loopexitcond tail)
            return;
        }
        if let Some(fold) = (self.options.loop_exit_cond != crate::kuna_loopexitcond::LoopExitCond::Off)
            .then(|| self.nested_retry_fold(fd, blk))
            .flatten()
        {
            self.emit_tail_fold_loop(fd, arch, blk, fold); // (kuna loopexitcond)
            return;
        }
        if let Some(fold) = (self.options.loop_exit_cond != crate::kuna_loopexitcond::LoopExitCond::Off)
            .then(|| self.do_while_exit_fold(fd, blk))
            .flatten()
        {
            self.emit_exit_fold_loop(fd, arch, blk, fold); // (kuna loopexitcond)
            return;
        }
        // dowhile block NEVER prints the final branch.
        self.context.push_mod();
        self.context.unset_mod(modifiers::NO_BRANCH | modifiers::ONLY_BRANCH);
        // emitAnyLabelStatement(bl) (printc.cc:3208): hoist the loop-head label
        // above the `do` (suppressed inline via f_label_bumpup).
        self.emit_any_label_statement(fd, blk);
        self.emit.tag_line();
        self.emit.print(self.lang().kw_do, SyntaxHighlight::KeywordColor);
        let id = self.emit.open_brace_indent(self.lang().kw_open_curly, self.output_brace(self.options.brace_loop));
        let body = fd.sblocks_ref().block(blk).get_block(0);
        self.context.push_mod();
        let id2 = self.emit.begin_block(0);
        self.context.set_mod(modifiers::NO_BRANCH);
        self.emit_block(fd, arch, body);
        self.emit.end_block(id2);
        self.context.pop_mod();
        self.emit.close_brace_indent(self.lang().kw_close_curly, id);
        self.emit.spaces(1, 0);
        self.emit.tag_op(self.lang().kw_while, SyntaxHighlight::KeywordColor, &MarkupRef::none());
        self.emit.spaces(1, 0);
        self.context.set_mod(modifiers::ONLY_BRANCH | modifiers::LOOP_CONDITION);
        self.emit_block(fd, arch, body);
        self.emit.print(self.lang().kw_semicolon, SyntaxHighlight::NoColor);
        // (kuna warnstyle, DIV-39) body/condition warnings still pending land
        // at the end of the `} while (cond);` line.
        self.flush_eol_warnings();
        self.context.pop_mod();
    }

    /// C++ `PrintC::emitBlockInfLoop` (printc.cc:3246): the infinite loop.
    /// Render the unconditional body using the configured C loop spelling.
    fn emit_block_inf_loop(&mut self, fd: &Funcdata, arch: &Architecture, blk: BlockId) {
        match self.lang().forms.inf_loop {
            crate::kuna_lang::InfLoopForm::CDoWhileTrue => {
                self.emit_block_inf_loop_c(fd, arch, blk)
            }
            crate::kuna_lang::InfLoopForm::RustLoop => self.emit_block_inf_loop_rust(fd, arch, blk),
            crate::kuna_lang::InfLoopForm::GoFor => self.emit_block_inf_loop_go(fd, arch, blk),
        }
    }

    fn emit_block_inf_loop_c(&mut self, fd: &Funcdata, arch: &Architecture, blk: BlockId) {
        if let Some(fold) = (self.options.loop_exit_cond != crate::kuna_loopexitcond::LoopExitCond::Off)
            .then(|| self.inf_exit_fold(fd, blk))
            .flatten()
        {
            self.emit_exit_fold_loop(fd, arch, blk, fold); // (kuna loopexitcond)
            return;
        }
        self.context.push_mod();
        self.context.unset_mod(modifiers::NO_BRANCH | modifiers::ONLY_BRANCH);
        // Hoist the loop-head label above the loop header.
        self.emit_any_label_statement(fd, blk);
        self.emit.tag_line();
        if self.options.inf_loop_top {
            self.emit_inf_loop_condition();
        } else {
            self.emit.print(self.lang().kw_do, SyntaxHighlight::KeywordColor);
        }
        let id = self.emit.open_brace_indent(self.lang().kw_open_curly, self.output_brace(self.options.brace_loop));
        let body = fd.sblocks_ref().block(blk).get_block(0);
        let id1 = self.emit.begin_block(0);
        self.emit_block(fd, arch, body);
        self.emit.end_block(id1);
        self.emit.close_brace_indent(self.lang().kw_close_curly, id);
        if !self.options.inf_loop_top {
            self.emit.spaces(1, 0);
            self.emit_inf_loop_condition();
            self.emit.print(self.lang().kw_semicolon, SyntaxHighlight::NoColor);
        }
        self.flush_eol_warnings();
        self.context.pop_mod();
    }

    fn emit_inf_loop_condition(&mut self) {
        self.emit.tag_op(self.lang().kw_while, SyntaxHighlight::KeywordColor, &MarkupRef::none());
        let id = self.emit.open_paren(crate::printlanguage::OPEN_PAREN, 0);
        self.emit.spaces(1, 0);
        self.emit.print(self.lang().kw_true, SyntaxHighlight::ConstColor);
        self.emit.spaces(1, 0);
        self.emit.close_paren(crate::printlanguage::CLOSE_PAREN, id);
    }

    /// C++ `PrintC::emitGotoStatement` (printc.cc:2379): a `goto`/`break`/
    /// `continue` statement for an unstructured branch.  The destination label is
    /// the target block's reverse-post index (`LAB_<index>` — full address-based
    /// label naming is the label/naming layer).
    pub(crate) fn emit_goto_statement(
        &mut self,
        fd: &Funcdata,
        _src: BlockId,
        target: BlockId,
        gototype: uint4,
    ) {
        use crate::block::block_flags;
        let id = self.emit.begin_statement(&MarkupRef::none());
        match gototype {
            x if x == block_flags::f_break_goto => {
                self.emit.print(self.lang().kw_break, SyntaxHighlight::KeywordColor);
            }
            x if x == block_flags::f_continue_goto => {
                self.emit.print(self.lang().kw_continue, SyntaxHighlight::KeywordColor);
            }
            _ => match self.lang().forms.goto {
                crate::kuna_lang::GotoForm::CGoto => {
                    self.emit.print(self.lang().kw_goto, SyntaxHighlight::KeywordColor);
                    self.emit.spaces(1, 0);
                    self.emit_label(fd, target);
                }
                crate::kuna_lang::GotoForm::Unrepresentable => {
                    self.emit_unrepresentable_goto(fd, target);
                }
            },
        }
        self.emit.print(self.lang().kw_semicolon, SyntaxHighlight::NoColor);
        self.emit.end_statement(id);
    }

    /// The op-list walk shared by `emitBlockCopy`/`emitBlockBasic` (C++
    /// `PrintC::emitBlockBasic`, printc.cc:2827).  `bblocks` selects which arena
    /// holds the basic block (a `BlockCopy` points into `bblocks`).
    /// (kuna `chainassoc`) The branch of condition leaf `blk` when it is the
    /// only op [`emit_basic_block_ops`](Self::emit_basic_block_ops) prints there
    /// under `comma_separate`.
    pub(crate) fn chain_leaf_branch(&self, fd: &Funcdata, blk: BlockId) -> Option<OpId> {
        let node = fd.sblocks_ref().block(blk);
        if node.get_type() != crate::block::BlockType::Copy || self.loop_tests.hidden.contains(&blk) {
            return None;
        }
        let mut branch = None;
        let mut cur = fd.bb_op_head(node.get_copy()?);
        while let Some(inst) = cur {
            cur = fd.bb_op_next(inst);
            let Some(o) = fd.obank().get(inst) else { continue };
            if self.is_suppressed_statement(fd, inst)
                || Some(inst) == self.void_tail_return
                || Some(inst) == self.tailform_skip
                || self.select_skip.contains(&inst)
                || o.code() == OpCode::CPUI_BRANCH
            {
                continue;
            }
            if o.get_out().is_some_and(|out| {
                fd.vbank().get(out).is_some_and(|v| v.is_implied())
                    && !(self.out_lang == crate::kuna_lang::OutLang::C
                        && crate::kuna_stackbytes::materializes(fd, inst))
            }) {
                continue;
            }
            if o.code() != OpCode::CPUI_CBRANCH || branch.is_some() {
                return None;
            }
            branch = Some(inst);
        }
        branch
    }

    /// (kuna `loopexitcond`) The ops leaf `blk` prints, in order, when the last
    /// is its CBRANCH: the walk of [`chain_leaf_branch`](Self::chain_leaf_branch).
    pub(crate) fn leaf_printed_ops(&self, fd: &Funcdata, blk: BlockId) -> Option<Vec<OpId>> {
        let ops = self.leaf_ops(fd, blk)?;
        ops.last().and_then(|&l| fd.obank().get(l)).filter(|o| o.code() == OpCode::CPUI_CBRANCH)?;
        Some(ops)
    }

    /// (kuna `loopexitcond`) The ops leaf `blk` prints, in order; a CBRANCH
    /// can only be the last.
    pub(crate) fn leaf_ops(&self, fd: &Funcdata, blk: BlockId) -> Option<Vec<OpId>> {
        let node = fd.sblocks_ref().block(blk);
        if node.get_type() != crate::block::BlockType::Copy || self.loop_tests.hidden.contains(&blk) {
            return None;
        }
        let mut ops = Vec::new();
        let mut cur = fd.bb_op_head(node.get_copy()?);
        while let Some(inst) = cur {
            cur = fd.bb_op_next(inst);
            let Some(o) = fd.obank().get(inst) else { continue };
            if self.is_suppressed_statement(fd, inst)
                || Some(inst) == self.void_tail_return
                || Some(inst) == self.tailform_skip
                || self.select_skip.contains(&inst)
                || o.code() == OpCode::CPUI_BRANCH
            {
                continue;
            }
            if o.get_out().is_some_and(|out| {
                fd.vbank().get(out).is_some_and(|v| v.is_implied())
                    && !(self.out_lang == crate::kuna_lang::OutLang::C
                        && crate::kuna_stackbytes::materializes(fd, inst))
            }) {
                continue;
            }
            if ops.last().is_some_and(|&l| fd.obank().get(l).is_some_and(|p| p.code() == OpCode::CPUI_CBRANCH)) {
                return None;
            }
            ops.push(inst);
        }
        Some(ops)
    }

    fn emit_basic_block_ops(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        bb: BlockId,
        bblocks: bool,
    ) {
        // commsorter.setupBlockList(bb) (printc.cc:2833): the comment walk window
        // for this basic block.  The index is the *bblocks* BlockBasic's index
        // (the sblocks node is a BlockCopy mirror, so resolve through `copy`).
        let bb_index = if bblocks {
            fd.bblocks_ref().block(bb).get_index()
        } else {
            sblocks_basic_block_index(fd, bb)
        };
        self.commsorter.setup_block_list(bb_index);
        // only_branch: print only the block's branch instruction (CBRANCH).
        if self.context.is_set(modifiers::ONLY_BRANCH) {
            let last = if bblocks { fd.bb_op_tail(bb) } else { sblocks_basic_tail(fd, bb) };
            if let Some(inst) = last {
                if fd.obank().get(inst).map(|o| o.is_branch()).unwrap_or(false) {
                    self.emit_expression_ir(fd, arch, inst);
                }
            }
            return;
        }
        let mut separator = false;
        // (kuna `truthycond ptrchain`) A chain clause that prints statements is a
        // comma expression: its branch is no longer the `&&`/`||` operand.
        let chain_clause =
            self.context.is_set(modifiers::CHAIN_OPERAND) && self.context.is_set(modifiers::COMMA_SEPARATE);
        if chain_clause {
            self.context.push_mod();
        }
        let mut cur = if bblocks { fd.bb_op_head(bb) } else { sblocks_basic_head(fd, bb) };
        while let Some(inst) = cur {
            if crate::decompile_drive::deadline_passed_in("rendering C") {
                break;
            }
            cur = fd.bb_op_next(inst);
            let o = match fd.obank().get(inst) {
                Some(o) => o,
                None => continue,
            };
            if self.is_suppressed_statement(fd, inst) {
                continue;
            }
            // (kuna `voidtailreturn`) The function's own trailing bare `return;`.
            // The source it came from just falls off the end of the body, and
            // pyjoern's CFG has no node there, so printing it is both redundant C
            // and a structural divergence.  Elided only when
            // `elidable_void_tail_return` proved it is the LAST statement of a void
            // function reached on exactly one structured path.
            if Some(inst) == self.void_tail_return
                || Some(inst) == self.tailform_skip
                || self.select_skip.contains(&inst)
                || self.store_sinks.iter().any(|sink| sink.store == inst)
                || self.code_pairs.iter().any(|&(_, odd)| odd == inst)
            {
                continue;
            }
            if self.exit_embed.is_some_and(|(stmt, _)| stmt == inst) {
                continue; // (kuna loopexitcond) printed inside the test
            }
            if o.is_branch() {
                if self.context.is_set(modifiers::NO_BRANCH) {
                    continue;
                }
                if o.code() == OpCode::CPUI_BRANCH {
                    continue;
                }
            }
            // Skip ops whose output is an implied varnode (inlined elsewhere).
            if let Some(out) = o.get_out() {
                if fd.vbank().get(out).map(|v| v.is_implied()).unwrap_or(false)
                    && !(self.out_lang == crate::kuna_lang::OutLang::C
                        && (crate::kuna_stackbytes::materializes(fd, inst)
                            || crate::p3_dataflow::kuna_stackalloc::is_scoped_allocation(fd, inst)))
                {
                    continue;
                }
                // (kuna stackguard fold) nor is it assigned.
                if crate::p9_emit::kuna_tlsfold::folds_vn(fd, &self.tls_folds, out) {
                    continue;
                }
            }
            if separator {
                if self.context.is_set(modifiers::COMMA_SEPARATE) {
                    self.emit.print(self.lang().kw_comma, SyntaxHighlight::NoColor);
                    self.emit.spaces(1, 0);
                } else {
                    self.emit_comment_group(fd, Some(inst));
                    self.emit.tag_line();
                }
            } else if !self.context.is_set(modifiers::COMMA_SEPARATE) {
                self.emit_comment_group(fd, Some(inst));
                self.emit.tag_line();
            }
            if chain_clause {
                if separator || !o.is_branch() {
                    self.context.unset_mod(modifiers::CHAIN_OPERAND);
                } else {
                    self.context.set_mod(modifiers::CHAIN_OPERAND);
                }
            }
            if let Some(last) = self.emit_rust_array_init(fd, arch, inst) {
                cur = fd.bb_op_next(last);
            } else if let Some(store) = self.store_sinks.iter().find(|sink| sink.arms.contains(&inst)).map(|sink| sink.store) {
                // (kuna storesink) The arm stores its own value.
                self.sink_value = Some((store, inst));
                self.emit_statement(fd, arch, store);
                self.sink_value = None;
            } else {
                self.emit_statement(fd, arch, inst);
            }
            // (kuna warnstyle, DIV-39) warnings collected for this statement
            // land after its semicolon — but NEVER inside a comma-separated
            // header (`while (...)` / `for (...)` parens), where an inline
            // `// slug` would comment out the rest of the header line
            // (invalid C); those slugs ride to the header's own flush point.
            if !self.context.is_set(modifiers::COMMA_SEPARATE) {
                self.flush_eol_warnings();
            }
            separator = true;
        }
        if chain_clause {
            self.context.pop_mod();
        }
        // emitCommentGroup(None): any remaining comments in the block.
        if !self.context.is_set(modifiers::COMMA_SEPARATE) {
            self.emit_comment_group(fd, None);
            // (kuna warnstyle) trailing warnings — most commonly one attached
            // to this block's suppressed CBRANCH — stay PENDING here: for a
            // condition block the right line is the upcoming `if (cond)`
            // header, whose emitter flushes them.
        }
    }

    /// C++ `PrintC::emitStatement` (printc.cc:2361).
    fn emit_statement(&mut self, fd: &Funcdata, arch: &Architecture, inst: OpId) {
        if let Some(out) = fd.obank().get(inst).and_then(|o| o.get_out()) {
            if crate::p9_emit::kuna_tlsfold::folds_vn(fd, &self.tls_folds, out) {
                return;
            }
        }
        if crate::p3_dataflow::kuna_stackalloc::is_scoped_allocation(fd, inst) {
            let name = self.stack_scope_array_name(fd, inst);
            let markup = self.op_markup(fd, inst);
            let declaration = self.emit.begin_statement(&markup);
            self.emit.print("_Alignas(__BIGGEST_ALIGNMENT__) unsigned char ", SyntaxHighlight::TypeColor);
            self.emit.print(&name, SyntaxHighlight::VarColor);
            self.emit.print("[(", SyntaxHighlight::NoColor);
            let count = fd.obank().get(inst).unwrap().get_in(1).unwrap();
            self.push_stack_alloc_count_ir(fd, arch, count, inst);
            self.recurse();
            // GNU ?: evaluates the request once and avoids introducing VLA UB
            // for a native zero-size reservation. Backing bytes are not bounds.
            self.emit.print(") ?: 1];", SyntaxHighlight::NoColor);
            self.emit.end_statement(declaration);
            self.emit.tag_line();
            if fd.obank().get(inst).and_then(|op| op.get_out())
                .and_then(|out| fd.vbank().get(out)).is_some_and(|node| node.is_implied())
            {
                return;
            }
        }
        if self.return_as_break && fd.obank().get(inst).is_some_and(|o| o.code() == OpCode::CPUI_RETURN) {
            let markup = self.op_markup(fd, inst);
            let id = self.emit.begin_statement(&markup);
            self.emit.tag_op(self.lang().kw_break, SyntaxHighlight::KeywordColor, &markup);
            self.emit.end_statement(id);
            self.emit.print(self.lang().kw_semicolon, SyntaxHighlight::NoColor);
            return;
        }
        if fd.obank().get(inst).is_some_and(|o| o.code() == OpCode::CPUI_RETURN) {
            if let Some((None, sel, two)) = self.select_site(fd, arch, inst) {
                if self.emit_select_return(fd, arch, inst, sel, two) {
                    return;
                }
            }
        }
        // C++ `emit->beginStatement(inst)`: the statement's root op — `opref =
        // inst->getTime()`, the `<ast>` `<seqnum uniq>` a client clicks to.
        let stmt_markup = self.op_markup(fd, inst);
        let id = self.emit.begin_statement(&stmt_markup);
        self.emit_expression_ir(fd, arch, inst);
        self.emit.end_statement(id);
        if !self.context.is_set(modifiers::COMMA_SEPARATE) {
            self.emit.print(self.lang().kw_semicolon, SyntaxHighlight::NoColor);
        }
    }

    /// (kuna) The loop-counter / address-tied store-brake seam for
    /// [`Self::emit_inplace_op`]: when `op` is a `CPUI_COPY` of an IMPLIED
    /// two-input value, answer that value's defining op and its two inputs, so
    /// the in-place render can be decided on the arithmetic rather than on the
    /// store that survived on top of it.  `None` for every other shape, which
    /// leaves upstream's behaviour untouched.
    fn inplace_through_copy(
        &self,
        fd: &Funcdata,
        opc: OpCode,
        in0: Option<VarnodeId>,
        num_input: int4,
    ) -> Option<(OpId, VarnodeId, VarnodeId)> {
        if opc != OpCode::CPUI_COPY || num_input != 1 {
            return None;
        }
        let src = in0?;
        let srcvn = fd.vbank().get(src)?;
        if !srcvn.is_implied() {
            return None;
        }
        let def = fd.obank().get(srcvn.get_def()?)?;
        if def.num_input() != 2 {
            return None;
        }
        Some((srcvn.get_def()?, def.get_in(0)?, def.get_in(1)?))
    }

    /// C++ `PrintC::emitInplaceOp` (printc.cc, directly above `emitExpression`;
    /// gated by the `option_inplace_ops` head at printc.cc:2546 which upstream
    /// never wires beyond the flag — ported here as the flag's consumer,
    /// default-on per kuna DIV-36).
    ///
    /// When the statement is `out = out OP y` — a two-input integer op whose
    /// first input is the SAME high-level variable as the output — render the
    /// C compound-assignment form `out OP= y` instead.  Returns `true` when the
    /// in-place form was emitted (the caller stops), `false` to fall through to
    /// the ordinary `out = expr` render.
    ///
    /// Faithful to the upstream shape: the token map covers the ten integer
    /// ops with `OP=` tokens (printc.cc:62-71); the identity test is HighVariable
    /// equality (same high ⇒ same printed name); `in0` is pushed with
    /// `pushVnExplicit` (never expanded), `in1` with the ordinary `pushVn`.
    fn emit_inplace_op(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) -> bool {
        let (opc, out, in0, in1, num_input) = match fd.obank().get(op) {
            Some(o) => (o.code(), o.get_out(), o.get_in(0), o.get_in(1), o.num_input()),
            None => return false,
        };
        // (kuna) See through a surviving store: the loop-counter brake keeps
        // the address-tied `COPY` that writes a loop counter back to its frame
        // slot, so the statement's root op is that `COPY` and the arithmetic
        // hangs off it as an implied expression -- `out = out OP y` reaches here
        // as `out = COPY(t)` with `t = out OP y`.  Render it from the inner op,
        // which is what upstream would have seen had the copy been propagated.
        // Only an IMPLIED input qualifies: an explicit one has a name of its own
        // and the statement really is `out = <that name>`.
        let stmt = op;
        let (opc, in0, in1, num_input, op) = match self.inplace_through_copy(fd, opc, in0, num_input) {
            Some((inner_op, i0, i1)) => (
                fd.obank().get(inner_op).map(|o| o.code()).unwrap_or(opc),
                Some(i0),
                Some(i1),
                2,
                inner_op,
            ),
            None => (opc, in0, in1, num_input, op),
        };
        let tok: &'static OpToken = match opc {
            OpCode::CPUI_INT_MULT => &tokens::MULTEQUAL,
            OpCode::CPUI_INT_DIV | OpCode::CPUI_INT_SDIV => &tokens::DIVEQUAL,
            OpCode::CPUI_INT_REM | OpCode::CPUI_INT_SREM => &tokens::REMEQUAL,
            OpCode::CPUI_INT_ADD => &tokens::PLUSEQUAL,
            OpCode::CPUI_INT_SUB => &tokens::MINUSEQUAL,
            OpCode::CPUI_INT_LEFT => &tokens::LEFTEQUAL,
            OpCode::CPUI_INT_RIGHT | OpCode::CPUI_INT_SRIGHT => &tokens::RIGHTEQUAL,
            OpCode::CPUI_INT_AND => &tokens::ANDEQUAL,
            OpCode::CPUI_INT_OR => &tokens::OREQUAL,
            OpCode::CPUI_INT_XOR => &tokens::XOREQUAL,
            _ => return false,
        };
        if num_input != 2 {
            return false;
        }
        if self.out_lang == crate::kuna_lang::OutLang::Rust && !self.options.nocasts
            && (self.rust_wrapping_plan(fd, arch, op).is_some()
                || crate::kuna_rustsigned::plan(fd, op).is_some()
                || self.rust_integer_binary_plan(fd, arch, op).is_some())
        {
            return false;
        }
        let (out, in0, in1) = match (out, in0, in1) {
            (Some(a), Some(b), Some(c)) => (a, b, c),
            _ => return false,
        };
        // C++ `op->getOut()->getHigh() != vn->getHigh()` — pre-merge Nones never
        // fold (a None high is "not the same variable").
        let out_high = fd.vbank().get(out).and_then(|v| v.get_high());
        let in0_high = fd.vbank().get(in0).and_then(|v| v.get_high());
        match (out_high, in0_high) {
            (Some(a), Some(b)) if a == b => {}
            _ => return false,
        }
        if self.rt_ctx.ccarm && self.out_lang == crate::kuna_lang::OutLang::C && super::kuna_wideword::involves(fd, op) {
            return false;
        }
        if self.word_excess(fd, op).is_some() || self.word_read_excess(fd, arch, in0).is_some() {
            return false;
        }
        // `r[2] >>= 3` has no place for the cast that keeps the sign of an element or a field.
        let is_cast = |(_, walk): (String, PartialWalk)| walk.finalcast.is_some() && !walk.stack.is_empty();
        if super::kuna_piecesign::reads_sign(opc) && self.piece_walk(fd, arch, in0, op, 0, true).is_some_and(is_cast) {
            return false;
        }
        // Compound assignment cannot guard an overshift or cast its signed shiftee.
        if opc == OpCode::CPUI_INT_LEFT
            && self.out_lang == crate::kuna_lang::OutLang::C
            && !self.context.is_set(modifiers::NEGATETOKEN)
            && (crate::p9_emit::kuna_armregistershift::plan_arm_register_lsl(fd, arch, op)
                .is_some()
                || crate::p9_emit::kuna_armconstantshift::plan_arm_constant_lsl(fd, arch, op)
                    .or_else(|| self.fixed64_shift_plan(fd, arch, op))
                    .is_some())
        {
            return false;
        }
        if self.out_lang == crate::kuna_lang::OutLang::C
            && self.widened_add_plan(fd, arch, op).is_some() { return false; }
        // `a += b` computes in the type of `a`.
        if self.wrapping_type(fd, arch, op).is_some() || self.calls_helper(fd, op) {
            return false;
        }
        if opc == OpCode::CPUI_INT_MULT && self.narrow_multiply_plan(fd, arch, op).is_some() {
            return false;
        }
        // (kuna) `x += -c` reads poorly: when the INT_ADD addend is a plain
        // negative signed constant (no equate/display override, not char-typed,
        // not the unnegatable type minimum), render `x -= c` with the negated
        // magnitude instead.  The dataflow canonicalizes `sub x, c` into
        // INT_ADD(x, -c), so this restores the source's subtraction form.
        if opc == OpCode::CPUI_INT_ADD {
            if let Some(v) = fd.vbank().get(in1) {
                if v.is_constant() && fd.vn_high_display_format(in1) == 0 {
                    let ct = fd.vn_type_read_facing(in1, op);
                    let sz = v.get_size();
                    let mask = calc_mask(sz);
                    let val = v.get_offset() & mask;
                    let topbit = (mask >> 1) + 1;
                    if ct.get_metatype() == crate::dtype::type_metatype::TYPE_INT
                        && !ct.is_char_print()
                        && !ct.is_enum_type()
                        && (val & topbit) != 0
                        && val != topbit
                    {
                        let mag = (!val).wrapping_add(1) & mask;
                        self.push_op(&tokens::MINUSEQUAL, Some(op_key(op)));
                        let (lhs, lhs_op) = self.inplace_target(fd, (in0, op), (out, stmt));
                        self.push_vn_explicit_ir(fd, arch, lhs, lhs_op);
                        self.push_constant_ir_fmt_sign(mag, sz, op, 0, true);
                        return true;
                    }
                }
            }
        }
        self.push_op(tok, Some(op_key(op)));
        let (lhs, lhs_op) = self.inplace_target(fd, (in0, op), (out, stmt));
        self.push_vn_explicit_ir(fd, arch, lhs, lhs_op);
        if !self.push_mmio_mask(op, in1) {
            self.push_vn_ir(fd, arch, in1, op);
        }
        true
    }

    /// The varnode an in-place `out OP= y` renders on its left, with the op it
    /// renders against: `in0` as its op reads it, unless it covers only part of
    /// its mapped symbol, whose read form is a cast (`(int)origin`) and not an
    /// lvalue; the statement's output then renders the store form an ordinary
    /// assignment uses (`*(int *)&origin`).
    fn inplace_target(
        &self,
        fd: &Funcdata,
        read: (VarnodeId, OpId),
        write: (VarnodeId, OpId),
    ) -> (VarnodeId, OpId) {
        let partial = fd.vbank().get(read.0).is_some_and(|v| {
            v.get_high()
                .and_then(|high| self.emitted_high_symbol(fd, high))
                .and_then(|(_, off, ty)| ty.map(|ty| off > 0 || v.get_size() < ty.get_size()))
                .unwrap_or(false)
        });
        if partial { write } else { read }
    }

    /// C++ `PrintC::emitExpression` (printc.cc:2544): if the op has an output,
    /// open an assignment to it, then push the op's expression and recurse.
    pub(crate) fn emit_expression_ir(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) {
        if self.rt_ctx.go_pair_types.is_some() && self.emit_go_pair_assignment(fd, arch, op) { return; }
        if self.out_lang == crate::kuna_lang::OutLang::C && crate::kuna_varargsave::is_va_start(fd, op) {
            self.push_va_start_ir(fd, arch, op);
            return;
        }
        if self.out_lang == crate::kuna_lang::OutLang::C {
            if let Some((out, piece)) = crate::kuna_stackbytes::native_word(fd, op) {
                // The merged low half already names the destination. Print
                // its extraction from the original scalar, not a self-copy.
                self.push_op(&tokens::ASSIGNMENT, Some(op_key(op)));
                self.push_vn_explicit_ir(fd, arch, out, op);
                self.op_push_ir(fd, arch, piece, Some(op));
                return;
            }
            if let Some(assignment) = crate::kuna_stackbytes::assignment(fd, op) {
                self.emit_byte_assignment_ir(fd, arch, op, assignment);
                return;
            }
            if let Some(assignment) = crate::p9_emit::kuna_stackassign::assignment(fd, op) {
                self.emit_storage_assignment_ir(fd, arch, op, assignment);
                return;
            }
        }
        if self.out_lang == crate::kuna_lang::OutLang::C {
            if let Some(assignment) = self.local_array_assignment(fd, arch, op) {
                self.emit_storage_assignment_ir(fd, arch, op, assignment);
                return;
            }
        }
        if self.emit_wide_copy(fd, arch, op) {
            return;
        }
        if self.options.bytearray_c && self.emit_bytearray_store(fd, arch, op) {
            return;
        }
        // C++ `if (option_inplace_ops && emitInplaceOp(op)) return;`
        // (printc.cc:2546) — the in-place `OP=` render, kuna DIV-36 default-on
        // (`option inplaceops off` restores the upstream `out = out OP y` form).
        // Applied to standalone `;`-terminated statements only: comma contexts
        // (for-loop headers, condition-block side effects) keep the upstream
        // `out = out OP y` form, so `for (...; i = i + 1)` renders unchanged.
        if self.out_lang != crate::kuna_lang::OutLang::Go
            && self.options.inplace_ops
            && !self.context.is_set(modifiers::COMMA_SEPARATE)
            && !self.tasking_idioms.is_call(op)
            && self.emit_inplace_op(fd, arch, op)
        {
            return;
        }
        // C++ special-printing dispatch (printc.cc:2547-2566): a STORE/INSERT
        // marked by the bitfield transforms renders as `ptr->field = value`
        // (the constructor and SUBPIECE special-print arms are other surfaces).
        if fd.obank().get(op).map(|o| o.does_special_printing()).unwrap_or(false) {
            match fd.obank().get(op).map(|o| o.code()) {
                Some(OpCode::CPUI_STORE) => {
                    self.emit_bitfield_store(fd, arch, op);
                    return;
                }
                Some(OpCode::CPUI_INSERT) => {
                    self.emit_bitfield_expression(fd, arch, op);
                    return;
                }
                // CPUI_SUBPIECE: don't modify printing here (printc.cc:2561).
                // The constructor arm and any other special-print op are other
                // surfaces; fall through to the normal render.
                _ => {}
            }
        }
        if let Some((Some(out), sel, _)) = self.select_site(fd, arch, op) {
            let cast = !self.options.nocasts
                && crate::p9_emit::kuna_pointerstorecast::target(fd, op, || self.partial_piece_type(fd, arch, out, op, -1))
                    .is_some();
            if !cast && self.emit_select_assignment(fd, arch, op, out, sel) {
                return;
            }
        }
        self.push_assignment_ir(fd, arch, op);
    }

    /// The generic `out = expression` push of `op` (`expression` alone for an
    /// op with no output).
    pub(crate) fn push_assignment_ir(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) {
        let outvn = fd.obank().get(op).and_then(|o| o.get_out());
        if let Some(out) = outvn {
            self.push_op(&tokens::ASSIGNMENT, Some(op_key(op)));
            self.push_vn_explicit_ir(fd, arch, out, op);
        }
        let storage_cast = (self.out_lang == crate::kuna_lang::OutLang::C && !self.options.nocasts)
            .then(|| outvn.and_then(|out| crate::p9_emit::kuna_pointerstorecast::target(
                fd, op, || self.partial_piece_type(fd, arch, out, op, -1),
            ))).flatten();
        if let Some(target) = &storage_cast {
            if crate::p9_emit::kuna_pointerstorecast::null_source(fd, op) {
                self.push_constant_ir_fmt_sign(0, target.get_size(), op, display_format::NONE, false);
                return;
            }
            self.push_cast_open(target, op);
        }
        if self.out_lang == crate::kuna_lang::OutLang::Go {
            if let Some(out) = outvn {
                let declared = self.go_value_type(fd, arch, out, op);
                if self.push_go_constant_copy(fd, arch, op, &declared) {
                    return;
                }
                let actual = fd.vn_type_def_facing(out);
                if declarator_parts(&declared, self.rt_ctx.clone()).0 != declarator_parts(&actual, self.rt_ctx.clone()).0 {
                    self.push_go_conversion(&declared, &actual, op);
                }
            }
        }
        let saved_stmt = std::mem::replace(&mut self.stmt_op, outvn.map(|_| op));
        self.op_push_ir(fd, arch, op, None);
        self.stmt_op = saved_stmt;
        if let Some(target) = &storage_cast { self.push_cast_close(target); }
    }

    /// C++ `op->getOpcode()->push(this,op,readop)` — the per-opcode RPN push
    /// (the `PrintC::op*` overrides, dispatched via [`op_emit_kind`] plus the
    /// hand-written cases the structured boolless body reaches).
    ///
    /// `read_op` is the C++ `readOp` argument threaded by `getOpcode()->push`:
    /// the op that *reads* `op`'s output when `op` is being pushed as an implied
    /// value (`pushVnImplied`/`pushImpliedField` pass the reader; printc.cc:2186),
    /// else `None` at the top of an expression (printc.cc:2579 passes `(PcodeOp *)0`).
    /// Only `opIntSext`/`opIntZext` consume it (the extension-cast-implied test,
    /// printc.cc:806-830); every other override ignores it.
    pub(crate) fn op_push_ir(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId, read_op: Option<OpId>) {
        if self.push_tasking_call(fd, arch, op) {
            return;
        }
        let opc = fd.obank().get(op).expect("op_push_ir: stale op").code();
        if matches!(opc, OpCode::CPUI_INT_LESS | OpCode::CPUI_INT_LESSEQUAL) {
            self.range_entry = Some((op, self.context.mods()));
        }
        // (kuna truthycond, DIV-37) CONDITION_CONTEXT only survives through the
        // boolean-preserving operators; any other operator's operands are value
        // context, so scope the bit off across this dispatch (the mod-stack
        // frame restores it for our siblings).  CHAIN_OPERAND survives only
        // into the comparison it marks (and the branch or absorbed `!` that
        // carries it there).
        let mut clear = 0;
        if !matches!(
            opc,
            OpCode::CPUI_INT_EQUAL
                | OpCode::CPUI_INT_NOTEQUAL
                | OpCode::CPUI_FLOAT_EQUAL
                | OpCode::CPUI_FLOAT_NOTEQUAL
                | OpCode::CPUI_BOOL_AND
                | OpCode::CPUI_BOOL_OR
                | OpCode::CPUI_BOOL_NEGATE
                | OpCode::CPUI_CBRANCH
        ) {
            clear |= modifiers::CONDITION_CONTEXT;
        }
        if !matches!(
            opc,
            OpCode::CPUI_INT_EQUAL | OpCode::CPUI_INT_NOTEQUAL | OpCode::CPUI_BOOL_NEGATE | OpCode::CPUI_CBRANCH
        ) {
            clear |= modifiers::CHAIN_OPERAND;
        }
        let scope_off_cond = self.context.mods() & clear != 0;
        if scope_off_cond {
            self.context.push_mod();
            self.context.unset_mod(clear);
        }
        let excess = self.word_excess(fd, op);
        if let Some(excess) = excess {
            self.push_excess_open(excess, op);
        }
        let restored = self.restored_type(fd, arch, op);
        if let Some(ty) = &restored {
            self.push_cast_open(ty, op);
        }
        self.op_push_ir_inner(fd, arch, op, read_op, opc);
        if let Some(ty) = &restored {
            self.push_cast_close(ty);
        }
        if let Some(excess) = excess {
            self.push_excess_close(excess, op);
        }
        if scope_off_cond {
            self.context.pop_mod();
        }
    }

    /// The per-opcode dispatch body of [`op_push_ir`](Self::op_push_ir) (split
    /// out so the CONDITION_CONTEXT scoping wraps every arm uniformly).
    fn op_push_ir_inner(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        op: OpId,
        read_op: Option<OpId>,
        opc: OpCode,
    ) {
        if self.out_lang == crate::kuna_lang::OutLang::C {
            if self.rt_ctx.ccarm
                && (self.op_wide_ir(fd, arch, op) || self.op_shift_ir(fd, arch, op) || self.op_buffer_start_ir(fd, arch, op))
            {
                return;
            }
            if opc == OpCode::CPUI_INT_ADD && self.op_named_pointer_add_ir(fd, arch, op, read_op) {
                return;
            }
            if opc == OpCode::CPUI_CAST && self.rt_ctx.ccarm {
                if let Some((address, load, ty)) = crate::kuna_aggregatecast::record_load(fd, op) {
                    self.push_op(&tokens::DEREFERENCE, Some(op_key(load)));
                    self.push_cast_open(&ty, op);
                    self.push_vn_ir(fd, arch, address, load);
                    self.push_cast_close(&ty);
                    return;
                }
            }
            if let Some(transfer) = crate::kuna_aggregatecast::storage_transfer(fd, op) {
                self.op_aggregate_transfer_ir(fd, arch, op, transfer);
                return;
            }
        }
        let printed = |vn, slot| self.partial_piece_type(fd, arch, vn, op, slot);
        if let Some(transfer) = crate::kuna_bitcast::storage_transfer(fd, op, printed) {
            self.op_bit_transfer_ir(fd, arch, op, transfer);
            return;
        }
        if self.push_float_sign(fd, arch, op) {
            return;
        }
        if !matches!(opc, OpCode::CPUI_CALL | OpCode::CPUI_CALLIND) {
            self.push_word_result_open(fd, arch, op);
        }
        match opc {
            // INT_SEXT (printc.cc:819 opIntSext) / INT_ZEXT (printc.cc:806 opIntZext):
            // the cast-strategy decides whether the extension renders as an explicit
            // `(intN)`/`(uintN)` cast, is hidden (implied by integer promotion), or
            // falls back to the functional `SEXT(x)`/`ZEXT(x)` form.
            OpCode::CPUI_INT_SEXT => self.op_int_sext_ir(fd, arch, op, read_op),
            OpCode::CPUI_INT_ZEXT => self.op_int_zext_ir(fd, arch, op, read_op),
            // CBRANCH: the structured-if condition (printc.cc:556 opCbranch).
            // In the non-flat path opCbranch only emits the `( condition )`; the
            // `if` keyword is printed by emit_block_if.  yesparen = !comma_separate.
            OpCode::CPUI_CBRANCH => {
                // (kuna outlang) A language without parenthesised conditions
                // (`if c {` rather than `if (c)`) suppresses the paren; the
                // grouping token still opens so line breaking is unchanged.
                let yesparen = !self.context.is_set(modifiers::COMMA_SEPARATE)
                    && self.lang().caps.paren_conditions;
                if !yesparen {
                    self.chain_slot = self.chain_clause.take();
                }
                let mut booleanflip = fd.obank().get(op).map(|o| o.is_boolean_flip()).unwrap_or(false);
                // C++ opCbranch: `falsebranch` prints the condition of the false edge.
                if self.context.is_set(modifiers::FALSEBRANCH) {
                    booleanflip = !booleanflip;
                }
                let in1 = fd.obank().get(op).and_then(|o| o.get_in(1));
                let id = if yesparen {
                    self.emit.open_paren(crate::printlanguage::OPEN_PAREN, 0)
                } else {
                    self.emit.open_group()
                };
                // C++ opCbranch (printc.cc:578): if the condition op can be
                // negated as a token (INT_EQUAL->INT_NOTEQUAL etc.), absorb the
                // `!` into the comparison via the `negatetoken` modifier instead
                // of emitting an explicit BOOL_NEGATE.
                let use_negate_token =
                    booleanflip && in1.map(|vn| self.check_print_negation(fd, vn)).unwrap_or(false);
                if use_negate_token {
                    booleanflip = false;
                }
                if booleanflip {
                    self.push_op(&tokens::BOOLEAN_NOT, Some(op_key(op)));
                }
                // (kuna truthycond, DIV-37) The condition value is consumed as
                // a boolean — mark the context so a `!= 0`/`== 0` comparison
                // renders in truthy form; same mod-stack frame carries the
                // negate-token absorption.
                self.context.push_mod();
                self.context.set_mod(modifiers::CONDITION_CONTEXT);
                if use_negate_token {
                    self.context.set_mod(modifiers::NEGATETOKEN);
                }
                if booleanflip {
                    self.context.unset_mod(modifiers::CHAIN_OPERAND);
                }
                if let Some(vn) = in1 {
                    self.push_vn_ir(fd, arch, vn, op);
                }
                self.context.pop_mod();
                self.chain_slot = None;
                // recurse() drains the stack: direct resolution above already
                // drained it (the RPN engine unwinds on the final push_atom), so
                // the paren can close now.
                if yesparen {
                    self.emit.close_paren(crate::printlanguage::CLOSE_PAREN, id);
                } else {
                    self.emit.close_group(id);
                }
                self.emit_binder_branch_note(fd, op);
            }
            // BRANCHIND (printc.cc:602 opBranchind): the switch header `switch(v)`.
            // The structured switch body (`{ case N: ... }`) is emitted by
            // `emit_block_switch`; here only the `switch(in0)` expression prints.
            OpCode::CPUI_BRANCHIND => {
                let kw_markup = self.op_markup(fd, op);
                self.emit.tag_op(self.lang().kw_switch, SyntaxHighlight::KeywordColor, &kw_markup);
                // (kuna outlang) `switch (v)` in C, `match v` in Rust.
                let paren = self.lang().caps.paren_conditions;
                let id = if paren {
                    self.emit.open_paren(crate::printlanguage::OPEN_PAREN, 0)
                } else {
                    self.emit.spaces(1, 0);
                    self.emit.open_group()
                };
                if let Some(vn) = fd.obank().get(op).and_then(|o| o.get_in(0)) {
                    let cast = lowered_switch_label_form(fd, arch, op, self.text_byte_signed())
                        .and_then(|(_, cast)| cast)
                        .or_else(|| self.narrow_selector_cast(fd, arch, op, vn));
                    if let Some(ct) = &cast {
                        self.push_cast_open(ct, op);
                    }
                    self.push_vn_ir(fd, arch, vn, op);
                    if let Some(ct) = &cast {
                        self.push_cast_close(ct);
                    }
                }
                if paren {
                    self.emit.close_paren(crate::printlanguage::CLOSE_PAREN, id);
                } else {
                    self.emit.close_group(id);
                }
            }
            // RETURN (printc.cc:774 opReturn).
            OpCode::CPUI_RETURN => {
                let kw_markup = self.op_markup(fd, op);
                // (kuna decodehalt) The `getHaltType()` arms of the upstream
                // switch: a RETURN kuna planted because the bytes would not
                // decode is a pseudo-call naming the failure, not a return.
                let halt = fd.obank().get(op).map(|o| o.get_halt_type()).unwrap_or(0);
                if let Some(nm) = crate::kuna_decodehalt::halt_call_name(halt) {
                    self.unit_calls.record(fd, op, nm);
                    self.emit.tag_func_name(nm, SyntaxHighlight::FuncnameColor, &kw_markup);
                    self.emit.print(crate::printlanguage::OPEN_PAREN, SyntaxHighlight::NoColor);
                    self.emit.print(crate::printlanguage::CLOSE_PAREN, SyntaxHighlight::NoColor);
                    return;
                }
                self.emit.tag_op(self.lang().kw_return, SyntaxHighlight::KeywordColor, &kw_markup);
                let nin = fd.obank().get(op).map(|o| o.num_input()).unwrap_or(0);
                if nin > 1 {
                    self.emit.spaces(1, 0);
                    if let Some(vn) = fd.obank().get(op).and_then(|o| o.get_in(1)) {
                        if self.out_lang == crate::kuna_lang::OutLang::Go {
                            let emitted_pair = self.rt_ctx.go_pair_types.is_some()
                                && self.push_go_pair_return(fd, arch, vn, op);
                            if !emitted_pair && !self.push_go_zero_record_return(fd, vn, op) {
                                if let Some(target) = fd.get_func_proto().get_output_type() {
                                    self.push_go_value_as(fd, arch, vn, op, target);
                                } else { self.push_vn_ir(fd, arch, vn, op); }
                            }
                        } else if self.out_lang == crate::kuna_lang::OutLang::Rust && !self.options.nocasts {
                            let converted = fd.get_func_proto().get_output_type()
                                .is_some_and(|target| self.push_rust_value_as(fd, arch, vn, op, target));
                            if !converted { self.push_vn_ir(fd, arch, vn, op); }
                        } else { self.push_vn_ir(fd, arch, vn, op); }
                    }
                }
            }
            // COPY (printc.cc:501 opCopy): just push the input.
            OpCode::CPUI_COPY => {
                if let Some(vn) = fd.obank().get(op).and_then(|o| o.get_in(0)) {
                    if let Some(local) = self.entry_stack.as_ref().filter(|_| arch.tasking_c && crate::kuna_callerstack::copied_sp(fd, op)) {
                        self.push_atom(&Atom::with_op(
                            if fd.obank().get(op).and_then(|o| o.get_out()).is_some_and(|v| fd.vn_type_def_facing(v).get_ptr_to().is_some()) {
                                local.clone()
                            } else {
                                format!("(unsigned int){local}")
                            }, TagType::VarToken,
                            crate::printlanguage::SyntaxHighlight::var_color, op_key(op),
                        ));
                        return;
                    }
                    if self.out_lang == crate::kuna_lang::OutLang::Go {
                        let target = fd.obank().get(op).and_then(|o| o.get_out()).map(|out| fd.vn_type_def_facing(out));
                        if let Some(target) = target { self.push_go_value_as(fd, arch, vn, op, &target); }
                        else { self.push_vn_ir(fd, arch, vn, op); }
                    } else if self.out_lang == crate::kuna_lang::OutLang::Rust && !self.options.nocasts {
                        let target = fd.obank().get(op).and_then(|o| o.get_out())
                            .map(|out| self.rust_integer_output_type(fd, arch, out));
                        let converted = target.as_ref()
                            .is_some_and(|target| self.push_rust_value_as(fd, arch, vn, op, target));
                        if !converted { self.push_vn_ir(fd, arch, vn, op); }
                    } else { self.push_vn_ir(fd, arch, vn, op); }
                }
            }
            // LOAD (printc.cc:507 opLoad) / STORE (printc.cc:520 opStore).
            OpCode::CPUI_LOAD => self.op_load_ir(fd, arch, op),
            OpCode::CPUI_STORE => self.op_store_ir(fd, arch, op),
            // ZPULL (printc.cc:1294 opZpullOp) / SPULL (printc.cc:1320 opSpullOp):
            // a bitfield read.  Both render `ptr->field` / `symbol.field` via the
            // shared `op_pull_ir`, falling back to `ZPULL(...)`/`SPULL(...)` when
            // the structure/bitfield can't be recovered.
            OpCode::CPUI_ZPULL | OpCode::CPUI_SPULL => self.op_pull_ir(fd, arch, op),
            // BOOL_NEGATE (printc.cc:834 opBoolNegate): the `!x` unary, with the
            // double-negation cancellation (`negatetoken`) and the
            // flip-the-next-operator optimization (`checkPrintNegation`).
            OpCode::CPUI_BOOL_NEGATE => self.op_bool_negate_ir(fd, arch, op),
            // SUBPIECE (printc.cc:863 opSubpiece): a field-extraction special-print
            // (`symbol.field`) or the cast/functional dispatch.
            OpCode::CPUI_SUBPIECE if self.rt_ctx.go_pair_types.is_some() && self.push_go_pair_extract(fd, arch, op) => {},
            OpCode::CPUI_SUBPIECE if self.rt_ctx.go_string_types.is_some() && self.push_go_string_projection(fd, arch, op) => {},
            OpCode::CPUI_SUBPIECE => self.op_subpiece_ir(fd, arch, op, read_op),
            OpCode::CPUI_PIECE if self.rt_ctx.go_pair_types.is_some() && self.push_go_pair_piece(fd, arch, op) => {},
            OpCode::CPUI_PIECE if self.rt_ctx.go_string_types.is_some() && self.push_go_string_piece(fd, arch, op) => {},
            OpCode::CPUI_PIECE if self.op_partial_concat_ir(fd, arch, op) => {},
            // SEGMENTOP (printc.cc:1169 opSegmentOp): only the near pointer in
            // slot 2 prints; slot 0 is the space and slot 1 the segment.
            OpCode::CPUI_SEGMENTOP => {
                if let Some(vn) = fd.obank().get(op).and_then(|o| o.get_in(2)) {
                    self.push_vn_ir(fd, arch, vn, op);
                }
            }
            // PTRADD (printc.cc:900 opPtradd) / PTRSUB (printc.cc:953 opPtrsub).
            OpCode::CPUI_PTRADD => self.op_ptradd_ir(fd, arch, op),
            OpCode::CPUI_PTRSUB => self.op_ptrsub_ir(fd, arch, op),
            // CALL / CALLIND (printc.cc:613 opCall / 657 opCallind): the functional
            // `callee(arg1, arg2, ...)` form over the recovered call inputs.
            OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => {
                self.op_call_ir(fd, arch, op);
            }
            // CALLOTHER (printc.cc:693 opCallother): a user p-code op.  The display
            // class (`userop->getDisplay()`) chooses the form: functional
            // `name(arg,...)` for a black-box op, `display_string` for the
            // internal-string builtin, or the no-operator/annotation forms.
            OpCode::CPUI_CALLOTHER => self.op_callother_ir(fd, arch, op),
            // FLOAT_INT2FLOAT (printc.cc:850 opFloatInt2Float): the int->float
            // conversion renders as a `(floatN)input` cast (NOT a functional
            // `FLOAT_INT2FLOAT(input)`), absorbing an implied INT_ZEXT on its
            // input so the widened source prints once.
            OpCode::CPUI_FLOAT_INT2FLOAT => self.op_float_int2float_ir(fd, arch, op),
            // MULTIEQUAL / INDIRECT: no-op (printc.hh:337-338 opMultiequal/
            // opIndirect) — copy markers, never printed as an operator.  The
            // phi's value is whatever its (single, post-merge) instance reads.
            OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT => {
                // Push in0 so the assignment has a RHS (degenerate phi rendering;
                // faithful multi-instance phi rendering is the merge layer).
                if let Some(vn) = fd.obank().get(op).and_then(|o| o.get_in(0)) {
                    self.push_vn_ir(fd, arch, vn, op);
                }
            }
            _ => {
                // Table-driven binary / unary / functional forms.
                match op_emit_kind(opc) {
                    OpEmitKind::Binary(tok) => {
                        let tok = self.lang_token(self.loop_tests.token(op).unwrap_or(tok)); // (kuna looptest)
                        self.op_binary_ir(fd, arch, tok, op)
                    }
                    OpEmitKind::Unary(tok) => {
                        let tok = self.lang_token(tok);
                        self.op_unary_ir(fd, arch, tok, op)
                    }
                    // opTypeCast (printc.cc:468): the C cast-notation `(type)operand`
                    // form.  CPUI_CAST / CPUI_FLOAT_FLOAT2FLOAT / CPUI_FLOAT_TRUNC
                    // all reduce to opTypeCast (printc.hh:332-341) — they render as
                    // a parenthesized type cast, not a functional `OPC(args)`.
                    OpEmitKind::TypeCast if opc == OpCode::CPUI_FLOAT_FLOAT2FLOAT => {
                        if self.op_float_quiet_ir(fd, arch, op) {
                            return;
                        }
                        let implied = self.float_widening_is_c_promoted(fd, arch, op, read_op);
                        self.op_type_cast_ir_with(fd, arch, op, implied)
                    }
                    OpEmitKind::TypeCast if opc == OpCode::CPUI_CAST => {
                        if self.float_widening_is_c_promoted(fd, arch, op, read_op) {
                            self.op_type_cast_ir_with(fd, arch, op, true);
                        } else if self.widen_drops(fd, arch, op, read_op) {
                            self.op_hidden_func_ir(fd, arch, op);
                        } else {
                            let implied = self.implied_cast_drops(fd, arch, op, read_op);
                            self.op_type_cast_ir_with(fd, arch, op, implied)
                        }
                    }
                    OpEmitKind::TypeCast => self.op_type_cast_ir(fd, arch, op),
                    OpEmitKind::Func | OpEmitKind::Custom => {
                        // opFunc / hand-written: the functional `OPC(args)` form.
                        // (The userop name resolution for true user p-code ops is
                        // a separate layer.)
                        self.op_func_ir(fd, arch, op);
                    }
                }
            }
        }
    }

    /// C++ `PrintLanguage::opBinary` over the IR (printlanguage.cc:553).  Pushes
    /// the operator then resolves both operand Varnodes.  The negate-token flip
    /// (the `negatetoken` mod) is honoured.
    fn op_binary_ir(&mut self, fd: &Funcdata, arch: &Architecture, tok: &'static OpToken, op: OpId) {
        if self.out_lang == crate::kuna_lang::OutLang::C
            && !self.context.is_set(modifiers::NEGATETOKEN)
        {
            if let Some(plan) = crate::p9_emit::kuna_armregistershift::plan_arm_register_lsl(
                fd, arch, op,
            ) {
                self.emit_arm_register_lsl(fd, arch, op, plan);
                return;
            }
            if let Some(plan) = self.widened_add_plan(fd, arch, op) {
                if let Some(ty) = &plan.signed { self.push_cast_open(ty, op); }
                self.push_op(tok, Some(op_key(op)));
                self.push_cast_open(&plan.unsigned, op);
                self.push_vn_ir(fd, arch, plan.lhs, op);
                self.push_cast_close(&plan.unsigned);
                self.push_vn_ir(fd, arch, plan.rhs, op);
                if let Some(ty) = &plan.signed { self.push_cast_close(ty); }
                return;
            }
            if let Some(unsigned) = self.wrapping_type(fd, arch, op) {
                let operand = |slot| fd.obank().get(op).and_then(|o| o.get_in(slot));
                if let (Some(lhs), Some(rhs)) = (operand(0), operand(1)) {
                    self.push_op(tok, Some(op_key(op)));
                    self.push_wrapping_operand(fd, arch, lhs, op, &unsigned);
                    self.push_vn_ir(fd, arch, rhs, op);
                    return;
                }
            }
            if tok.print1 == "*" {
                if let Some(plan) = self.narrow_multiply_plan(fd, arch, op) {
                    let result = (self.narrow_product_cast != Some(op)).then_some(&plan.result);
                    if let Some(ty) = result { self.push_cast_open(ty, op); }
                    self.push_op(tok, Some(op_key(op)));
                    self.push_cast_open(&plan.unsigned, op);
                    self.push_vn_ir(fd, arch, plan.lhs, op);
                    self.push_cast_close(&plan.unsigned);
                    self.push_vn_ir(fd, arch, plan.rhs, op);
                    if let Some(ty) = result { self.push_cast_close(ty); }
                    return;
                }
            }
            if tok.print1 == "<<" {
                if let Some(plan) = crate::p9_emit::kuna_armconstantshift::plan_arm_constant_lsl(fd, arch, op)
                    .or_else(|| self.fixed64_shift_plan(fd, arch, op)) {
                    self.emit_fixed_shift(fd, arch, tok, op, plan);
                    return;
                }
            }
            if !self.options.nocasts && matches!(tok.print1, "<<" | ">>") {
                if let Some(plan) = super::kuna_constantshift::plan_wide_literal(fd, arch, op) {
                    self.emit_fixed_shift(fd, arch, tok, op, plan);
                    return;
                }
            }
        }
        let tok = if self.context.is_set(modifiers::NEGATETOKEN) {
            self.context.unset_mod(modifiers::NEGATETOKEN);
            token_negate(tok).unwrap_or(tok)
        } else {
            tok
        };
        if self.out_lang == crate::kuna_lang::OutLang::C {
            if let Some(split) = self.range_split(fd, arch, op, tok.print1) {
                self.emit_range_split(fd, arch, op, split);
                return;
            }
        }
        if self.out_lang == crate::kuna_lang::OutLang::Go && self.op_go_binary(fd, arch, tok, op) {
            return;
        }
        if self.out_lang == crate::kuna_lang::OutLang::Rust && !self.options.nocasts {
            if self.op_rust_wrapping(fd, arch, op) { return; }
            if self.op_rust_integer_binary(fd, arch, tok, op) { return; }
            if let Some(plan) = crate::kuna_rustsigned::plan(fd, op) {
                self.emit_rust_signed_text(fd, arch, tok, op, plan);
                return;
            }
        }
        // (kuna truthycond, DIV-37) A comparison consumed as a boolean: after
        // the negate-token flip has settled which comparison actually prints,
        // `x != 0` renders as `x` and `x == 0` as `!x`.  The surviving operand
        // keeps CONDITION_CONTEXT (so `(a != 0) != 0` collapses fully); the
        // non-normalized comparison clears it (its operands are values).
        if self.context.is_set(modifiers::CONDITION_CONTEXT)
            && (tok.print1 == "==" || tok.print1 == "!=")
        {
            let chain_operand = self.context.is_set(modifiers::CHAIN_OPERAND);
            self.context.unset_mod(modifiers::CONDITION_CONTEXT | modifiers::CHAIN_OPERAND);
            // (kuna outlang) truthycond (DIV-37) renders `x != 0` as `x`, which is
            // not a condition in a language without implicit bool conversion.
            if self.options.truthy_cond && self.lang().caps.implicit_bool_conditions {
                if let Some(other) = self.truthy_other_operand(fd, op).filter(|&other| {
                    !(chain_operand && self.chain_keeps_comparison(fd, other, op))
                }) {
                    if tok.print1 == "==" {
                        self.push_op(&tokens::BOOLEAN_NOT, Some(op_key(op)));
                    }
                    self.context.push_mod();
                    self.context.set_mod(modifiers::CONDITION_CONTEXT);
                    if chain_operand && tok.print1 == "!=" {
                        self.context.set_mod(modifiers::CHAIN_OPERAND);
                    }
                    self.push_vn_ir(fd, arch, other, op);
                    self.context.pop_mod();
                    return;
                }
            }
        }
        self.push_op(tok, Some(op_key(op)));
        // (kuna truthycond) `&&`/`||` operands are boolean contexts themselves
        // (this is semantics-preserving even in value position: both sides of
        // the equivalence yield the same 0/1).
        let boolean_operands = tok.print1 == "&&" || tok.print1 == "||";
        // C++ pushes in1 then in0 onto the LIFO nodepend; resolving directly,
        // push in0 then in1 so the operands print in0 <op> in1.
        for slot in 0..2 {
            if let Some(v) = fd.obank().get(op).and_then(|o| o.get_in(slot)) {
                if boolean_operands {
                    self.context.push_mod();
                    self.context.set_mod(modifiers::CONDITION_CONTEXT | modifiers::CHAIN_OPERAND);
                    self.push_vn_ir(fd, arch, v, op);
                    self.context.pop_mod();
                } else if !self.push_mmio_mask(op, v) {
                    if self.divides_wide_signed(fd, arch, op, slot) {
                        self.push_op(&tokens::TYPECAST, Some(op_key(op)));
                        self.push_atom(&Atom::syntax("__int128", TagType::TypeToken, crate::printlanguage::SyntaxHighlight::type_color));
                    }
                    self.push_vn_ir(fd, arch, v, op);
                }
            }
        }
    }

    /// Is input `slot` an operand of a signed sixteen-byte division `op`? Every such value prints
    /// as `unsigned __int128`, at which C would divide unsigned. An array is no operand C can cast
    /// to it, unless it is read as a number (`*(unsigned __int128 *)v`, [`Self::wide_piece`]).
    fn divides_wide_signed(&self, fd: &Funcdata, arch: &Architecture, op: OpId, slot: int4) -> bool {
        let Some(vn) = fd.obank().get(op).and_then(|o| o.get_in(slot)) else { return false };
        self.out_lang == crate::kuna_lang::OutLang::C
            && !self.options.nocasts
            && arch.types().get_size_of_pointer() == 8
            && fd.obank().get(op).is_some_and(|o| matches!(o.code(), OpCode::CPUI_INT_SDIV | OpCode::CPUI_INT_SREM))
            && fd.vbank().get(vn).is_some_and(|v| v.get_size() == 16)
            && (self.local_byte_array_name(fd, arch, vn).is_none()
                || self.options.partial_access && self.wide_piece(fd, arch, vn, op, slot, true).is_some())
    }

    fn emit_rust_signed_text(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        tok: &'static OpToken,
        op: OpId,
        plan: crate::kuna_rustsigned::SignedTextPlan,
    ) {
        if let Some(output) = &plan.output {
            self.push_cast_open(output, op);
        }
        self.push_op(tok, Some(op_key(op)));
        for ((input, cast), constant_type) in plan.inputs.into_iter().zip(plan.casts).zip(plan.constant_types) {
            if cast.is_some() {
                self.push_op(self.lang().tok_typecast, Some(op_key(op)));
            }
            if let Some(ty) = &constant_type {
                self.push_cast_open(ty, op);
            }
            self.push_vn_ir(fd, arch, input, op);
            if let Some(ty) = &constant_type {
                self.push_cast_close(ty);
            }
            if let Some(name) = cast {
                self.push_atom(&Atom::syntax(name, TagType::TypeToken,
                    crate::printlanguage::SyntaxHighlight::type_color));
            }
        }
        if let Some(output) = &plan.output {
            self.push_cast_close(output);
        }
    }

    /// Emit a planned ARM LSL as a guarded C shift. The unsigned shift avoids
    /// signed-left-shift UB; signed conditional arms preserve later signed
    /// comparisons and arithmetic shifts.
    fn emit_arm_register_lsl(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        op: OpId,
        plan: crate::p9_emit::kuna_armregistershift::ArmRegisterLslPlan,
    ) {
        use crate::printlanguage::SyntaxHighlight;
        let crate::p9_emit::kuna_armregistershift::ArmRegisterLslPlan {
            lhs,
            count,
            lhs_type,
            count_type,
            signed_result_type,
        } = plan;
        self.push_op(&tokens::CONDITIONAL, Some(op_key(op)));
        self.push_op(&tokens::LESS_THAN, Some(op_key(op)));
        self.push_cast_open(&count_type, op);
        self.push_vn_ir(fd, arch, count, op);
        self.push_cast_close(&count_type);
        self.push_atom(&Atom::syntax(
            "32u",
            TagType::Syntax,
            SyntaxHighlight::const_color,
        ));
        if let Some(result_type) = &signed_result_type {
            self.push_cast_open(result_type, op);
        }
        self.push_op(&tokens::SHIFT_LEFT, Some(op_key(op)));
        self.push_cast_open(&lhs_type, op);
        self.push_vn_ir(fd, arch, lhs, op);
        self.push_cast_close(&lhs_type);
        self.push_vn_ir(fd, arch, count, op);
        if let Some(result_type) = &signed_result_type {
            self.push_cast_close(result_type);
            self.push_atom(&Atom::syntax("0", TagType::Syntax, SyntaxHighlight::const_color));
        } else {
            self.push_atom(&Atom::syntax("0u", TagType::Syntax, SyntaxHighlight::const_color));
        }
    }

    pub(crate) fn printed_operand_type(&self, fd: &Funcdata, vn: VarnodeId, op: OpId) -> std::rc::Rc<crate::dtype::Datatype> {
        fd.vbank().get(vn).and_then(|v| (!v.is_implied()).then_some(v.get_high()).flatten())
            .and_then(|high| self.declared_local(high)).and_then(|local| local.ty.clone())
            .or_else(|| declared_variable_type(fd, vn))
            .unwrap_or_else(|| fd.vn_type_read_facing(vn, op))
    }

    fn fixed64_shift_plan(&self, fd: &Funcdata, arch: &Architecture, op: OpId)
        -> Option<crate::p9_emit::kuna_constantshift::ConstantLslPlan>
    {
        crate::p9_emit::kuna_constantshift::plan_fixed64_lsl(fd, arch, op,
            |vn| self.printed_operand_type(fd, vn, op))
    }

    fn widened_add_plan(&self, fd: &Funcdata, arch: &Architecture, op: OpId)
        -> Option<crate::p9_emit::kuna_widenedadd::WidenedAddPlan>
    {
        crate::p9_emit::kuna_widenedadd::plan(fd, arch, op,
            |vn| self.printed_operand_type(fd, vn, op))
    }

    fn narrow_multiply_plan(
        &self, fd: &Funcdata, arch: &Architecture, op: OpId,
    ) -> Option<crate::p9_emit::kuna_narrowmultiply::NarrowMultiplyPlan> {
        if self.options.nocasts || self.out_lang != crate::kuna_lang::OutLang::C {
            return None;
        }
        crate::p9_emit::kuna_narrowmultiply::plan(fd, arch, op, |vn| self.printed_operand_type(fd, vn, op))
    }

    /// Convert the shiftee before the shift, then restore signed result use.
    fn emit_fixed_shift(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        token: &'static OpToken,
        op: OpId,
        plan: crate::p9_emit::kuna_constantshift::ConstantLslPlan,
    ) {
        if let Some(result_type) = &plan.signed_result_type {
            self.push_cast_open(result_type, op);
        }
        self.push_op(token, Some(op_key(op)));
        if !self.push_unsigned_long_literal(fd, arch, plan.lhs, op, &plan.unsigned_type) {
            self.push_cast_open(&plan.unsigned_type, op);
            self.push_vn_ir(fd, arch, plan.lhs, op);
            self.push_cast_close(&plan.unsigned_type);
        }
        self.push_vn_ir(fd, arch, plan.count, op);
        if let Some(result_type) = &plan.signed_result_type {
            self.push_cast_close(result_type);
        }
    }

    /// Spell an integer literal converted to an 8-byte unsigned type with that
    /// type's suffix, `1UL` rather than `(unsigned long)1L`.
    fn push_unsigned_long_literal(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        vn: VarnodeId,
        op: OpId,
        unsigned: &crate::dtype::Datatype,
    ) -> bool {
        use crate::dtype::type_metatype::{TYPE_INT, TYPE_UINT, TYPE_UNKNOWN};
        let Some(v) = fd.vbank().get(vn) else { return false };
        let ct = fd.vn_type_read_facing(vn, op);
        if unsigned.get_size() != 8 || !v.is_constant() || v.is_annotation() || !self.lang().caps.integer_suffixes
            || ct.is_enum_type() || ct.is_char_print()
            || !matches!(ct.get_metatype(), TYPE_INT | TYPE_UINT | TYPE_UNKNOWN)
            || v.get_size() != 8 || v.get_offset() > i64::MAX as u64
        {
            return false;
        }
        let mut lit = self.integer_literal(fd, arch, vn, &ct);
        if lit.display_fmt == display_format::FORCE_CHAR {
            return false;
        }
        lit.suffix_as_long(arch, true);
        self.push_constant_ir_fmt_sign_flags(v.get_offset(), v.get_size(), op, lit.display_fmt, lit.sign,
            lit.force_unsigned, lit.force_sized, lit.size_suffix);
        true
    }

    /// (kuna truthycond, DIV-37) For an INT_EQUAL/INT_NOTEQUAL comparison with
    /// exactly one zero operand eligible for truthy rendering, return the OTHER
    /// operand.  A zero is eligible when it is a plain constant 0 (directly, or
    /// through one implied CAST — the casted null-pointer shape) whose
    /// read-facing type is not a float or an enum and which carries no
    /// equate/display override.
    fn truthy_other_operand(&self, fd: &Funcdata, op: OpId) -> Option<VarnodeId> {
        let o = fd.obank().get(op)?;
        if !matches!(o.code(), OpCode::CPUI_INT_EQUAL | OpCode::CPUI_INT_NOTEQUAL) {
            return None;
        }
        let (a, b) = (o.get_in(0)?, o.get_in(1)?);
        let za = self.is_truthy_zero(fd, a, op);
        let zb = self.is_truthy_zero(fd, b, op);
        match (za, zb) {
            (true, false) => Some(b),
            (false, true) => Some(a),
            _ => None,
        }
    }

    /// Whether `vn` is a zero constant eligible for truthy elision (see
    /// [`truthy_other_operand`](Self::truthy_other_operand)).
    fn is_truthy_zero(&self, fd: &Funcdata, vn: VarnodeId, op: OpId) -> bool {
        let eligible_const = |fd: &Funcdata, cvn: VarnodeId, read_op: OpId| -> bool {
            let v = match fd.vbank().get(cvn) {
                Some(v) => v,
                None => return false,
            };
            if !v.is_constant() || v.get_offset() != 0 {
                return false;
            }
            let ct = fd.vn_type_read_facing(cvn, read_op);
            if ct.get_metatype() == crate::dtype::type_metatype::TYPE_FLOAT {
                return false;
            }
            if ct.is_enum_type() {
                return false;
            }
            // An equate symbol names this zero; keep the name visible.
            fd.vn_high_display_format(cvn) == 0
        };
        let v = match fd.vbank().get(vn) {
            Some(v) => v,
            None => return false,
        };
        if v.is_constant() {
            return eligible_const(fd, vn, op);
        }
        // Look through ONE implied CAST (the `(char *)0x0` shape when a real
        // CAST op was inserted rather than the constant being retyped).
        if v.is_implied() && v.is_written() {
            if let Some(def) = v.get_def() {
                if fd.obank().get(def).map(|o| o.code()) == Some(OpCode::CPUI_CAST) {
                    if let Some(inner) = fd.obank().get(def).and_then(|o| o.get_in(0)) {
                        return eligible_const(fd, inner, def);
                    }
                }
            }
        }
        false
    }

    /// C++ `PrintLanguage::opUnary` over the IR (printlanguage.cc:573).
    fn op_unary_ir(&mut self, fd: &Funcdata, arch: &Architecture, tok: &'static OpToken, op: OpId) {
        if self.out_lang == crate::kuna_lang::OutLang::Rust && !self.options.nocasts
            && self.op_rust_wrapping(fd, arch, op)
        {
            return;
        }
        let unsigned = self.wrapping_type(fd, arch, op);
        self.push_op(tok, Some(op_key(op)));
        if let Some(v0) = fd.obank().get(op).and_then(|o| o.get_in(0)) {
            match &unsigned {
                Some(ty) => self.push_wrapping_operand(fd, arch, v0, op, ty),
                None => self.push_vn_ir(fd, arch, v0, op),
            }
        }
    }

    /// C++ `PrintC::checkPrintNegation` (printc.cc:2464): can the value `vn` be
    /// rendered with its *next* operator flipped (so the `!` is absorbed into a
    /// comparison) instead of emitting an explicit `!`?  True when `vn` is an
    /// implied, written value whose defining op-code has a boolean-flip complement
    /// (`get_booleanflip` != `CPUI_MAX`).
    fn check_print_negation(&self, fd: &Funcdata, vn: VarnodeId) -> bool {
        let v = match fd.vbank().get(vn) {
            Some(v) => v,
            None => return false,
        };
        if !v.is_implied() {
            return false;
        }
        if !v.is_written() {
            return false;
        }
        let def = match v.get_def() {
            Some(d) => d,
            None => return false,
        };
        let code = match fd.obank().get(def) {
            Some(o) => o.code(),
            None => return false,
        };
        let mut reorder = false;
        kuna_num::opcodes::get_booleanflip(code, &mut reorder) != OpCode::CPUI_MAX
    }

    /// C++ `PrintC::opBoolNegate` (printc.cc:834): print the `!x` boolean negate,
    /// but check for opportunities to flip the next operator instead.
    ///   - If we are negated by a previous BOOL_NEGATE (`negatetoken` is set),
    ///     consume that mod and print our input unmodified (double negation cancels).
    ///   - Else if the input's next operator can be flipped, don't print `!`; print
    ///     the input with `negatetoken` set so its comparison renders its complement.
    ///   - Otherwise print `!` followed by our input.
    fn op_bool_negate_ir(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) {
        let in0 = fd.obank().get(op).and_then(|o| o.get_in(0));
        // (kuna truthycond, DIV-37) Whether the operand may render truthy
        // depends on the arm: when the `!` is PRINTED (arm 3), the printed
        // operator re-booleanizes the value, so its operand is always a
        // boolean context.  When the `!` is ABSORBED (arm 2's negate-token
        // flip) or CANCELLED (arm 1's double negation), no boolean operator
        // remains in the render — eliding a zero-compare there would change
        // the VALUE (`v = !(x == 0)` must stay `v = x != 0`, never `v = x`) —
        // so those arms only propagate a bit that a genuine boolean consumer
        // (CBRANCH / `&&` / `||` / a printed `!`) already established.
        let entry_cond = self.context.is_set(modifiers::CONDITION_CONTEXT);
        if self.context.is_set(modifiers::NEGATETOKEN) {
            // Negated by a previous BOOL_NEGATE: consume the mod, print input as-is.
            self.context.unset_mod(modifiers::NEGATETOKEN);
            self.context.push_mod();
            if entry_cond {
                self.context.set_mod(modifiers::CONDITION_CONTEXT);
            }
            if let Some(vn) = in0 {
                self.push_vn_ir(fd, arch, vn, op);
            }
            self.context.pop_mod();
        } else if in0.map(|vn| self.check_print_negation(fd, vn)).unwrap_or(false) {
            // The next operator can be flipped: print the input with `negatetoken`
            // active (C++ `pushVn(in0, op, mods|negatetoken)`).
            self.context.push_mod();
            self.context.set_mod(modifiers::NEGATETOKEN);
            if entry_cond {
                self.context.set_mod(modifiers::CONDITION_CONTEXT);
            }
            if let Some(vn) = in0 {
                self.push_vn_ir(fd, arch, vn, op);
            }
            self.context.pop_mod();
        } else {
            // Otherwise print ourselves: `!` then the input.
            self.push_op(&tokens::BOOLEAN_NOT, Some(op_key(op)));
            self.context.push_mod();
            self.context.set_mod(modifiers::CONDITION_CONTEXT);
            self.context.unset_mod(modifiers::CHAIN_OPERAND);
            if let Some(vn) = in0 {
                self.push_vn_ir(fd, arch, vn, op);
            }
            self.context.pop_mod();
        }
    }

    fn op_partial_concat_ir(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) -> bool {
        use crate::dtype::TypeFactory;
        if self.out_lang != crate::kuna_lang::OutLang::C {
            return false;
        }
        let Some(plan) = crate::p9_emit::kuna_partialconcat::preserved_prefix(fd, op) else {
            return false;
        };
        let types = arch.types_rc();
        let Ok(ty) = types.get_base(plan.size, crate::dtype::type_metatype::TYPE_UINT) else {
            return false;
        };
        self.push_op(&tokens::BITWISE_OR, Some(op_key(op)));
        for (vn, mask) in [(plan.source, plan.high_mask), (plan.low, plan.low_mask)] {
            self.push_op(&tokens::BITWISE_AND, Some(op_key(op)));
            self.push_cast_open(&ty, op);
            self.push_vn_ir(fd, arch, vn, op);
            self.push_cast_close(&ty);
            self.push_atom(&Atom::syntax(
                format!("0x{mask:x}"), TagType::Syntax, crate::printlanguage::SyntaxHighlight::const_color,
            ));
        }
        true
    }

    /// C++ `PrintC::opFunc` (printc.cc:444) — a functional `name(arg0,arg1,...)`
    /// form.  Pushes `function_call`, the (un-highlighted) operator name, an
    /// `(numInput-1)`-deep comma chain, then the operands.  The function name is
    /// the opcode's operator name (the full type/userop name resolution is the
    /// next layer).
    fn op_func_ir(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) {
        let opc = fd.obank().get(op).expect("op_func_ir: stale op").code();
        if opc == OpCode::CPUI_FLOAT_NAN
            && self.out_lang == crate::kuna_lang::OutLang::Go
            && self.op_go_float_nan(fd, arch, op)
        {
            return;
        }
        let name = func_operator_name(fd, op, opc, self.rt_ctx.ccarm);
        self.unit_calls.record(fd, op, &name);
        let word_cast = self.word_result_cast(fd, op);
        if let Some(ty) = &word_cast {
            self.push_cast_open(ty, op);
        }
        self.push_op(&tokens::FUNCTION_CALL, Some(op_key(op)));
        // The name is pushed as an *operator* token (C++ `optoken`, no_color).
        self.push_atom(&Atom::with_op(
            name.clone(),
            TagType::OpToken,
            crate::printlanguage::SyntaxHighlight::no_color,
            op_key(op),
        ));
        let nin = fd.obank().get(op).map(|o| o.num_input()).unwrap_or(0);
        if nin > 0 {
            // (numInput-1) comma operators glue the argument list.
            for _ in 0..(nin - 1) {
                self.push_op(&tokens::COMMA, Some(op_key(op)));
            }
            // C++ pushes args in reverse onto the LIFO queue; resolving directly
            // (the comma chain nests right), push in forward order.
            for i in 0..nin {
                if let Some(vn) = fd.obank().get(op).and_then(|o| o.get_in(i)) {
                    if !self.push_word_operand(fd, arch, vn, op, &name) {
                        self.push_vn_ir(fd, arch, vn, op);
                    }
                }
            }
        } else {
            // Empty token for void (C++ blanktoken).
            self.push_atom(&Atom::syntax(
                "",
                TagType::BlankToken,
                crate::printlanguage::SyntaxHighlight::no_color,
            ));
        }
        if let Some(ty) = &word_cast {
            self.push_cast_close(ty);
        }
    }

    /// (kuna `acleintrinsics`) Render a user op under its ACLE spelling.
    fn push_acle_intrinsic(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        op: OpId,
        call: &crate::kuna_acleintrinsics::Intrinsic,
    ) {
        use crate::kuna_acleintrinsics::Arg;
        self.push_op(&tokens::FUNCTION_CALL, Some(op_key(op)));
        self.push_atom(&Atom::with_op(
            call.name.to_string(),
            TagType::OpToken,
            crate::printlanguage::SyntaxHighlight::funcname_color,
            op_key(op),
        ));
        if call.args.is_empty() {
            self.push_atom(&Atom::syntax(
                "",
                TagType::BlankToken,
                crate::printlanguage::SyntaxHighlight::no_color,
            ));
            return;
        }
        for _ in 1..call.args.len() {
            self.push_op(&tokens::COMMA, Some(op_key(op)));
        }
        for arg in &call.args {
            match *arg {
                Arg::Vn(vn) => self.push_vn_ir(fd, arch, vn, op),
                Arg::Dec(val) => self.push_constant_ir_fmt_sign(val, 4, op, display_format::FORCE_DEC, false),
            }
        }
    }

    /// (kuna varargsave) `va_start(*(va_list *)&obj, last)`: the `va_list` the
    /// folded prologue initialises, whatever type its frame slot prints as, and the
    /// last named parameter of the recovered prototype, which holds the layout's
    /// named registers ([`crate::kuna_varargsave::mark_named`]). The op defines the
    /// object, so it prints as a statement and not as an assignment.
    fn push_va_start_ir(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) {
        let key = Some(op_key(op));
        self.va_start_printed = true;
        let proto = fd.get_func_proto();
        let last = (proto.num_params() > 0).then(|| {
            let i = proto.num_params() - 1;
            let name = proto.get_param(i).map(|p| p.get_name().to_owned()).unwrap_or_default();
            if name.is_empty() {
                crate::database::kuna_materialized_param_name(arch.name_style_angr, i, "")
            } else {
                name
            }
        });
        self.push_op(&tokens::FUNCTION_CALL, key);
        self.push_atom(&Atom::with_op(
            "va_start".to_string(),
            TagType::OpToken,
            crate::printlanguage::SyntaxHighlight::funcname_color,
            op_key(op),
        ));
        if last.is_some() {
            self.push_op(&tokens::COMMA, key);
        }
        if let Some(ap) = fd.obank().get(op).and_then(|o| o.get_in(1)) {
            self.push_op(&tokens::DEREFERENCE, key);
            self.push_op(&tokens::TYPECAST, key);
            self.push_atom(&Atom::syntax("va_list *", TagType::TypeToken, crate::printlanguage::SyntaxHighlight::type_color));
            self.push_vn_ir(fd, arch, ap, op);
        }
        if let Some(name) = last {
            self.push_atom(&Atom::syntax(&name, TagType::VarToken, crate::printlanguage::SyntaxHighlight::no_color));
        }
    }

    /// C++ `PrintC::opCallother` (printc.cc:693): render a CALLOTHER (user
    /// p-code op).  The op's in0 constant indexes a `UserPcodeOp` whose
    /// `getDisplay()` selects the form:
    ///   * `0` (functional): `name(arg1, arg2, ...)` over inputs 1..n-1, with the
    ///     name resolved through the userop table (`getOperatorName`).
    ///   * `annotation_assignment`: `in1 = in2`.
    ///   * `no_operator`: just `in1`.
    ///   * `display_string`: the output Varnode rendered as a quoted string
    ///     literal (the internal-string builtin), via `printCharacterConstant` on
    ///     the hash-keyed constant address in in1.
    fn op_callother_ir(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) {
        use crate::userop::userop_flags;
        let in0_off = match fd.obank().get(op).and_then(|o| o.get_in(0)) {
            Some(v) => fd.vbank().get(v).map(|vn| vn.get_offset()).unwrap_or(0),
            None => 0,
        };
        if in0_off == crate::userop::BUILTIN_STACK_ALLOC as u64 && fd.get_arch().stack_alloc {
            let out = fd.obank().get(op).and_then(|o| o.get_out());
            let width = out.and_then(|v| fd.vbank().get(v)).map(|v| v.get_size())
                .unwrap_or(arch.types().get_size_of_pointer());
            // A pointer result takes the storage as is (`void *` from alloca,
            // the array's address otherwise); anything else views it as a word.
            let pointer = out.map(|v| fd.vn_type_def_facing(v))
                .filter(|ty| ty.get_metatype() == crate::dtype::type_metatype::TYPE_PTR);
            let scoped = crate::p3_dataflow::kuna_stackalloc::is_scoped_allocation(fd, op);
            let cast = match pointer {
                Some(ty) => scoped.then_some(ty),
                None => Some(arch.types().get_base(width, crate::dtype::type_metatype::TYPE_UINT).unwrap()),
            };
            if let Some(ty) = &cast { self.push_cast_open(ty, op); }
            if scoped {
                self.push_atom(&Atom::with_op(self.stack_scope_array_name(fd, op), TagType::VarToken,
                    crate::printlanguage::SyntaxHighlight::var_color, op_key(op)));
            } else {
                self.push_op(&tokens::FUNCTION_CALL, Some(op_key(op)));
                self.push_atom(&Atom::with_op("__builtin_alloca", TagType::OpToken,
                    crate::printlanguage::SyntaxHighlight::funcname_color, op_key(op)));
                if let Some(count) = fd.obank().get(op).and_then(|o| o.get_in(1)) {
                    self.push_stack_alloc_count_ir(fd, arch, count, op);
                }
            }
            if let Some(ty) = &cast { self.push_cast_close(ty); }
            return;
        }
        let rust = self.out_lang == crate::kuna_lang::OutLang::Rust;
        let userop = if rust {
            u32::try_from(in0_off)
                .ok()
                .and_then(|index| arch.userops.get_op(index))
        } else {
            arch.userops.get_op(in0_off as u32)
        };
        let display = userop.map_or(0, |op| op.get_display());
        let nin = fd.obank().get(op).map(|o| o.num_input()).unwrap_or(0);
        if display == 0 && !rust && crate::kuna_varargsave::is_va_start(fd, op) {
            self.push_va_start_ir(fd, arch, op);
        } else if display == 0 {
            let acle = userop.and_then(|u| {
                crate::kuna_acleintrinsics::intrinsic(fd, arch, op, u.get_name())
            });
            if let Some(call) = acle {
                self.push_acle_intrinsic(fd, arch, op, &call);
                return;
            }
            let nm = match (rust, userop) {
                (true, op) => crate::kuna_rustuserop::operator_name(op.map(|u| u.get_name()), in0_off),
                (false, Some(op)) => String::from_utf8_lossy(op.get_name()).into_owned(),
                (false, None) => format!("CALLOTHER[{:#x}]", in0_off),
            };
            // (kuna stringcalls) a recovered copy, fill or compare is the
            // library call, which shows no length where a literal has its own.
            let (nm, nin) = match crate::kuna_stringcalls::library_call(fd, op, in0_off) {
                Some((library, inputs)) if !rust => (library.to_string(), inputs.min(nin)),
                _ => (nm, nin),
            };
            self.unit_calls.record(fd, op, &nm);
            self.push_op(&tokens::FUNCTION_CALL, Some(op_key(op)));
            self.push_atom(&Atom::with_op(
                nm,
                TagType::OpToken,
                crate::printlanguage::SyntaxHighlight::funcname_color,
                op_key(op),
            ));
            if nin > 1 {
                // (numInput-2) comma operators glue args 1..numInput-1.
                for _ in 1..(nin - 1) {
                    self.push_op(&tokens::COMMA, Some(op_key(op)));
                }
                for i in 1..nin {
                    if let Some(vn) = fd.obank().get(op).and_then(|o| o.get_in(i)) {
                        // (kuna kernelbug) a `__WARN(file,line)` line is a decimal.
                        let line = in0_off == crate::userop::BUILTIN_KERNEL_WARN as u64
                            && i == nin - 1
                            && fd.vbank().get(vn).is_some_and(|v| v.is_constant() && v.get_size() == 4);
                        if line {
                            let val = fd.vbank().get(vn).map(|v| v.get_offset()).unwrap_or(0);
                            self.push_constant_ir_fmt_sign(val, 4, op, display_format::FORCE_DEC, false);
                        } else {
                            self.push_vn_ir(fd, arch, vn, op);
                        }
                    }
                }
            } else {
                // Empty token for void (C++ blanktoken).
                self.push_atom(&Atom::syntax(
                    "",
                    TagType::BlankToken,
                    crate::printlanguage::SyntaxHighlight::no_color,
                ));
            }
        } else if self.push_port_access(fd, arch, op, display) {
            // A port has no name to assign to or read.
        } else if display == userop_flags::ANNOTATION_ASSIGNMENT {
            // C++ (printc.cc:713): pushOp(assignment); pushVn(in2); pushVn(in1).
            // The C++ pushes onto a LIFO that reverses, so in(1) (the volatile
            // annotation) ends up the LHS and in(2) (the value) the RHS:
            // `NVRAM[20] = 0`.  This direct-recursion engine renders in push
            // order (first push = leftmost), the inverse of the C++ LIFO, so the
            // annotation (in1) is pushed FIRST and the value (in2) second to keep
            // the same `annotation = value` shape (the same inversion op_store_ir
            // applies to its ptr/value pair).
            self.push_op(&tokens::ASSIGNMENT, Some(op_key(op)));
            if let Some(vn) = fd.obank().get(op).and_then(|o| o.get_in(1)) {
                self.push_vn_ir(fd, arch, vn, op);
            }
            if let Some(vn) = fd.obank().get(op).and_then(|o| o.get_in(2)) {
                let cast = (self.out_lang == crate::kuna_lang::OutLang::C && !self.options.nocasts
                    && crate::kuna_wordc::applies(arch))
                    .then(|| crate::kuna_worddata::scalar_store_cast(fd, arch, op, vn)).flatten();
                if let Some(ty) = &cast { self.push_cast_open(ty, op); }
                self.push_vn_ir(fd, arch, vn, op);
                if let Some(ty) = &cast { self.push_cast_close(ty); }
            }
        } else if display == userop_flags::NO_OPERATOR {
            if let Some(vn) = fd.obank().get(op).and_then(|o| o.get_in(1)) {
                self.push_vn_ir(fd, arch, vn, op);
            }
        } else if display == userop_flags::DISPLAY_STRING {
            let outvn = fd.obank().get(op).and_then(|o| o.get_out());
            let pointer = outvn.and_then(|v| fd.vbank().get(v))
                .map(|v| std::rc::Rc::clone(v.get_type()));
            let mut s = String::new();
            let mut ok = false;
            if let Some(ct) = pointer.as_ref() {
                if ct.get_metatype() == crate::dtype::type_metatype::TYPE_PTR {
                    if let Some(subct) = ct.get_ptr_to() {
                        // printCharacterConstant(str, op->getIn(1)->getAddr(), subct)
                        let in1addr = fd
                            .obank()
                            .get(op)
                            .and_then(|o| o.get_in(1))
                            .and_then(|v| fd.vbank().get(v).map(|vn| vn.get_addr().clone()));
                        if let Some(addr) = in1addr {
                            let mut chars_emitted: int4 = 0;
                            if self.print_character_constant(
                                arch,
                                &mut s,
                                &addr,
                                &subct,
                                &mut chars_emitted,
                            ) {
                                ok = true;
                            }
                        }
                    }
                }
            }
            if !ok {
                s.push_str("\"badstring\"");
            } else if self.out_lang == crate::kuna_lang::OutLang::Go {
                if let Some(pointer) = pointer.as_ref() {
                    self.push_go_string_pointer(&mut s, pointer, op);
                }
            }
            if let Some(ovn) = outvn {
                self.push_atom(&Atom::with_op_vn(
                    s,
                    TagType::VarToken,
                    crate::printlanguage::SyntaxHighlight::const_color,
                    op_key(op),
                    vn_key(ovn),
                ));
            } else {
                self.push_atom(&Atom::with_op(
                    s,
                    TagType::VarToken,
                    crate::printlanguage::SyntaxHighlight::const_color,
                    op_key(op),
                ));
            }
        }
    }
    fn push_stack_alloc_count_ir(
        &mut self, fd: &Funcdata, arch: &Architecture, count: VarnodeId, op: OpId,
    ) {
        let width = fd.vbank().get(count).unwrap().get_size();
        let ty = arch.types().get_base(width, crate::dtype::type_metatype::TYPE_UINT).unwrap();
        self.push_cast_open(&ty, op);
        self.push_vn_ir(fd, arch, count, op);
        self.push_cast_close(&ty);
    }

    fn stack_scope_array_name(&self, fd: &Funcdata, op: OpId) -> String {
        let mut name = format!("__kuna_stack_{:x}", op_key(op));
        let globals = fd.get_arch().global_name_scope();
        while self.declared_locals.iter().any(|local| local.name == name)
            || self.signature_param_names.values().any(|parameter| parameter == &name)
            || globals.as_ref().is_some_and(|globals| globals.has_symbol_name(&name))
        {
            name.push('_');
        }
        name
    }


    /// C++ `PrintC::opFloatInt2Float` (printc.cc:850): the integer→float
    /// conversion prints as a `(floatN)input` type-cast.  The input is the
    /// op's in0, unless that input is an implied `INT_ZEXT` (the C++
    /// `TypeOpFloatInt2Float::absorbZext`), in which case the ZEXT is absorbed
    /// and its source is the input — the zero-extension to the conversion's
    /// source width is implicit in the cast.  The cast's type is the output
    /// varnode's def-facing high type (`getOut()->getHighTypeDefFacing()`).
    /// With `option_nocasts` set the cast is suppressed and only the input
    /// prints.
    fn op_float_int2float_ir(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) {
        let in0 = fd.obank().get(op).and_then(|o| o.get_in(0));
        let vn0 = absorb_zext(fd, op)
            .and_then(|zext| fd.obank().get(zext).and_then(|o| o.get_in(0)))
            .or(in0);
        let cast_ty = if self.options.nocasts {
            None
        } else {
            fd.obank()
                .get(op)
                .and_then(|o| o.get_out())
                .and_then(|out| fd.vbank().get(out).map(|_| fd.vn_type_def_facing(out)))
        };
        if let Some(ct) = &cast_ty {
            self.push_cast_open(ct, op);
        }
        if let Some(vn) = vn0 {
            self.push_vn_ir(fd, arch, vn, op);
        }
        if let Some(ct) = &cast_ty {
            self.push_cast_close(ct);
        }
    }

    /// A pointer stored through a declared member can retain integer address
    /// arithmetic in the IR. Relocate its mapped base without scaling the byte
    /// offset a second time or treating unrelated integers as addresses; a
    /// consuming CAST already spells the pointer type, so it is not repeated.
    fn op_named_pointer_add_ir(
        &mut self, fd: &Funcdata, arch: &Architecture, op: OpId, reader: Option<OpId>,
    ) -> bool {
        use crate::dtype::type_metatype;
        if !self.options.header_carries_types && !self.options.struct_defs { return false; }
        let Some(operation) = fd.obank().get(op) else { return false };
        let (Some(out), Some(first), Some(second)) =
            (operation.get_out(), operation.get_in(0), operation.get_in(1)) else { return false };
        let (Some(a), Some(b)) = (fd.vbank().get(first), fd.vbank().get(second)) else { return false };
        let (constant, delta) = match (a.is_constant(), b.is_constant()) {
            (true, false) => (first, second),
            (false, true) => (second, first),
            _ => return false,
        };
        let pointer_type = |operation: OpId, output: VarnodeId| {
            self.partial_piece_type(fd, arch, output, operation, -1)
                .or_else(|| crate::kuna_bitcast::declared_member_type(fd, output))
                .filter(|ty| ty.get_metatype() == type_metatype::TYPE_PTR)
                .or_else(|| {
                    let ty = fd.vn_type_def_facing(output);
                    (ty.get_metatype() == type_metatype::TYPE_PTR).then_some(ty)
                })
        };
        let reader_op = reader.and_then(|r| fd.obank().get(r)).filter(|r| r.get_in(0) == Some(out));
        let reader_casts = reader_op.is_some_and(|r| r.code() == OpCode::CPUI_CAST);
        let pointer = pointer_type(op, out).or_else(|| {
            let cast = reader_op?;
            matches!(cast.code(), OpCode::CPUI_CAST | OpCode::CPUI_COPY)
                .then(|| pointer_type(reader?, cast.get_out()?)).flatten()
        });
        let Some(pointer) = pointer else { return false };
        let size = pointer.get_size();
        if !matches!(size, 4 | 8) || size != arch.types().get_size_of_pointer()
            || pointer.get_word_size() != Some(1)
            || fd.vbank().get(out).is_none_or(|v| v.get_size() != size)
        { return false; }
        let value = fd.vbank().get(constant).unwrap();
        if value.is_annotation() || value.get_size() != size
            || fd.vn_type_read_facing(delta, op).get_metatype() == type_metatype::TYPE_PTR
            || !scaled_index(fd, delta, 4)
        { return false; }
        let Some(base) = self.named_globals.object_address(fd, arch, value.get_offset()) else { return false };
        let Ok(word) = arch.types().get_base(size, type_metatype::TYPE_UINT) else { return false };
        if !reader_casts {
            self.push_cast_open(&pointer, op);
        }
        self.push_op(&tokens::BINARY_PLUS, Some(op_key(op)));
        self.push_cast_open(&word, op);
        self.push_atom(&Atom::with_op_vn(base, TagType::VarToken,
            crate::printlanguage::SyntaxHighlight::var_color, op_key(op), vn_key(constant)));
        self.push_cast_close(&word);
        self.push_vn_ir(fd, arch, delta, op);
        if !reader_casts {
            self.push_cast_close(&pointer);
        }
        true
    }

    fn op_aggregate_transfer_ir(
        &mut self, fd: &Funcdata, arch: &Architecture, op: OpId,
        transfer: crate::kuna_aggregatecast::Transfer,
    ) {
        let from = type_name_for_decl(&transfer.source, self.rt_ctx.clone()).0;
        let to = type_name_for_decl(&transfer.target, self.rt_ctx.clone()).0;
        self.push_bitcast_open(op, &from, &to);
        self.push_vn_ir_body(fd, arch, transfer.input, op);
    }

    /// Opens the reinterpretation of the operand pushed next as a `from` read
    /// back as a `to`: the union compound literal
    /// `((union { from from; to to; }){ .from = x }).to`, or under `compactc on`
    /// the `KUNA_BITCAST(from, to, x)` a project header defines as it.
    fn push_bitcast_open(&mut self, op: OpId, from: &str, to: &str) {
        use crate::printlanguage::SyntaxHighlight;
        static UNION: OpToken = op_token("", " }).to", 2, 66, false, TokenType::Postsurround, 0, 0);
        static MACRO: OpToken = op_token("", ")", 2, 66, false, TokenType::Postsurround, 0, 0);
        let text = if self.options.compact_c.bitcast_macro()
            && crate::kuna_compactc::macro_argument(from)
            && crate::kuna_compactc::macro_argument(to)
        {
            self.push_op(&MACRO, Some(op_key(op)));
            format!("{}({from}, {to}, ", crate::kuna_compactc::BITCAST)
        } else {
            self.push_op(&UNION, Some(op_key(op)));
            format!("((union {{ {from} from; {to} to; }}){{ .from = ")
        };
        self.push_atom(&Atom::syntax(text, TagType::TypeToken, SyntaxHighlight::type_color));
    }

    /// Opens the union that stores a float result's bits in the explicit word variable
    /// `op` assigns ([`crate::kuna_bitcast::word_result`]); the result expression closes it.
    fn push_word_result_open(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) {
        if self.out_lang != crate::kuna_lang::OutLang::C {
            return;
        }
        let Some(ty) = crate::kuna_bitcast::word_result(fd, op) else { return };
        if self.rt_ctx.ccarm {
            match ty.get_size() {
                4 => self.push_float_bits_open(arch, op, ty.get_metatype() == type_metatype::TYPE_INT),
                _ => self.push_double_bits_open(op),
            }
            return;
        }
        let float = if ty.get_size() == 4 { "float" } else { "double" };
        let word = type_name_for_decl(&ty, self.rt_ctx.clone()).0;
        self.push_bitcast_open(op, float, &word);
    }

    fn op_bit_transfer_ir(
        &mut self, fd: &Funcdata, arch: &Architecture, op: OpId,
        transfer: crate::kuna_bitcast::Transfer,
    ) {
        use crate::dtype::type_metatype;
        use crate::printlanguage::SyntaxHighlight;
        static RUST_BITS: OpToken = op_token("(", ").to_bits()", 2, 66, false, TokenType::Postsurround, 0, 0);
        if self.out_lang == crate::kuna_lang::OutLang::Go {
            self.op_go_bit_transfer(fd, arch, op, transfer);
            return;
        }
        if transfer.size == 8 && self.prints_words() {
            self.push_double_transfer(fd, arch, op, transfer.input, transfer.to_float);
            return;
        }
        let rust = self.out_lang == crate::kuna_lang::OutLang::Rust;
        let signed = transfer.target.get_metatype() == type_metatype::TYPE_INT;
        let pointer = transfer.target.get_metatype() == type_metatype::TYPE_PTR;
        if pointer { self.push_cast_open(&transfer.target, op); }
        let input = fd.vbank().get(transfer.input).unwrap();
        let bits = if transfer.size == 4 { "u32" } else { "u64" };
        let literal = |v: &crate::varnode::Varnode| {
            Atom::syntax(format!("0x{:x}{bits}", if transfer.size == 4 { u64::from(v.get_offset() as u32) } else { v.get_offset() }), TagType::Syntax, SyntaxHighlight::const_color)
        };
        if rust && transfer.to_float {
            self.push_op(&tokens::FUNCTION_CALL, Some(op_key(op)));
            self.push_atom(&Atom::syntax(
                if transfer.size == 4 { "f32::from_bits" } else { "f64::from_bits" },
                TagType::FuncToken, SyntaxHighlight::funcname_color));
            let word = declared_variable_type(fd, transfer.input)
                .is_some_and(|t| type_name_for_decl(&t, self.rt_ctx.clone()).0 == bits);
            if input.is_constant() {
                self.push_atom(&literal(input));
            } else if word {
                self.push_vn_ir_body(fd, arch, transfer.input, op);
            } else {
                self.push_op(self.lang().tok_typecast, Some(op_key(op)));
                self.push_vn_ir_body(fd, arch, transfer.input, op);
                self.push_atom(&Atom::syntax(bits, TagType::TypeToken, SyntaxHighlight::type_color));
            }
        } else if rust || input.is_constant() && !transfer.to_float {
            if signed { self.push_cast_open(&transfer.target, op); }
            if !input.is_constant() {
                self.push_op(&RUST_BITS, Some(op_key(op)));
                self.push_atom(&Atom::syntax("", TagType::BlankToken, SyntaxHighlight::no_color));
                self.push_vn_ir_body(fd, arch, transfer.input, op);
            } else if rust {
                self.push_atom(&literal(input));
            } else {
                self.push_constant_ir(input.get_offset(), transfer.size, op);
            }
            if signed { self.push_cast_close(&transfer.target); }
        } else {
            let word = match (transfer.size, signed) {
                (4, false) => "unsigned int",
                (4, true) => "int",
                (_, false) => "unsigned long long",
                (_, true) => "long long",
            };
            let float = if transfer.size == 4 { "float" } else { "double" };
            let (from, to) = if transfer.to_float { (word, float) } else { (float, word) };
            match (self.rt_ctx.ccarm, transfer.to_float) {
                (true, true) => self.push_bits_float_open(op),
                (true, false) => self.push_float_bits_open(arch, op, signed),
                _ => self.push_bitcast_open(op, from, to),
            }
            let source_word = transfer.source_pointer.then(|| {
                arch.types().get_base(transfer.size, type_metatype::TYPE_UINT).unwrap()
            });
            if let Some(word) = &source_word { self.push_cast_open(word, op); }
            self.push_vn_ir_body(fd, arch, transfer.input, op);
            if let Some(word) = &source_word { self.push_cast_close(word); }
        }
        if pointer { self.push_cast_close(&transfer.target); }
    }

    /// Does C's arithmetic conversion already perform this float widening?
    ///
    /// A `float` operand of a binary operation is converted to `double` when the
    /// other operand is a double constant.  The native operation remains
    /// double-width in the IR; only its redundant input cast is omitted in C.
    /// This deliberately excludes variable-variable arithmetic, where both
    /// explicit widenings are needed to preserve the operation's precision in
    /// the printed expression.  Rust has no such implicit conversion and keeps
    /// the cast.
    fn float_widening_is_c_promoted(
        &self,
        fd: &Funcdata,
        arch: &Architecture,
        op: OpId,
        read_op: Option<OpId>,
    ) -> bool {
        use crate::dtype::type_metatype;

        if self.out_lang != crate::kuna_lang::OutLang::C {
            return false;
        }
        let Some(read_op) = read_op else { return false };
        let Some(cast) = fd.obank().get(op) else { return false };
        let (Some(source_id), Some(widened_id)) = (cast.get_in(0), cast.get_out()) else {
            return false;
        };
        let model = crate::kuna_ctypes::CDataModel::from_types(&*arch.types());
        let (Some(source), Some(widened)) = (
            fd.vbank().get(source_id),
            fd.vbank().get(widened_id),
        ) else {
            return false;
        };
        // Implied union-field values can retain the union as their def-facing
        // type even though CPUI_FLOAT_FLOAT2FLOAT itself proves the operand is
        // floating.  Generic CPUI_CAST still needs the explicit floating type.
        let source_is_float = source.get_type_def_facing().get_metatype() == type_metatype::TYPE_FLOAT
            || cast.code() == OpCode::CPUI_FLOAT_FLOAT2FLOAT;
        if source.get_size() != model.float_size
            || !source_is_float
            || widened.get_size() != model.double_size
            || widened.get_type_def_facing().get_metatype() != type_metatype::TYPE_FLOAT
        {
            return false;
        }

        let Some(reader) = fd.obank().get(read_op) else { return false };
        if reader.num_input() != 2
            || !matches!(
                reader.code(),
                OpCode::CPUI_FLOAT_ADD
                    | OpCode::CPUI_FLOAT_SUB
                    | OpCode::CPUI_FLOAT_MULT
                    | OpCode::CPUI_FLOAT_DIV
            )
        {
            return false;
        }
        let Some(result) = reader.get_out().and_then(|vn| fd.vbank().get(vn)) else {
            return false;
        };
        if result.get_size() != model.double_size
            || result.get_type_def_facing().get_metatype() != type_metatype::TYPE_FLOAT
        {
            return false;
        }
        let (Some(in0), Some(in1)) = (reader.get_in(0), reader.get_in(1)) else {
            return false;
        };
        let other = if in0 == widened_id {
            in1
        } else if in1 == widened_id {
            in0
        } else {
            return false;
        };
        let Some(other) = fd.vbank().get(other) else { return false };
        if !other.is_constant()
            || other.get_size() != model.double_size
            || other.get_type_def_facing().get_metatype() != type_metatype::TYPE_FLOAT
        {
            return false;
        }
        let Some(format) = arch.translate().get_float_format(model.double_size) else {
            return false;
        };
        let (_, class) = format.get_host_float(other.get_offset());
        !matches!(
            class,
            kuna_num::float::floatclass::infinity | kuna_num::float::floatclass::nan
        )
    }

    /// (kuna) Under `nanignore none`, print a widening that quiets a possibly
    /// signaling NaN and feeds a round trip as a read through a volatile compound
    /// literal, so a C compiler cannot erase the `(float)(double)x` pair. GCC drops
    /// a bare `v = (volatile double){ x }` literal; the `*&` access keeps it.
    fn op_float_quiet_ir(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) -> bool {
        if self.out_lang != crate::kuna_lang::OutLang::C {
            return false;
        }
        let Some(cast) = fd.obank().get(op) else { return false };
        let (Some(input), Some(output)) = (cast.get_in(0), cast.get_out()) else { return false };
        if crate::p3_dataflow::kuna_floatquiet::can_elide(fd, input)
            || !crate::p3_dataflow::kuna_floatquiet::feeds_round_trip(fd, op)
        {
            return false;
        }
        let size = fd.vbank().get(output).unwrap().get_size();
        let Ok(ty) = arch.types().get_base(size, type_metatype::TYPE_FLOAT) else { return false };
        let name = type_name_for_decl(&ty, self.rt_ctx.clone()).0;
        static MATERIALIZE: OpToken = op_token("", " })", 2, 66, false, TokenType::Postsurround, 0, 0);
        self.push_op(&MATERIALIZE, Some(op_key(op)));
        self.push_atom(&Atom::syntax(format!("(*&(volatile {name}){{ "),
            TagType::TypeToken, crate::printlanguage::SyntaxHighlight::type_color));
        self.op_type_cast_ir_with(fd, arch, op, false);
        true
    }

    /// C++ `PrintC::opTypeCast` (printc.cc:468): the C cast-notation `(type)operand`
    /// form shared by `opCast` / `opFloatFloat2Float` / `opFloatTrunc`
    /// (printc.hh:332-341, all `{ opTypeCast(op); }`).  The cast's target type is
    /// the op's **output** varnode's def-facing high type
    /// (`op->getOut()->getHighTypeDefFacing()`) — never a hardcoded or opcode-keyed
    /// type — and the operand is in0.
    ///
    /// With `option_nocasts` the cast is suppressed and only the operand prints
    /// (the underlying value flows through, parenthesized by precedence).
    ///
    /// The `isPointerToArray()` / [`check_address_of_cast`](Self::check_address_of_cast)
    /// arm renders a pointer-to-array cast as an address-of `&sym` (dropping the
    /// spurious `(T(*)[n])` cast) when the input is the address of an array Symbol of
    /// the matching size.  It never fires for the scalar `CPUI_CAST` /
    /// float-conversion casts this routes (whose output is a scalar `floatN`/`intN`,
    /// not a pointer-to-array).
    fn op_type_cast_ir(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) {
        self.op_type_cast_ir_with(fd, arch, op, false)
    }

    /// (kuna) The declared type of the integer variable that this SUBPIECE writes
    /// whole, even if the value it writes there also serves as a pointer. A cast to
    /// the pointer type would assign a pointer to an integer.
    fn truncated_integer_target(&self, fd: &Funcdata, op: OpId, out: VarnodeId) -> Option<std::rc::Rc<Datatype>> {
        if self.out_lang != crate::kuna_lang::OutLang::C || fd.obank().get(op)?.code() != OpCode::CPUI_SUBPIECE {
            return None;
        }
        let value = fd.vbank().get(out)?;
        if value.is_implied() { return None; }
        let high = fd.high_bank().get(value.get_high()?)?;
        if high.kuna_symbol_offset() > 0 { return None; }
        let declared = high.kuna_symbol_type()?;
        (declared.get_size() == value.get_size()
            && matches!(declared.get_metatype(), type_metatype::TYPE_INT | type_metatype::TYPE_UINT))
            .then(|| std::rc::Rc::clone(declared))
    }

    /// [`op_type_cast_ir`](Self::op_type_cast_ir), leaving the cast out when
    /// `implied` (kuna `castimplied`: C's own conversion performs it).
    fn op_type_cast_ir_with(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId, implied: bool) {
        if arch.analysis_godwarfsig {
            if let Some(operation) = fd.obank().get(op) {
                if let (Some(input), Some(output)) = (operation.get_in(0), operation.get_out()) {
                    if self.push_pair_carrier(fd, arch, input, op, &fd.vn_type_def_facing(output)) {
                        return;
                    }
                }
            }
        }
        if self.out_lang == crate::kuna_lang::OutLang::Go {
            self.op_go_cast(fd, arch, op);
            return;
        }
        if self.options.bytearray_c
            && self
                .stmt_op
                .and_then(|stmt| fd.obank().get(stmt).and_then(|o| o.get_out()))
                .and_then(|vn| self.bytearray_access(fd, vn))
                .is_some()
        {
            if let Some(input) = crate::kuna_bytearrayc::integer_array_cast(fd, op) {
                let size = fd.vbank().get(input).unwrap().get_size();
                if let Ok(ty) = arch.types().get_base(size, type_metatype::TYPE_UINT) {
                    self.push_cast_open(&ty, op);
                    self.push_vn_ir(fd, arch, input, op);
                    self.push_cast_close(&ty);
                    return;
                }
            }
        }
        // C++ `opTypeCast` (printc.cc:468-484): when the target type is a
        // pointer-to-array, a CAST that is really an address-of an array Symbol
        // renders as `&sym` (dropping the spurious `(T(*)[n])` cast) instead of the
        // C cast form.  `checkAddressOfCast` decides this purely from the in/out
        // high types and the input's symbol/PTRSUB geometry — never opcode- or
        // name-keyed.
        let out_def = fd
            .obank()
            .get(op)
            .and_then(|o| o.get_out())
            .map(|out| fd.vn_type_def_facing(out));
        if self.out_lang == crate::kuna_lang::OutLang::Rust && !self.options.nocasts {
            if let (Some(target), Some(value)) = (out_def.as_ref(), fd.obank().get(op).and_then(|o| o.get_in(0))) {
                if self.push_rust_array_pointer(fd, arch, value, op, target) { return; }
            }
        }
        if out_def.as_ref().map(|t| t.is_pointer_to_array()).unwrap_or(false)
            && self.check_address_of_cast(fd, op)
        {
            let tok = self.lang_token(&tokens::ADDRESSOF);
            self.push_op(tok, Some(op_key(op)));
            if let Some(vn) = fd.obank().get(op).and_then(|o| o.get_in(0)) {
                self.push_vn_ir(fd, arch, vn, op);
            }
            return;
        }
        // (kuna `signedness`) A `(int)`/`(unsigned int)` whose operand is now
        // declared at that very type is a no-op token: dropping it leaves an
        // expression of exactly the same C type.
        let cast_ty = if self.options.nocasts || implied || self.sign_plan.drop_cast(fd, op) {
            None
        } else {
            fd.obank()
                .get(op)
                .and_then(|o| o.get_out())
                .map(|out| crate::kuna_bitcast::array_float_conversion(fd, op)
                    .unwrap_or_else(|| {
                        let ty = fd.vn_type_def_facing(out);
                        if ty.get_metatype() == type_metatype::TYPE_PTR {
                            self.truncated_integer_target(fd, op, out).unwrap_or(ty)
                        } else {
                            ty
                        }
                    }))
        };
        if self.out_lang == crate::kuna_lang::OutLang::Rust {
            if let (Some(ct), Some(vn)) = (cast_ty.as_ref(), fd.obank().get(op).and_then(|o| o.get_in(0))) {
                if self.push_rust_boolean_conversion(fd, arch, vn, op, ct) { return; }
                if self.push_rust_array_address_cast(fd, arch, vn, op, ct) { return; }
                if self.push_rust_integer_conversion(fd, arch, vn, op, ct, true) { return; }
            }
        }
        if let (Some(ct), Some(vn)) = (
            cast_ty.as_ref(),
            fd.obank().get(op).and_then(|o| o.get_in(0)),
        ) {
            if self.out_lang == crate::kuna_lang::OutLang::C
                && self.push_ptr_machine_int_cast(fd, arch, op, vn, ct)
            {
                return;
            }
        }
        if let Some(ct) = &cast_ty {
            self.push_cast_open(ct, op);
            self.record_field_cast(fd, op, ct);
        }
        if let Some(vn) = fd.obank().get(op).and_then(|o| o.get_in(0)) {
            let covered = cast_ty.as_ref().filter(|_| self.out_lang == crate::kuna_lang::OutLang::C)
                .and_then(|ct| crate::p9_emit::kuna_narrowmultiply::truncating_cast(fd, vn, ct));
            let outer = std::mem::replace(&mut self.narrow_product_cast, covered);
            self.push_vn_ir(fd, arch, vn, op);
            self.narrow_product_cast = outer;
        }
        if let Some(ct) = &cast_ty {
            self.push_cast_close(ct);
        }
    }

    /// (kuna `ptrintcast`) Pointer-to-integer conversion of a pointer formed
    /// from a named object in a space that is not host-addressed — the space is
    /// word-addressed, or it is not the default data space.  `(T)p` converts the
    /// host pointer the object reference printed as, so it truncates the host
    /// address instead of giving the machine value.  Print the machine value in
    /// the space's own address units: the object's base address plus the
    /// distance from the object, which C computes from the two pointers.
    pub(super) fn push_ptr_machine_int_cast(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        op: OpId,
        vn: VarnodeId,
        target: &std::rc::Rc<crate::dtype::Datatype>,
    ) -> bool {
        use crate::dtype::TypeFactory;
        if !matches!(
            target.get_metatype(),
            type_metatype::TYPE_INT | type_metatype::TYPE_UINT
        ) {
            return false;
        }
        let in_ty = fd.vn_type_read_facing(vn, op);
        if in_ty.get_metatype() != type_metatype::TYPE_PTR {
            return false;
        }
        let ptr_space = in_ty.get_pointer_space();
        let Some(base) = crate::p9_emit::kuna_ptrcastext::machine_base(fd, arch, ptr_space.as_ref())
        else {
            return false;
        };
        if !crate::p9_emit::kuna_ptrcastext::needs_machine_value(arch, &base.space)
            || !crate::p9_emit::kuna_ptrcastext::derives_from(fd, vn, &base)
        {
            return false;
        }
        let types = arch.types_rc();
        let ptr_size = fd
            .vbank()
            .get(vn)
            .map(|v| v.get_size())
            .unwrap_or(base.space.get_addr_size() as int4);
        let Ok(byte) = types.get_base(1, type_metatype::TYPE_INT) else { return false };
        let Ok(byteptr) = types.get_type_pointer(ptr_size, byte, base.space.get_word_size()) else {
            return false;
        };
        // Push the operators before their operands (the printer builds the
        // infix tree from the precedence stack).  The printed pointer values
        // are host addresses, so a word-addressed space's byte distance is
        // divided by its word size: (T)(((p - base) / ws) + addr).  A
        // byte-addressed space keeps the distance as it is.
        let word_size = base.space.get_word_size();
        self.push_cast_open(target, op);
        self.push_op(&tokens::BINARY_PLUS, Some(op_key(op)));
        if word_size > 1 {
            self.push_op(&tokens::DIVIDE, Some(op_key(op)));
        }
        self.push_op(&tokens::BINARY_MINUS, Some(op_key(op)));
        self.push_cast_open(&byteptr, op);
        self.push_vn_ir(fd, arch, vn, op);
        self.push_cast_close(&byteptr);
        self.push_cast_open(&byteptr, op);
        if base.address_of {
            self.push_op(&tokens::ADDRESSOF, Some(op_key(op)));
        }
        self.push_atom(&Atom::with_op_vn(
            base.name.clone(),
            TagType::VarToken,
            crate::printlanguage::SyntaxHighlight::global_color,
            op_key(op),
            vn_key(base.vn),
        ));
        self.push_cast_close(&byteptr);
        if word_size > 1 {
            if crate::kuna_wordc::applies(arch)
                && arch.manage().get_default_data_space().is_some_and(|s| s.get_index() == base.space.get_index())
            {
                // A DATA word spans one ccarm char but two host chars. Keep
                // the subtraction signed even when sizeof has unsigned type.
                self.push_atom(&Atom::syntax("(int)sizeof(int2)".to_string(), TagType::Syntax, crate::printlanguage::SyntaxHighlight::const_color));
            } else {
                self.push_constant_ir_fmt_sign(word_size as uintb, 4, op, display_format::NONE, false);
            }
        }
        self.push_constant_ir_fmt_sign(base.addr, target.get_size(), op, display_format::NONE, false);
        self.push_cast_close(target);
        true
    }

    /// C++ `PrintC::checkAddressOfCast` (printc.cc:396-438): check that the output
    /// data-type is a pointer to an array and the input data-type is a pointer to
    /// the element type, and that the input variable represents a Symbol with an
    /// array data-type of the same total size.  When this holds the CAST is the
    /// implicit array-to-pointer decay of taking `&sym`, so the cast is dropped in
    /// favor of `&sym`.  Returns `true` if the CAST can be rendered as `&`.
    fn check_address_of_cast(&self, fd: &Funcdata, op: OpId) -> bool {
        use crate::dtype::type_metatype;
        let dt0 = match fd
            .obank()
            .get(op)
            .and_then(|o| o.get_out())
            .and_then(|out| fd.vbank().get(out).map(|_| fd.vn_type_def_facing(out)))
        {
            Some(t) => t,
            None => return false,
        };
        let vnin = match fd.obank().get(op).and_then(|o| o.get_in(0)) {
            Some(v) => v,
            None => return false,
        };
        let dt1 = match fd.vbank().get(vnin).map(|_| fd.vn_type_read_facing(vnin, op)) {
            Some(t) => t,
            None => return false,
        };
        if dt0.get_metatype() != type_metatype::TYPE_PTR
            || dt1.get_metatype() != type_metatype::TYPE_PTR
        {
            return false;
        }
        let base0 = match dt0.get_ptr_to() {
            Some(b) => b,
            None => return false,
        };
        let mut base1 = match dt1.get_ptr_to() {
            Some(b) => b,
            None => return false,
        };
        if base0.get_metatype() != type_metatype::TYPE_ARRAY {
            return false;
        }
        let array_size = base0.get_size();
        let mut base0 = match base0.get_array_base() {
            Some(b) => b,
            None => return false,
        };
        while let Some(t) = base0.get_typedef().cloned() {
            base0 = t;
        }
        while let Some(t) = base1.get_typedef().cloned() {
            base1 = t;
        }
        // C++ tests Datatype *pointer* identity; the kuna factory interns every
        // data-type to a unique allocation, so `Rc::ptr_eq` is the faithful identity
        // check.  As a structural fallback (the element types here are scalars whose
        // `compare` is implemented) a `compare == 0` also counts as equal; a compare
        // STUB (`Err`) is treated as not-equal (conservative: never collapses a cast
        // it cannot prove redundant).
        let base_eq = std::rc::Rc::ptr_eq(&base0, &base1)
            || matches!(base0.compare(&base1, 10), Ok(0));
        if !base_eq {
            return false;
        }
        // The kuna `getSymbolEntry()` stand-in is the high's bound Symbol — a
        // `kuna_name` with the mapped `kuna_symbol_type`; `getSymbolOffset()==-1`
        // is the whole-symbol match.
        let mut symbol_type: Option<std::rc::Rc<crate::dtype::Datatype>> = None;
        let vnin_high = fd.vbank().get(vnin).and_then(|v| v.get_high());
        let whole_sym = vnin_high.and_then(|h| fd.high_bank().get(h)).and_then(|h| {
            if h.kuna_symbol_offset() == -1 {
                h.kuna_symbol_type().cloned()
            } else {
                None
            }
        });
        if let Some(st) = whole_sym {
            symbol_type = Some(st);
        } else if fd.vbank().get(vnin).map(|v| v.is_written()).unwrap_or(false) {
            let ptrsub = fd.vbank().get(vnin).and_then(|v| v.get_def());
            if let Some(ptrsub) = ptrsub {
                if fd.obank().get(ptrsub).map(|o| o.code()) == Some(OpCode::CPUI_PTRSUB) {
                    let root_in0 = fd.obank().get(ptrsub).and_then(|o| o.get_in(0));
                    let root_type = root_in0
                        .and_then(|vn| fd.vbank().get(vn).map(|_| fd.vn_type_read_facing(vn, ptrsub)));
                    if let Some(root_type) = root_type {
                        if root_type.get_metatype() == type_metatype::TYPE_PTR {
                            if let Some(root_ptr_to) = root_type.get_ptr_to() {
                                let off = fd
                                    .obank()
                                    .get(ptrsub)
                                    .and_then(|o| o.get_in(1))
                                    .and_then(|v| fd.vbank().get(v))
                                    .map(|v| v.get_offset())
                                    .unwrap_or(0) as int8;
                                // The virtual `getSubType` is `TypeSpacebase::getSubType`
                                // (type.cc:3411) for a spacebase root — it indexes the
                                // symbol-table Scope, which the bare `Datatype::get_sub_type`
                                // cannot reach (it routes to a `STUB(W6)` Err).  Route a
                                // spacebase through `Funcdata::spacebase_get_sub_type` (the
                                // ported `TypeSpacebase::getSubType`, funcdata_spacebase.rs),
                                // exactly as the spacebase-PTRSUB cast wave does; every other
                                // root keeps the pure `Datatype::get_sub_type`.
                                let resolved: Option<(std::rc::Rc<crate::dtype::Datatype>, int8)> =
                                    if root_ptr_to.get_metatype()
                                        == type_metatype::TYPE_SPACEBASE
                                    {
                                        fd.spacebase_get_sub_type(&root_ptr_to, off)
                                    } else {
                                        match root_ptr_to.get_sub_type(off) {
                                            Ok((sub, newoff)) => sub.map(|s| (s, newoff)),
                                            Err(_) => return false,
                                        }
                                    };
                                match resolved {
                                    Some((sub, newoff)) => {
                                        if newoff != 0 {
                                            return false;
                                        }
                                        symbol_type = Some(sub);
                                    }
                                    None => return false,
                                }
                            }
                        }
                    }
                }
            }
        }
        let symbol_type = match symbol_type {
            Some(s) => s,
            None => return false,
        };
        if symbol_type.get_metatype() != type_metatype::TYPE_ARRAY
            || symbol_type.get_size() != array_size
        {
            return false;
        }
        true
    }

    /// C++ `PrintC::opHiddenFunc` (printc.cc:494): the syntax represents `op`
    /// with a hidden (un-printed) one-input function — the input expression is
    /// printed without adornment, the [`tokens::HIDDEN`] token only guarding
    /// evaluation order.  Used by `opIntSext`/`opIntZext` to suppress an
    /// extension that is implied by integer promotion.
    fn op_hidden_func_ir(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) {
        self.push_op(&tokens::HIDDEN, Some(op_key(op)));
        if let Some(vn) = fd.obank().get(op).and_then(|o| o.get_in(0)) {
            self.push_vn_ir(fd, arch, vn, op);
        }
    }

    /// C++ `PrintC::opIntZext` (printc.cc:806): a zero-extension renders as an
    /// explicit `(uintN)`/`(intN)` cast when the cast strategy says the ZEXT is a
    /// cast (`isZextCast`), is hidden (`opHiddenFunc`) when the extension is
    /// implied by integer promotion in the surrounding expression
    /// (`option_hide_exts && isExtensionCastImplied`), and otherwise falls back to
    /// the functional `ZEXT(x)` form (`opFunc`).
    fn op_int_zext_ir(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        op: OpId,
        read_op: Option<OpId>,
    ) {
        let strat = match cast_strategy_for(arch) {
            Some(s) => s,
            // No type factory bound: degrade to the functional form, exactly as
            // the pre-cast-routing dispatch did.
            None => return self.op_func_ir(fd, arch, op),
        };
        let (outtype, intype) = match self.sext_zext_facing_types(fd, op) {
            Some(t) => t,
            None => return self.op_func_ir(fd, arch, op),
        };
        if strat.is_zext_cast(&outtype, &intype) {
            if self.options.hide_exts && self.is_extension_cast_implied(fd, &strat, op, read_op) {
                self.op_hidden_func_ir(fd, arch, op);
            } else if self.widen_drops(fd, arch, op, read_op) {
                self.op_hidden_func_ir(fd, arch, op);
            } else if self.implied_cast_drops(fd, arch, op, read_op) {
                self.op_type_cast_ir_with(fd, arch, op, true);
            } else {
                self.op_type_cast_ir(fd, arch, op);
            }
        } else {
            self.op_func_ir(fd, arch, op);
        }
    }

    /// (kuna) Print the sign extension `op` of 3, 5, 6 or 7 bytes with shifts, `(int)(x << 8) >> 8`.
    /// C has no such type: `undefined3` is an `unsigned int`, and a cast of it extends nothing.
    fn odd_sign_extension(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId, outtype: &std::rc::Rc<crate::dtype::Datatype>) -> bool {
        use crate::dtype::type_metatype::{TYPE_INT, TYPE_UINT};
        // The word C of Carmel restores the sign with `SEXT34` (`kuna_wordhelpers.rs`).
        if self.options.nocasts || self.rt_ctx.ccarm || self.out_lang != crate::kuna_lang::OutLang::C {
            return false;
        }
        let Some((input, size)) = fd.obank().get(op).and_then(|op| op.get_in(0)).and_then(|vn| Some((vn, fd.vbank().get(vn)?.get_size()))) else { return false };
        let width = outtype.get_size();
        if !matches!(size, 3 | 5..=7) || !matches!(width, 4 | 8) {
            return false;
        }
        let (Ok(signed), Ok(wide)) = (arch.types().get_base(width, TYPE_INT), arch.types().get_base(width, TYPE_UINT)) else { return false };
        let shift = (width - size) as u64 * 8;
        self.push_op(&tokens::SHIFT_RIGHT, Some(op_key(op)));
        self.push_cast_open(&signed, op);
        self.push_op(&tokens::SHIFT_LEFT, Some(op_key(op)));
        // `undefined3` is 4 bytes in C, and `undefined5` is 8.
        let narrow = width == 8 && size == 3;
        if narrow {
            self.push_cast_open(&wide, op);
        }
        self.push_vn_ir(fd, arch, input, op);
        if narrow {
            self.push_cast_close(&wide);
        }
        self.push_constant_ir_fmt_sign(shift, 0, op, display_format::FORCE_DEC, false);
        self.push_cast_close(&signed);
        self.push_constant_ir_fmt_sign(shift, 0, op, display_format::FORCE_DEC, false);
        true
    }

    /// C++ `PrintC::opIntSext` (printc.cc:819): the sign-extension analogue of
    /// [`op_int_zext_ir`] — renders as an explicit `(intN)`/`(uintN)` cast
    /// (`isSextCast`), is hidden when implied, or falls back to `SEXT(x)`.
    fn op_int_sext_ir(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        op: OpId,
        read_op: Option<OpId>,
    ) {
        let strat = match cast_strategy_for(arch) {
            Some(s) => s,
            None => return self.op_func_ir(fd, arch, op),
        };
        let (outtype, intype) = match self.sext_zext_facing_types(fd, op) {
            Some(t) => t,
            None => return self.op_func_ir(fd, arch, op),
        };
        if self.out_lang == crate::kuna_lang::OutLang::Rust && !self.options.nocasts {
            if let Some(narrow) = crate::kuna_rustextend::signed_text_input(&intype, &outtype) {
                self.push_cast_open(&outtype, op);
                self.push_op(self.lang().tok_typecast, Some(op_key(op)));
                let input = fd.obank().get(op).unwrap().get_in(0).unwrap();
                self.push_vn_ir(fd, arch, input, op);
                self.push_atom(&Atom::syntax(narrow, TagType::TypeToken,
                    crate::printlanguage::SyntaxHighlight::type_color));
                self.push_cast_close(&outtype);
                return;
            }
        }
        if strat.is_sext_cast(&outtype, &intype) && self.odd_sign_extension(fd, arch, op, &outtype) {
            return;
        }
        if strat.is_sext_cast(&outtype, &intype) {
            if self.options.hide_exts && self.is_extension_cast_implied(fd, &strat, op, read_op) {
                self.op_hidden_func_ir(fd, arch, op);
            } else if self.widen_drops(fd, arch, op, read_op) {
                self.op_hidden_func_ir(fd, arch, op);
            } else if self.implied_cast_drops(fd, arch, op, read_op) {
                self.op_type_cast_ir_with(fd, arch, op, true);
            } else {
                self.op_type_cast_ir(fd, arch, op);
            }
        } else {
            self.op_func_ir(fd, arch, op);
        }
    }

    /// C++ `PrintC::opSubpiece` (printc.cc:863-898).  A SUBPIECE marked for
    /// special printing (`doesSpecialPrinting`, set by `RuleSubRight` when the
    /// truncated input is a struct/union/array) extracts a composite member; it
    /// renders `symbol.field` via [`push_partial_symbol_ir`] (the symbol-mapped
    /// case, printc.cc:872-881) or `expr.field` via a struct `findTruncation`
    /// (printc.cc:882-888).  A non-special SUBPIECE falls to the cast/functional
    /// dispatch (the existing `is_subpiece_cast` → `opTypeCast` / `opFunc`).
    fn op_subpiece_ir(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId, read_op: Option<OpId>) {
        if self.out_lang == crate::kuna_lang::OutLang::Go {
            let view = fd.obank().get(op).and_then(|operation| operation.get_in(0))
                .and_then(|input| {
                    let source = self.go_value_type(fd, arch, input, op);
                    let store_type = read_op.and_then(|read| {
                        let reader = fd.obank().get(read)?;
                        if reader.code() != OpCode::CPUI_STORE { return None; }
                        self.go_value_type(fd, arch, reader.get_in(1)?, read).get_ptr_to()
                    });
                    let extraction = crate::kuna_gobyteextract::plan(fd, arch, op, read_op, &source, store_type)?;
                    let (name, _) = self.local_byte_array_name(fd, arch, input)?;
                    Some((extraction, name))
                });
            if let Some((extraction, name)) = view {
                self.push_op(&tokens::DEREFERENCE, Some(op_key(op)));
                self.push_cast_open(&extraction.pointer, op);
                self.push_go_call("unsafe.Add", op);
                self.push_op(&tokens::COMMA, Some(op_key(op)));
                self.push_go_call("unsafe.Pointer", op);
                self.push_op(&tokens::ADDRESSOF, Some(op_key(op)));
                self.push_atom(&Atom::with_op_vn(name, TagType::VarToken,
                    crate::printlanguage::SyntaxHighlight::var_color, op_key(op), vn_key(extraction.input)));
                self.push_constant_ir_fmt_sign(extraction.offset, 0, op, display_format::NONE, false);
                return;
            }
        }
        if self.out_lang == crate::kuna_lang::OutLang::C {
            let operation = fd.obank().get(op).unwrap();
            let input = operation.get_in(0).unwrap();
            let output = operation.get_out().and_then(|vn| fd.vbank().get(vn));
            let offset = operation.get_in(1).and_then(|vn| fd.vbank().get(vn));
            if output.is_some_and(|value| value.get_size() == 1)
                && offset.is_some_and(|value| value.is_constant())
                // Keep opaque vector lanes under their own option. Only use
                // byte subscripts for the floating transfer emitted here.
                && fd.vbank().get(input).and_then(|value| value.get_def())
                    .is_some_and(|definition| self.local_array_assignment(fd, arch, definition).is_some())
            {
                if let Some((name, element)) = self.local_byte_array_name(fd, arch, input) {
                    let byte = subpiece_byte_offset_for_composite(fd, op);
                    let size = fd.vbank().get(input).unwrap().get_size() as i64;
                    if byte >= 0 && byte < size {
                        let output = operation.get_out().unwrap();
                        let datatype = read_op
                            .map(|read| fd.vn_type_read_facing(output, read))
                            .unwrap_or_else(|| fd.vn_type_def_facing(output));
                        if !matches!(datatype.compare(&element, 10), Ok(0)) {
                            self.push_cast_open(&datatype, op);
                        }
                        self.push_op(&tokens::SUBSCRIPT, Some(op_key(op)));
                        self.push_atom(&Atom::with_op_vn(
                            name,
                            TagType::VarToken,
                            crate::printlanguage::SyntaxHighlight::var_color,
                            op_key(op),
                            vn_key(input),
                        ));
                        self.push_constant_ir(byte as u64, 4, op);
                        return;
                    }
                }
            }
        }
        use crate::dtype::type_metatype;
        if fd.obank().get(op).map(|o| o.does_special_printing()).unwrap_or(false) {
            let in0 = fd.obank().get(op).and_then(|o| o.get_in(0));
            if let Some(vn) = in0 {
                let ct = fd.vbank().get(vn).map(|_| fd.vn_type_read_facing(vn, op));
                if let Some(ct) = ct {
                    if ct.is_piece_structured() {
                        let byte_off = subpiece_byte_offset_for_composite(fd, op);
                        let out_sz = fd
                            .obank()
                            .get(op)
                            .and_then(|o| o.get_out())
                            .and_then(|v| fd.vbank().get(v))
                            .map(|v| v.get_size())
                            .unwrap_or(0);
                        // The kuna_name binding stands in for C++ getSymbol().
                        let high = fd.vbank().get(vn).and_then(|v| v.get_high());
                        let is_explicit =
                            fd.vbank().get(vn).map(|v| v.is_explicit()).unwrap_or(false);
                        let sym = high.and_then(|high| self.emitted_high_symbol(fd, high));
                        if let (Some((name, sym_off, Some(sym_type))), true) = (sym, is_explicit) {
                            let mut boff = byte_off;
                            if sym_off > 0 {
                                boff += sym_off as int8;
                            }
                            let slot =
                                if sym_type.needs_resolution() { 1 } else { 0 };
                            let smt = sym_type.get_metatype();
                            if (smt == type_metatype::TYPE_STRUCT
                                || smt == type_metatype::TYPE_UNION)
                                && self.push_partial_symbol_ir(
                                    fd,
                                    arch,
                                    &name,
                                    std::rc::Rc::clone(&sym_type),
                                    boff,
                                    out_sz,
                                    vn,
                                    op,
                                    slot,
                                    true,
                                )
                            {
                                return;
                            }
                            // Fall through to the cast/functional dispatch below.
                        } else {
                            if ct.get_metatype() == type_metatype::TYPE_STRUCT {
                                if let Ok(Some((idx, off2))) =
                                    ct.find_truncation(byte_off, out_sz, op, 1)
                                {
                                    if let Some(f) = ct.get_field(idx) {
                                        let extraction = super::kuna_fieldextract::plan(
                                            fd, op, &ct, idx, off2,
                                        );
                                        let word = extraction.as_ref()
                                            .filter(|taken| taken.pointer && !self.options.nocasts)
                                            .and_then(|_| arch.types()
                                                .get_base(f.field_type.get_size(), type_metatype::TYPE_UINT).ok());
                                        if off2 == 0 || extraction.is_some() {
                                            if let Some(extraction) = &extraction {
                                                if !self.options.nocasts {
                                                    self.push_cast_open(&extraction.target, op);
                                                }
                                                if extraction.shift != 0 {
                                                    self.push_op(&tokens::SHIFT_RIGHT, Some(op_key(op)));
                                                }
                                                if let Some(word) = &word {
                                                    self.push_cast_open(word, op);
                                                }
                                            }
                                            let fname = f.name.clone();
                                            let fident = f.ident;
                                            self.push_op(
                                                &tokens::OBJECT_MEMBER,
                                                Some(op_key(op)),
                                            );
                                            self.push_vn_ir(fd, arch, vn, op);
                                            self.push_atom(&Atom::field(
                                                fname,
                                                TagType::FieldToken,
                                                crate::printlanguage::SyntaxHighlight::no_color,
                                                0,
                                                fident,
                                                op_key(op),
                                            ));
                                            if let Some(extraction) = &extraction {
                                                if let Some(word) = &word {
                                                    self.push_cast_close(word);
                                                }
                                                if extraction.shift != 0 {
                                                    self.push_constant_ir(extraction.shift, 4, op);
                                                }
                                                if !self.options.nocasts {
                                                    self.push_cast_close(&extraction.target);
                                                }
                                            }
                                            return;
                                        }
                                    }
                                }
                            }
                        }
                        // Fall thru to functional/cast printing (printc.cc:889).
                    }
                }
            }
        }
        if let Some(slice) = crate::p9_emit::kuna_floatslice::recognize(fd, op) {
            self.op_float_slice_ir(fd, arch, op, slice);
            return;
        }
        if self.out_lang == crate::kuna_lang::OutLang::C {
            if let Some((slice, cast)) = crate::p9_emit::kuna_bytearrayslice::recognize(fd, op) {
                self.push_word_slice_ir(fd, arch, op, slice, cast);
                return;
            }
        }
        // A C cast of a `float` variable to a word would convert its number.
        let input = fd.obank().get(op).and_then(|o| o.get_in(0)).and_then(|vn| fd.vbank().get(vn));
        if self.prints_words() && input.is_some_and(|v| v.get_size() == 4 && !v.is_constant())
            && self.is_stored_float(fd, arch, op, 0)
        {
            self.op_func_ir(fd, arch, op);
            return;
        }
        if let Some((transfer, target)) =
            crate::kuna_bitcast::truncated_float_storage(fd, op)
        {
            self.push_cast_open(&target, op);
            self.op_bit_transfer_ir(fd, arch, op, transfer);
            self.push_cast_close(&target);
            return;
        }
        if let Some(slice) = crate::kuna_bitcast::shifted_float_storage(fd, op) {
            self.push_word_slice_ir(fd, arch, op, slice, false);
            return;
        }
        // Non-special-print SUBPIECE (printc.cc:892-897): isSubpieceCast decides
        // between opTypeCast and opFunc.
        // The cast arm was previously gated out because it tripped a spurious
        // `(int4)ptr` cast on condconstsub (a free SUBPIECE the call-return stub
        // had left in the IR).  That IR bug is now fixed (the call-return-recovery
        // + ActionDeindirect wave landed: condconstsub's `process` returns the
        // recovered call output, no spurious SUBPIECE), so the faithful dispatch
        // is restored.
        use crate::kuna_boolbyte::TruncationForm;
        match self.subpiece_cast_form(fd, arch, op) {
            Some(TruncationForm::Cast | TruncationForm::CastThroughByte)
                if self.out_lang == crate::kuna_lang::OutLang::Rust
                    && fd.obank().get(op).and_then(|operation| operation.get_out())
                        .is_some_and(|value| fd.vn_type_def_facing(value).get_metatype()
                            == crate::dtype::type_metatype::TYPE_BOOL) =>
            {
                self.op_bool_truncation_ir(fd, arch, op)
            }
            Some(TruncationForm::CastThroughByte) => self.op_bool_truncation_ir(fd, arch, op),
            Some(_) => {
                let implied = self.signed_piece.take_if(|piece| *piece == op).is_some()
                    || self.implied_cast_drops(fd, arch, op, read_op);
                self.op_type_cast_ir_with(fd, arch, op, implied)
            }
            None => self.op_func_ir(fd, arch, op),
        }
    }

    fn op_float_slice_ir(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        op: OpId,
        slice: crate::p9_emit::kuna_floatslice::Slice,
    ) {
        use crate::printlanguage::SyntaxHighlight;
        let rust = self.out_lang == crate::kuna_lang::OutLang::Rust;
        if rust {
            self.push_op(&tokens::FUNCTION_CALL, Some(op_key(op)));
            self.push_atom(&Atom::syntax(
                "f32::from_bits",
                TagType::FuncToken,
                SyntaxHighlight::funcname_color,
            ));
        } else {
            self.push_bitcast_open(op, "unsigned int", "float");
        }
        self.push_word_slice_ir(fd, arch, op, slice, true);
    }

    /// `(target_word)(source bits >> shift)`, reading a floating source's bits;
    /// `cast_source` widens an integer source to `source_word` first.
    fn push_word_slice_ir(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        op: OpId,
        slice: crate::p9_emit::kuna_floatslice::Slice,
        cast_source: bool,
    ) {
        self.push_cast_open(&slice.target_word, op);
        if slice.shift != 0 {
            self.push_op(&tokens::SHIFT_RIGHT, Some(op_key(op)));
        }
        if slice.source_float {
            let size = slice.source_word.get_size();
            self.op_bit_transfer_ir(
                fd,
                arch,
                op,
                crate::kuna_bitcast::Transfer {
                    input: slice.input,
                    target: slice.source_word,
                    size,
                    to_float: false,
                    source_pointer: false,
                },
            );
        } else if cast_source {
            self.push_cast_open(&slice.source_word, op);
            self.push_vn_ir(fd, arch, slice.input, op);
            self.push_cast_close(&slice.source_word);
        } else {
            self.push_vn_ir(fd, arch, slice.input, op);
        }
        if slice.shift != 0 {
            self.push_constant_ir(slice.shift, 4, op);
        }
        self.push_cast_close(&slice.target_word);
    }

    /// (kuna `boolbyte`) `(bool)(unsigned char)x`: a truncation into a `bool`
    /// whose operand may carry bits above the destination, which a bare
    /// `(bool)x` would test.
    fn op_bool_truncation_ir(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) {
        let output = fd.obank().get(op).and_then(|o| o.get_out());
        let out = output.and_then(|v| fd.vbank().get(v));
        let out_ty = output.and_then(|vn| fd.vbank().get(vn).map(|_| fd.vn_type_def_facing(vn)));
        let byte_ty = out.and_then(|v| {
            arch.types().get_base(v.get_size(), crate::dtype::type_metatype::TYPE_UINT).ok()
        });
        let (out_ty, byte_ty) = match (out_ty, byte_ty) {
            (Some(o), Some(b)) if !self.options.nocasts => (o, b),
            _ => return self.op_type_cast_ir(fd, arch, op),
        };
        if self.out_lang == crate::kuna_lang::OutLang::Rust
            && self.push_rust_truncated_boolean_conversion(fd, arch, op, &out_ty, &byte_ty)
        {
            return;
        }
        self.push_cast_open(&out_ty, op);
        self.push_cast_open(&byte_ty, op);
        if let Some(vn) = fd.obank().get(op).and_then(|o| o.get_in(0)) {
            self.push_vn_ir(fd, arch, vn, op);
        }
        self.push_cast_close(&byte_ty);
        self.push_cast_close(&out_ty);
    }

    /// C++ `castStrategy->isSubpieceCast(out->getHighTypeDefFacing(),
    /// in0->getHighTypeReadFacing(op), (uint4)in1->getOffset())` (printc.cc:892):
    /// `None` prints the functional form, `Some` a cast.
    fn subpiece_cast_form(
        &self,
        fd: &Funcdata,
        arch: &Architecture,
        op: OpId,
    ) -> Option<crate::kuna_boolbyte::TruncationForm> {
        use crate::kuna_boolbyte::TruncationForm;
        let strat = cast_strategy_for(arch)?;
        let outvn = fd.obank().get(op).and_then(|o| o.get_out())?;
        let invn = fd.obank().get(op).and_then(|o| o.get_in(0))?;
        let offset = fd
            .obank()
            .get(op)
            .and_then(|o| o.get_in(1))
            .and_then(|v| fd.vbank().get(v))
            .map(|v| v.get_offset())
            .unwrap_or(0) as uint4;
        let outv = fd.vbank().get(outvn)?;
        let outtype = fd.vn_type_def_facing(outvn);
        let out_size = outv.get_size();
        fd.vbank().get(invn)?;
        let intype = fd.vn_type_read_facing(invn, op);
        let intype = if intype.needs_resolution() {
            let slot = fd.obank().get(op).map(|o| o.get_slot(invn)).unwrap_or(-1);
            fd.find_resolve_facing(&intype, op, slot)
        } else {
            intype
        };
        // (kuna `boolbyte`) `isSubpieceCast` never saw a TYPE_BOOL destination
        // upstream, so a truncation into one falls to the functional arm and
        // prints the raw `SUB41(x,0)` intrinsic -- an undeclared identifier, the
        // class `subright` exists to keep out of the output.
        match crate::kuna_boolbyte::truncation_form(
            arch.bool_byte,
            &outtype,
            &intype,
            offset,
            out_size,
            || crate::kuna_boolbyte::value_mask(fd, invn),
        ) {
            TruncationForm::Upstream => {}
            form => return Some(form),
        }
        strat.is_subpiece_cast(&outtype, &intype, offset).then_some(TruncationForm::Cast)
    }

    /// The `(out->getHighTypeDefFacing(), in0->getHighTypeReadFacing(op))` type
    /// pair the C++ `opIntSext`/`opIntZext` feed to `isSextCast`/`isZextCast`
    /// (printc.cc:809/822).  Resolved through the bare-Varnode facing accessors
    /// (the W10 printc convention: by print-time the merged HighVariable type is
    /// already pinned onto the Varnode, so `getTypeDefFacing`/`getTypeReadFacing`
    /// equal the high-facing types the C++ reads). // STUB(W8 union findResolve)
    fn sext_zext_facing_types(
        &self,
        fd: &Funcdata,
        op: OpId,
    ) -> Option<(std::rc::Rc<crate::dtype::Datatype>, std::rc::Rc<crate::dtype::Datatype>)> {
        let outvn = fd.obank().get(op)?.get_out()?;
        let invn = fd.obank().get(op)?.get_in(0)?;
        let outtype = fd.vbank().get(outvn).map(|_| fd.vn_type_def_facing(outvn))?;
        let intype = fd.vbank().get(invn).map(|_| fd.vn_type_read_facing(invn, op))?;
        // (kuna) A one-element array read whole is its element (`b[0]`), which
        // extends as the element's type does.
        let intype = match intype.get_array_base() {
            Some(elem) if elem.get_size() == intype.get_size() => elem,
            _ => intype,
        };
        Some((outtype, intype))
    }

    /// C++ `castStrategy->isExtensionCastImplied(op, readOp)` (cast.cc:249) bridged
    /// through an immutable [`PrintCastContext`] over `&Funcdata`.  The predicate
    /// reads only IR shape + read-facing types (no mutation), so it runs on the
    /// `&Funcdata` print path.
    fn is_extension_cast_implied(
        &self,
        fd: &Funcdata,
        strat: &CastStrategyC,
        op: OpId,
        read_op: Option<OpId>,
    ) -> bool {
        if !self.lang().caps.integer_promotion {
            return false;
        }
        let ctx = PrintCastContext::new(fd);
        let op_ref = ctx.op_ref(op);
        let read_ref = read_op.map(|r| ctx.op_ref(r));
        strat.is_extension_cast_implied(&ctx, op_ref, read_ref)
    }

    /// (kuna) Does the zero extension `op`, read by `read_op`, print as a cast to its
    /// unsigned type? It is left out where C extends by itself.
    pub(super) fn zext_prints_cast(&self, fd: &Funcdata, arch: &Architecture, op: OpId, read_op: OpId) -> bool {
        let Some(strat) = cast_strategy_for(arch) else { return false };
        self.sext_zext_facing_types(fd, op).is_some_and(|(outtype, intype)| {
            outtype.get_metatype() == crate::dtype::type_metatype::TYPE_UINT
                && strat.is_zext_cast(&outtype, &intype)
                && !(self.options.hide_exts && self.is_extension_cast_implied(fd, &strat, op, Some(read_op)))
                && !self.widen_drops(fd, arch, op, Some(read_op))
                && !self.implied_cast_drops(fd, arch, op, Some(read_op))
        })
    }

    /// (kuna) The type the selector `vn` of the switch `op` prints cast to when
    /// C's promotion would carry bits the narrow p-code drops.  See
    /// [`crate::kuna_narrowselector`].
    fn narrow_selector_cast(
        &self,
        fd: &Funcdata,
        arch: &Architecture,
        op: OpId,
        vn: VarnodeId,
    ) -> Option<std::rc::Rc<crate::dtype::Datatype>> {
        if !self.lang().caps.integer_promotion {
            return None;
        }
        let strat = cast_strategy_for(arch)?;
        let ctx = PrintCastContext::new(fd);
        let vr = ctx.vn_ref(vn);
        crate::kuna_narrowselector::cast(fd, arch, &strat, &ctx, vr, op)
    }

    /// (kuna `castimplied`) Does C's own conversion already perform the cast `op`
    /// prints where `read_op` reads it?  See [`crate::kuna_castimplied`].
    fn implied_cast_drops(
        &self,
        fd: &Funcdata,
        arch: &Architecture,
        op: OpId,
        read_op: Option<OpId>,
    ) -> bool {
        if self.cast_implied.arm_dropped(op) {
            return true;
        }
        if !self.cast_implied.is_enabled() {
            return false;
        }
        let Some(strat) = cast_strategy_for(arch) else { return false };
        let view = ImpliedView { pc: self, fd, arch, strat };
        self.cast_implied.drops(&view, fd, op, read_op)
    }

    /// (kuna `castnarrow`) Does C's own conversion already perform the `(T)name`
    /// truncation printed for `vn`, the low piece of `name`, where `op` reads it?
    /// See [`crate::kuna_castnarrow::drops_partial`].
    #[allow(clippy::too_many_arguments)]
    fn partial_cast_drops(
        &self,
        fd: &Funcdata,
        arch: &Architecture,
        vn: VarnodeId,
        op: OpId,
        piece: &std::rc::Rc<crate::dtype::Datatype>,
        whole: &std::rc::Rc<crate::dtype::Datatype>,
        name: &str,
    ) -> bool {
        if !self.cast_implied.narrow_on() {
            return false;
        }
        let Some(strat) = cast_strategy_for(arch) else { return false };
        let view = ImpliedView { pc: self, fd, arch, strat };
        crate::kuna_castnarrow::drops_partial(&self.cast_implied, &view, fd, vn, op, piece, whole, name)
    }

    /// (kuna `castwiden`) Does the arithmetic `read_op` convert the widening `op`
    /// by itself?  The operand then prints as upstream's hidden extension, which
    /// keeps the parentheses the cast gave it (`p + (a + b)`, never `p + a + b`).
    /// See [`crate::kuna_castwiden`].
    fn widen_drops(&self, fd: &Funcdata, arch: &Architecture, op: OpId, read_op: Option<OpId>) -> bool {
        if !self.cast_implied.widen_on() || read_op.is_none() {
            return false;
        }
        let Some(strat) = cast_strategy_for(arch) else { return false };
        let view = ImpliedView { pc: self, fd, arch, strat };
        self.cast_implied.widen_drops(&view, fd, op, read_op)
    }

    /// (kuna `castwiden`) The suffix the constant `vn` read by `op` prints with
    /// so C converts the other operand itself: `Some(true)` for `UL`.  See
    /// [`crate::kuna_castwiden`].
    fn widen_suffix(&self, fd: &Funcdata, arch: &Architecture, vn: VarnodeId, op: OpId) -> Option<bool> {
        if !self.cast_implied.widen_literal() {
            return None;
        }
        let strat = cast_strategy_for(arch)?;
        let view = ImpliedView { pc: self, fd, arch, strat };
        self.cast_implied.widen_suffix(&view, fd, vn, op)
    }

    /// (kuna `castternary`) The casts to leave out of the arms of the conditional
    /// `iteregion` prints for `m`.  See [`crate::kuna_castternary`].
    fn conditional_arm_drops(
        &self,
        fd: &Funcdata,
        arch: &Architecture,
        m: &crate::p8_structure::kuna_iteregion::IteAssignMatch,
    ) -> Vec<OpId> {
        let Some(else_op) = m.else_op else { return Vec::new() };
        if !self.cast_implied.arms_enabled() || !self.lang().caps.ternary {
            return Vec::new();
        }
        let Some(strat) = cast_strategy_for(arch) else { return Vec::new() };
        let view = ImpliedView { pc: self, fd, arch, strat };
        crate::kuna_castternary::arm_drops(&self.cast_implied, &view, fd, [m.true_op, else_op], m.dest)
    }

    /// C++ `PrintC::pushType` (printc.cc:1540) for a base type, reduced to the
    /// cast use: emit the type name as a single type-token operand (the
    /// `(type)` half of a [`tokens::TYPECAST`]).  The full `pushTypeStart` /
    /// `buildTypeStack` declarator algorithm (pointer/array casts) is the next
    /// layer; this renders the base-type front of [`declarator_parts`], which
    /// is the only form the int→float cast produces (a scalar `floatN`).
    /// Open a conversion around an operand that is about to be pushed.
    ///
    /// (kuna outlang) C brackets the operand -- `(T)x`, a `Presurround` token
    /// whose type is pushed BEFORE the operand. Rust suffixes it -- `x as T`, a
    /// binary token whose type is the RIGHT operand and so must be pushed
    /// AFTER. Every cast site therefore brackets its operand push with
    /// `push_cast_open` / `push_cast_close` rather than emitting the type inline.
    /// Map a token from the opcode table onto the active language's spelling and
    /// precedence (`LangProfile::map_token`).
    pub(crate) fn lang_token(&self, tok: &'static OpToken) -> &'static OpToken {
        (self.lang().map_token)(tok)
    }

    /// (kuna outlang) Whether the operator on top of the stack is a comparison.
    pub(crate) fn top_is_comparison(&self) -> bool {
        self.revpol.last().is_some_and(|top| {
            top.tok.token_type == crate::printlanguage::TokenType::Binary
                && matches!(top.tok.print1, "==" | "!=" | "<" | "<=" | ">" | ">=")
        })
    }

    /// Push the operator for a field reached THROUGH a pointer.
    ///
    /// (kuna outlang) C has a dedicated token for it (`p->f`). Rust raw pointers
    /// have no auto-deref, so the same access is `(*p).f` -- the member token
    /// over an explicit dereference of the operand that follows. The
    /// parenthesizer supplies the parens on its own: `*` binds looser than `.`,
    /// so the deref lands in a group.
    fn push_member_through_pointer(&mut self, key: Option<crate::printlanguage::IrKey>) {
        match self.lang().forms.member {
            crate::kuna_lang::MemberForm::CArrow => {
                self.push_op(&tokens::POINTER_MEMBER, key);
            }
            crate::kuna_lang::MemberForm::RustDerefParen => {
                self.push_op(&tokens::OBJECT_MEMBER, key);
                self.push_op(&tokens::DEREFERENCE, key);
            }
        }
    }

    pub(crate) fn push_cast_open(&mut self, ct: &std::rc::Rc<crate::dtype::Datatype>, op: OpId) {
        match self.lang().forms.cast {
            crate::kuna_lang::CastForm::GoConversion => {
                self.push_op(&tokens::FUNCTION_CALL, Some(op_key(op)));
                self.push_cast_type(ct);
            }
            crate::kuna_lang::CastForm::PrefixParen => {
                self.push_op(&tokens::TYPECAST, Some(op_key(op)));
                self.push_cast_type(ct);
            }
            crate::kuna_lang::CastForm::PostfixAs => {
                let tok = self.lang().tok_typecast;
                self.push_op(tok, Some(op_key(op)));
            }
        }
    }

    /// Close a conversion opened by [`push_cast_open`], after the operand.
    pub(crate) fn push_cast_close(&mut self, ct: &std::rc::Rc<crate::dtype::Datatype>) {
        if self.lang().forms.cast == crate::kuna_lang::CastForm::PostfixAs {
            self.push_cast_type(ct);
        }
    }

    fn push_cast_type(&mut self, ct: &std::rc::Rc<crate::dtype::Datatype>) {
        let (front, back) = declarator_parts(ct, self.rt_ctx.clone());
        let mut name = front;
        name.push_str(&back);
        if self.out_lang == crate::kuna_lang::OutLang::Go && (name.starts_with('*') || name.starts_with("func(")) {
            name = format!("({name})");
        }
        // The C++ pushes a type Atom carrying the Datatype pointer; the kuna
        // emit path renders a TypeToken by its `name` alone (printc.rs:1464),
        // so a syntax-only TypeToken reproduces the cast's `(floatN)` text.
        self.push_atom(&Atom::syntax(
            name,
            TagType::TypeToken,
            crate::printlanguage::SyntaxHighlight::type_color,
        ));
    }

    pub(crate) fn output_brace(&self, style: BraceStyle) -> crate::prettyprint::BraceStyle {
        if self.out_lang == crate::kuna_lang::OutLang::Go {
            crate::prettyprint::BraceStyle::SameLineRequired
        } else {
            to_emit_brace(style)
        }
    }

    pub(crate) fn remember_go_parameter(&mut self, index: i32, name: &str) {
        self.signature_param_names.insert(index, crate::kuna_langgo::identifier(name));
    }

    pub(crate) fn go_loop_temporary(&self, index: i32) -> String {
        let mut name = format!("_kuna_first_{index}");
        while self.declared_locals.iter().any(|v| v.name == name)
            || self.signature_param_names.values().any(|v| v == &name)
        {
            name.push('_');
        }
        name
    }

    fn push_rust_format_plan(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        op: OpId,
        plan: super::kuna_rustfmtargs::Plan,
    ) {
        self.push_rust_format_plan_with_writer(fd, arch, op, plan, None);
    }

    fn push_rust_format_plan_with_writer(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        op: OpId,
        plan: super::kuna_rustfmtargs::Plan,
        writer: Option<super::kuna_rustfmtargs::Writer>,
    ) {
        self.push_op(&tokens::FUNCTION_CALL, Some(op_key(op)));
        self.push_atom(&Atom::with_op(plan.name, TagType::OpToken,
            crate::printlanguage::SyntaxHighlight::funcname_color, op_key(op)));
        for _ in &plan.arguments {
            self.push_op(&tokens::COMMA, Some(op_key(op)));
        }
        if let Some(writer) = writer {
            self.push_op(&tokens::COMMA, Some(op_key(op)));
            match writer {
                super::kuna_rustfmtargs::Writer::String { value: writer, pointer_bridge } => {
                    self.push_op(&super::kuna_langrust::rust_tokens::ADDRESSOF_MUT, Some(op_key(op)));
                    self.push_op(&tokens::DEREFERENCE, Some(op_key(op)));
                    self.push_op(self.lang().tok_typecast, Some(op_key(op)));
                    if pointer_bridge {
                        self.push_op(self.lang().tok_typecast, Some(op_key(op)));
                    }
                    self.push_vn_ir(fd, arch, writer, op);
                    if pointer_bridge {
                        self.push_atom(&Atom::syntax("*mut _", TagType::TypeToken,
                            crate::printlanguage::SyntaxHighlight::type_color));
                    }
                    self.push_atom(&Atom::syntax("*mut std::string::String", TagType::TypeToken,
                        crate::printlanguage::SyntaxHighlight::type_color));
                }
                super::kuna_rustfmtargs::Writer::Io(writer) => {
                    super::kuna_rustfmtio::push_writer(self, fd, arch, op, writer);
                }
            }
        }
        self.push_atom(&Atom::syntax(plan.literal, TagType::Syntax,
            crate::printlanguage::SyntaxHighlight::const_color));
        for argument in plan.arguments {
            if let super::kuna_rustfmtargs::Argument::String { data, length, pointer_bridge } = argument {
                self.push_op(&tokens::FUNCTION_CALL, Some(op_key(op)));
                self.push_atom(&Atom::syntax("std::str::from_utf8_unchecked", TagType::Syntax,
                    crate::printlanguage::SyntaxHighlight::funcname_color));
                self.push_op(&tokens::FUNCTION_CALL, Some(op_key(op)));
                self.push_atom(&Atom::syntax("std::slice::from_raw_parts", TagType::Syntax,
                    crate::printlanguage::SyntaxHighlight::funcname_color));
                self.push_op(&tokens::COMMA, Some(op_key(op)));
                self.push_op(self.lang().tok_typecast, Some(op_key(op)));
                if pointer_bridge {
                    self.push_op(self.lang().tok_typecast, Some(op_key(op)));
                }
                self.push_vn_ir(fd, arch, data, op);
                if pointer_bridge {
                    self.push_atom(&Atom::syntax("*const _", TagType::TypeToken,
                        crate::printlanguage::SyntaxHighlight::type_color));
                }
                self.push_atom(&Atom::syntax("*const u8", TagType::TypeToken,
                    crate::printlanguage::SyntaxHighlight::type_color));
                self.push_op(self.lang().tok_typecast, Some(op_key(op)));
                self.push_vn_ir(fd, arch, length, op);
                self.push_atom(&Atom::syntax("usize", TagType::TypeToken,
                    crate::printlanguage::SyntaxHighlight::type_color));
                continue;
            }
            let super::kuna_rustfmtargs::Argument::Primitive { pointer, primitive } = argument else {
                unreachable!();
            };
            self.push_op(&tokens::ADDRESSOF, Some(op_key(op)));
            self.push_op(&tokens::DEREFERENCE, Some(op_key(op)));
            self.push_op(self.lang().tok_typecast, Some(op_key(op)));
            self.push_op(self.lang().tok_typecast, Some(op_key(op)));
            self.push_vn_ir(fd, arch, pointer, op);
            self.push_atom(&Atom::syntax("*const _", TagType::TypeToken,
                crate::printlanguage::SyntaxHighlight::type_color));
            self.push_atom(&Atom::syntax(format!("*const {primitive}"),
                TagType::TypeToken, crate::printlanguage::SyntaxHighlight::type_color));
        }
    }

    /// C++ `PrintC::opCall` (printc.cc:613) / `PrintC::opCallind` (printc.cc:657):
    /// the functional `callee(arg1, arg2, ...)` form over the recovered call
    /// inputs.
    ///
    /// For a direct CALL the callee name is recovered from the \e fspec annotation
    /// in0 (the registered call-spec name, else `func_<addr>`/`sub_<addr>`); the
    /// arguments are `in[1..]`.  For a CALLIND the callee is `(*funcptr)` where the
    /// funcptr is `in[0]` and the arguments are `in[1..]`.  The hidden-`this` slot
    /// (`getHiddenThisSlot`) is the C++ method-invocation hook (always -1 here —
    /// the C++ `int4 skip = -1;` for the direct case, no C++ method format yet).
    fn op_call_ir(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) {
        self.push_java_call_note(fd, arch, op);
        if !arch.analysis_godwarfsig {
            self.op_call_raw_ir(fd, arch, op);
            return;
        }
        let projection = if self.rt_ctx.go_pair_types.is_some() {
            self.push_go_pair_call_adapter(fd, arch, op)
        } else if let Some(index) = super::kuna_gopairreturns::call_projection(fd, arch, op) {
            self.push_op(&tokens::OBJECT_MEMBER, Some(op_key(op)));
            Some(index)
        } else { None };
        self.op_call_raw_ir(fd, arch, op);
        if let Some(index) = projection { self.push_go_pair_projection(op, index); }
    }

    pub(crate) fn op_call_raw_ir(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) {
        if self.out_lang == crate::kuna_lang::OutLang::Rust && arch.rust_fmt.writers() {
            if let Some(plan) = super::kuna_rustfmtio::recover(fd, arch, op) {
                let result = if plan.signed_result {
                    &super::kuna_rustfmtio::WITH_SIGNED_RESULT
                } else {
                    &super::kuna_rustfmtio::WITH_UNSIGNED_RESULT
                };
                self.push_op(result, Some(op_key(op)));
                self.push_atom(&Atom::syntax("", TagType::BlankToken,
                    crate::printlanguage::SyntaxHighlight::no_color));
                self.push_rust_format_plan_with_writer(fd, arch, op, plan.format,
                    Some(super::kuna_rustfmtargs::Writer::Io(plan.writer)));
                return;
            }
        }
        if self.out_lang == crate::kuna_lang::OutLang::Rust && arch.rust_fmt.writers() {
            if let Some(plan) = super::kuna_rustfmtwrite::recover(fd, arch, op) {
                if plan.result_type.is_some() {
                    self.push_op(self.lang().tok_typecast, Some(op_key(op)));
                }
                self.push_op(&tokens::FUNCTION_CALL, Some(op_key(op)));
                self.push_op(&tokens::OBJECT_MEMBER, Some(op_key(op)));
                self.push_op(&super::kuna_rustfmtwrite::WITH_WRITE, Some(op_key(op)));
                self.push_atom(&Atom::syntax("", TagType::BlankToken,
                    crate::printlanguage::SyntaxHighlight::no_color));
                self.push_rust_format_plan_with_writer(fd, arch, op, plan.format,
                    Some(super::kuna_rustfmtargs::Writer::String { value: plan.writer, pointer_bridge: plan.pointer_bridge }));
                self.push_atom(&Atom::syntax("is_err", TagType::Syntax,
                    crate::printlanguage::SyntaxHighlight::funcname_color));
                self.push_atom(&Atom::syntax("", TagType::BlankToken,
                    crate::printlanguage::SyntaxHighlight::no_color));
                if let Some(result_type) = plan.result_type {
                    self.push_atom(&Atom::syntax(result_type, TagType::TypeToken,
                        crate::printlanguage::SyntaxHighlight::type_color));
                }
                return;
            }
        }
        if self.out_lang == crate::kuna_lang::OutLang::Rust && arch.rust_fmt.recovers() {
            if let Some(plan) = super::kuna_rustfmtpieces::recover(fd, arch, op) {
                self.push_rust_format_plan(fd, arch, op, plan);
                return;
            }
        }
        if self.out_lang == crate::kuna_lang::OutLang::Rust && arch.rust_fmt.recovers() {
            if let Some(plan) = super::kuna_rustfmtpanic::recover(fd, arch, op) {
                self.push_rust_format_plan(fd, arch, op, plan);
                return;
            }
        }
        if self.out_lang == crate::kuna_lang::OutLang::Rust && arch.rust_fmt.recovers() {
            if let Some(plan) = super::kuna_rustfmtresult::recover(fd, arch, op) {
                self.push_op(&tokens::FUNCTION_CALL, Some(op_key(op)));
                self.push_atom(&Atom::with_op("std::ptr::write", TagType::OpToken,
                    crate::printlanguage::SyntaxHighlight::funcname_color, op_key(op)));
                self.push_op(&tokens::COMMA, Some(op_key(op)));
                self.push_op(self.lang().tok_typecast, Some(op_key(op)));
                if plan.pointer_bridge {
                    self.push_op(self.lang().tok_typecast, Some(op_key(op)));
                }
                self.push_vn_ir(fd, arch, plan.destination, op);
                if plan.pointer_bridge {
                    self.push_atom(&Atom::syntax("*mut _", TagType::TypeToken,
                        crate::printlanguage::SyntaxHighlight::type_color));
                }
                self.push_atom(&Atom::syntax("*mut std::string::String", TagType::TypeToken,
                    crate::printlanguage::SyntaxHighlight::type_color));
                self.push_rust_format_plan(fd, arch, op, plan.format);
                return;
            }
        }
        if self.out_lang == crate::kuna_lang::OutLang::Rust && arch.rust_fmt.recovers() {
            if let Some(plan) = super::kuna_rustfmtargs::recover(fd, arch, op)
                .or_else(|| super::kuna_rustfmtconstructor::recover(fd, arch, op))
            {
                self.push_rust_format_plan(fd, arch, op, plan);
                return;
            }
        }
        if self.out_lang == crate::kuna_lang::OutLang::Rust && arch.rust_fmt.recovers() {
            if let Some((name, literal)) = super::kuna_rustfmtliteral::recover(fd, arch, op) {
                self.push_op(&tokens::FUNCTION_CALL, Some(op_key(op)));
                self.push_atom(&Atom::with_op(name, TagType::OpToken,
                    crate::printlanguage::SyntaxHighlight::funcname_color, op_key(op)));
                self.push_atom(&Atom::syntax(literal, TagType::Syntax,
                    crate::printlanguage::SyntaxHighlight::const_color));
                return;
            }
        }
        let opc = fd.obank().get(op).expect("op_call_ir: stale op").code();
        let nin = fd.obank().get(op).map(|o| o.num_input()).unwrap_or(0);
        let proto = fd.get_call_specs_index(op).map(|index| fd.get_call_specs(index).proto());
        self.push_word_result_open(fd, arch, op);
        let result_conversion = self.push_call_result_open(fd, arch, op);
        self.push_op(&tokens::FUNCTION_CALL, Some(op_key(op)));

        if opc == OpCode::CPUI_CALLIND {
            // CALLIND: `(*funcptr)(args)` (C++ `PrintC::opCallind`, printc.cc:657).
            // `function_call` is already pushed above; push the `dereference` that
            // wraps the callee.  The operand push ORDER is load-bearing: the RPN
            // emitter (`pushVnImplied`) pops operands off the stack in reverse, so
            // C++ pushes the implied varnodes in REVERSE so they emit forward.  The
            // `count==1` vs `count>1` split (printc.cc:669-690) also differs in which
            // operand is pushed first, so it must be replicated exactly — pushing
            // the callee first and the args forward (the prior code) mis-associates
            // the unary `dereference` with the first argument, printing a spurious
            // `(*(funcptr,arg0))(arg1)` CONCAT-looking grouping.  No hidden-`this`
            // slot here (`skip = -1`), so `count = numInput - 1`.
            let go_function = self.out_lang == crate::kuna_lang::OutLang::Go
                && fd.obank().get(op).and_then(|o| o.get_in(0)).is_some_and(|callee| {
                    let ty = self.go_value_type(fd, arch, callee, op);
                    declarator_parts(&ty, self.rt_ctx.clone()).0.starts_with("func(")
                });
            if !go_function { self.push_op(&tokens::DEREFERENCE, Some(op_key(op))); }
            let count = nin - 1;
            if count >= 1 {
                // One or more parameters (C++ printc.cc:669-686): the callee (in0) is
                // the operand the unary `dereference` wraps, so it MUST be pushed
                // before the argument operands.  C++ pushes the callee first only in
                // its `count>1` arm and (for `count==1`) pushes the arg then callee —
                // because its `pushVnImplied` pops the operand stack LIFO.  The kuna
                // emitter pops the operand list FIFO (the direct-CALL path below
                // already relies on forward push order), so a single unified arm
                // suffices: callee first, then `(count-1)` comma operators, then the
                // args in source order (in[1] .. in[numInput-1]).  Pushing the callee
                // *after* the args (the prior code) mis-associated the dereference
                // with the first argument, printing a spurious `(*(funcptr,arg0))(..)`
                // CONCAT-looking grouping.  No hidden-`this` slot (`skip = -1`), so
                // `count = numInput - 1`.
                if let Some(callee) = fd.obank().get(op).and_then(|o| o.get_in(0)) {
                    self.push_vn_ir(fd, arch, callee, op);
                }
                for _ in 0..(count - 1) {
                    self.push_op(&tokens::COMMA, Some(op_key(op)));
                }
                for i in 1..nin {
                    if let Some(vn) = fd.obank().get(op).and_then(|o| o.get_in(i)) {
                        self.push_call_argument_ir(fd, arch, vn, op, i, proto);
                    }
                }
            } else {
                // Void indirect call: the callee expression then an empty arg token.
                if let Some(callee) = fd.obank().get(op).and_then(|o| o.get_in(0)) {
                    self.push_vn_ir(fd, arch, callee, op);
                }
                self.push_atom(&Atom::syntax(
                    "",
                    TagType::BlankToken,
                    crate::printlanguage::SyntaxHighlight::no_color,
                ));
            }
            self.push_call_result_close(result_conversion, op);
            return;
        }

        // Direct CALL: the callee name from the fspec annotation.
        let first_argument = self.push_go_direct_method(fd, arch, op).unwrap_or_else(|| {
            let name = self.call_callee_name(fd, op);
            for scope in self.call_scope_prefix(fd, arch, op, &name) {
                self.push_op(&tokens::SCOPE, None);
                self.push_atom(&Atom::syntax(
                    scope,
                    TagType::Syntax,
                    crate::printlanguage::SyntaxHighlight::global_color,
                ));
            }
            self.push_atom(&Atom::with_op(
                name,
                TagType::FuncToken,
                crate::printlanguage::SyntaxHighlight::funcname_color,
                op_key(op),
            ));
            1
        });
        let count = nin - first_argument;
        if count > 0 {
            for _ in 0..(count - 1) {
                self.push_op(&tokens::COMMA, Some(op_key(op)));
            }
            for i in first_argument..nin {
                if let Some(vn) = fd.obank().get(op).and_then(|o| o.get_in(i)) {
                    self.pointer_candidate = if self.pointer_record.is_some() && !self.emit.emits_markup() {
                        let view = PointerView { pc: self, fd };
                        let nocasts = self.options.nocasts;
                        crate::kuna_pointerargs::argument(&view, fd, arch, op, i, nocasts)
                            .or_else(|| {
                                (!nocasts)
                                    .then(|| crate::kuna_pointerargs::array_argument(&view, fd, op, i))
                                    .flatten()
                            })
                            .or_else(|| {
                                (!nocasts)
                                    .then(|| crate::kuna_pointerargs::literal_argument(fd, op, i))
                                    .flatten()
                            })
                            .or_else(|| {
                            let size = fd.vbank().get(vn).map(|value| value.get_size()).unwrap_or(0);
                            (!nocasts
                                && !crate::kuna_indirectargs::is_indirect_value(proto, i, size)
                                && !self.is_value_indirect_input(fd, vn))
                            .then(|| crate::kuna_pointerargs::value_argument(&view, fd, op, i))
                            .flatten()
                        })
                    } else {
                        None
                    };
                    self.push_call_argument_ir(fd, arch, vn, op, i, proto);
                    self.pointer_candidate = None;
                }
            }
        } else {
            // Void function: empty token (C++ blanktoken).
            self.push_atom(&Atom::syntax(
                "",
                TagType::BlankToken,
                crate::printlanguage::SyntaxHighlight::no_color,
            ));
        }
        self.push_call_result_close(result_conversion, op);
    }

    fn push_go_direct_method(
        &mut self, fd: &Funcdata, arch: &Architecture, op: OpId,
    ) -> Option<i32> {
        use super::kuna_langgo::identifier;

        if self.out_lang != crate::kuna_lang::OutLang::Go {
            return None;
        }
        let method = super::kuna_gomethod::direct_method(fd, arch, op)?;
        let shadowed = self.signature_param_names.values().any(|name| name == &method.type_name)
            || self.declared_locals.iter().any(|local| identifier(&local.name) == method.type_name);
        let (name, first_argument) = if shadowed {
            let receiver = fd.vbank().get(method.receiver)?;
            if receiver.is_implied() || receiver.is_constant() {
                return None;
            }
            let ty = receiver.get_high()
                .and_then(|high| self.declared_local(high))
                .and_then(|local| local.ty.clone())
                .or_else(|| declared_variable_type(fd, method.receiver))?;
            if !method.has_selector_type(&ty) {
                return None;
            }
            self.push_op(&tokens::OBJECT_MEMBER, Some(op_key(op)));
            self.push_vn_ir(fd, arch, method.receiver, op);
            (method.member, 2)
        } else {
            (format!("(*{}).{}", method.type_name, method.member), 1)
        };
        self.push_atom(&Atom::with_op(
            name,
            TagType::OpToken,
            crate::printlanguage::SyntaxHighlight::funcname_color,
            op_key(op),
        ));
        Some(first_argument)
    }

    fn emit_indirect_input_aliases(&mut self, fd: &Funcdata, arch: &Architecture) {
        if self.out_lang != crate::kuna_lang::OutLang::C { return; }
        let inputs = crate::kuna_indirectargs::mutable_inputs(fd);
        if inputs.is_empty() { return; }
        let mut occupied: Vec<String> = fd.high_bank().iter()
            .filter_map(|(high, _)| self.emitted_high_name(fd, high)).collect();
        occupied.extend(self.signature_param_names.values().cloned());
        let occupied = declaration_occupied_names(fd, occupied);
        let mut names = crate::kuna_dedupvardecls::DeclNameUniquifier::new(
            std::iter::empty::<&str>(), occupied.iter().map(String::as_str),
        );
        let taken = global_names_taken(fd, arch);
        for input in inputs {
            let parameter = self.signature_param_names.get(&input.slot).cloned()
                .expect("indirect input alias requires an emitted parameter");
            let high = input.highs[0];
            let mut markup = MarkupRef::none();
            markup.symref = fd.kuna_high_symbol_wire_id(high).or_else(|| {
                decl_rep_varnode(fd, high).and_then(|vn| fd.vbank().get(vn))
                    .map(|vn| vn.get_create_index() as uintb)
            });
            let name = names.unique_with(&format!("{parameter}_addr"), &taken);
            for high in input.highs {
                self.local_name_overrides.insert(high, name.clone());
                self.indirect_input_aliases.insert(high);
            }
            let (front, back) = declarator_parts(&input.pointer_type, self.rt_ctx.clone());
            self.cast_implied.record_param(&name, format!("{front}{back}"));
            self.pointer_decls.record(&name, &front, &back, false);
            self.emit.tag_line();
            let declaration = self.emit.begin_var_decl(&markup);
            self.emit.tag_type(&front, SyntaxHighlight::TypeColor, &markup);
            if !front.ends_with('*') { self.emit.spaces(1, 0); }
            self.emit.tag_variable(&name, SyntaxHighlight::VarColor, &markup);
            self.emit.print(&format!("{back} = &"), SyntaxHighlight::NoColor);
            self.emit.tag_variable(&parameter, SyntaxHighlight::VarColor, &markup);
            self.emit.end_var_decl(declaration);
            self.emit.print(";", SyntaxHighlight::NoColor);
        }
        self.emit.tag_line();
    }

    /// (kuna) `base`, with a suffix if the function or the program uses the name for
    /// something else, for a local that keeps the result of the function `provider`.
    pub(super) fn unused_local(&self, fd: &Funcdata, arch: &Architecture, base: &str, provider: &str) -> String {
        let mut occupied: Vec<String> = fd.high_bank().iter()
            .filter_map(|(high, _)| self.emitted_high_name(fd, high)).collect();
        occupied.extend(self.signature_param_names.values().cloned());
        occupied.push(provider.to_owned());
        let occupied = declaration_occupied_names(fd, occupied);
        crate::kuna_dedupvardecls::DeclNameUniquifier::new(
            std::iter::empty::<&str>(), occupied.iter().map(String::as_str),
        ).unique_with(base, &global_names_taken(fd, arch))
    }

    /// (kuna) Declare the local that keeps the entry stack pointer, if the function uses
    /// it. The environment knows the value of this entry only until another function runs,
    /// so the declaration takes it, ahead of every statement.
    fn emit_entry_stack(&mut self, fd: &Funcdata, arch: &Architecture) {
        use crate::kuna_callerstack::{ENTRY_LOCAL, ENTRY_SP};
        if !self.uses_saved_return(fd, arch) {
            return;
        }
        let name = self.unused_local(fd, arch, ENTRY_LOCAL, ENTRY_SP);
        // A pointer to DATA has two bytes.
        self.unit_calls.record_sized(ENTRY_SP, 2);
        self.emit.tag_line();
        self.emit.print("void *", SyntaxHighlight::TypeColor);
        self.emit.print(&name, SyntaxHighlight::VarColor);
        self.emit.print(" = ", SyntaxHighlight::NoColor);
        self.emit.print(ENTRY_SP, SyntaxHighlight::FuncnameColor);
        self.emit.print("();", SyntaxHighlight::NoColor);
        self.emit.tag_line();
        self.entry_stack = Some(name);
    }

    fn push_call_argument_ir(
        &mut self, fd: &Funcdata, arch: &Architecture, vn: VarnodeId, op: OpId, slot: i32,
        proto: Option<&crate::fspec::FuncProto>,
    ) {
        if self.push_extended_call_argument(fd, arch, vn, op, slot) { return; }
        if self.out_lang == crate::kuna_lang::OutLang::Go {
            if let Some(target) = proto.filter(|p| p.has_store()).and_then(|p| p.get_param(slot - 1)).and_then(|p| p.get_type()) {
                self.push_go_value_as(fd, arch, vn, op, target);
            } else { self.push_vn_ir(fd, arch, vn, op); }
            return;
        }
        if self.out_lang == crate::kuna_lang::OutLang::Rust && !self.options.nocasts {
            if let Some(target) = proto.filter(|p| p.has_store()).and_then(|p| p.get_param(slot - 1)).and_then(|p| p.get_type()) {
                if self.push_rust_array_pointer(fd, arch, vn, op, target)
                    || self.push_rust_integer_as(fd, arch, vn, op, target)
                { return; }
            }
        }
        if self.out_lang != crate::kuna_lang::OutLang::C
            || !crate::kuna_indirectargs::is_indirect_value(
                proto, slot, fd.vbank().get(vn).map(|value| value.get_size()).unwrap_or(0),
            )
        {
            if !self.push_select_argument(fd, arch, vn, op) {
                self.push_vn_ir(fd, arch, vn, op);
            }
            return;
        }
        let mut mods = self.context.mods();
        if (self.check_array_deref(fd, vn) || self.is_value_indirect_input(fd, vn))
            && !self.context.is_set(modifiers::FORCE_POINTER)
        {
            mods |= modifiers::PRINT_LOAD_VALUE;
        } else {
            self.push_op(&tokens::DEREFERENCE, Some(op_key(op)));
        }
        self.push_vn_ir_m(fd, arch, vn, op, mods);
    }

    /// Recover the printed callee name for a direct CALL (C++ `PrintC::opCall`'s
    /// fspec-name branch): the registered call-spec name, else
    /// `genericFunctionName(entryaddress)` (`func_<addr>` / `sub_<addr>`).
    ///
    /// The name lives in the \e fspec annotation in0; the `FuncCallSpecs` carries
    /// it (looked up by op).  Falls back to the in0 varnode's printed address if no
    /// call spec is registered (an internal-only op — should not occur on the live
    /// CALL path).
    /// The namespaces Ghidra mode prints in front of a direct call's callee
    /// (C++ `opCall`'s `pushSymbolScope(fd->getSymbol())`), outermost first.
    /// The standalone path already carries the qualified name, so it gets none.
    fn call_scope_prefix(&self, fd: &Funcdata, arch: &Architecture, op: OpId, name: &str) -> Vec<String> {
        let Some(remote) = arch.remote_scope.as_ref() else { return Vec::new() };
        let Some(idx) = fd.get_call_specs_index(op) else { return Vec::new() };
        let fc = fd.get_call_specs(idx);
        if fc.get_name().is_empty() {
            return Vec::new();
        }
        let Some(callee) = remote.function_at(fc.get_entry_address()) else { return Vec::new() };
        let (use_ns, use_ids) = remote
            .function_at(fd.get_address())
            .map(|f| (f.scope_path.into_iter().rev().collect::<Vec<_>>(), f.scope_ids))
            .unwrap_or_default();
        let callee_ids: Vec<u64> = callee.scope_ids.iter().rev().copied().collect();
        // ScopeLocal::isNameUsed: the function's own names, then its namespace
        // (never the global scope, never the terminating scope) on the host.
        let name_used = |nm: &str, levels: usize| {
            if fd.get_scope_local().is_some_and(|lm| lm.local_name_used(nm)) {
                return true;
            }
            let Some(&parent) = use_ids.first() else { return false };
            let stop = levels.checked_sub(1).and_then(|i| callee_ids.get(i)).copied().unwrap_or(0);
            parent != stop && remote.is_name_used(nm, parent, stop)
        };
        crate::kuna_namespaces::scope_prefix(
            self.context.namespace_strategy(),
            name,
            &callee.scope_path,
            &use_ns,
            &name_used,
        )
    }

    fn call_callee_name(&self, fd: &Funcdata, op: OpId) -> String {
        if let Some(idx) = fd.get_call_specs_index(op) {
            let fc = fd.get_call_specs(idx);
            let nm = fc.get_name();
            if !nm.is_empty() {
                return nm.to_string();
            }
            // genericFunctionName(entryaddress): angr-style `sub_<addr>` or
            // `func_<addr>` (the architecture's name style).
            return fc.fspec_printed_name(fd.get_arch().kuna_name_style());
        }
        // No call spec (should not happen for a live CALL): print the in0 address.
        crate::printc::generic_function_name(
            fd.obank()
                .get(op)
                .and_then(|o| o.get_in(0))
                .and_then(|vn| fd.vbank().get(vn))
                .map(|v| v.get_addr())
                .unwrap_or(&kuna_base::address::Address::default()),
        )
        .unwrap_or_default()
    }

    /// C++ `PrintLanguage::recurse` per-Varnode (printlanguage.cc:533): an
    /// *implied* written Varnode expands its defining op's expression inline; an
    /// *explicit* (or input/free) Varnode becomes a leaf atom.  Resolved
    /// directly (depth-first) rather than via the lazy nodepend queue.
    pub(crate) fn push_vn_ir(&mut self, fd: &Funcdata, arch: &Architecture, vn: VarnodeId, op: OpId) {
        if let Some(transfer) =
            crate::kuna_bitcast::stack_float_input(fd, op, vn)
        {
            self.op_bit_transfer_ir(fd, arch, op, transfer);
            return;
        }
        if self.signed_char {
            if let Some(spelling) = crate::kuna_signedchar::plan(fd, vn, op) {
                if self.push_signed_char_read(fd, arch, vn, op, spelling) {
                    return;
                }
            }
        }
        self.push_vn_ir_body(fd, arch, vn, op);
    }

    /// (kuna `signedchar`) `op`'s signed read of the plain `char` value `vn`,
    /// spelled as a read of `signed char`: a cast to `char` cast to `signed char`
    /// instead, a constant with the top bit set as its negative value, anything
    /// else wrapped in `(signed char)`, which stands for a truncation's own
    /// `(char)` too.  False when the core types have no signed
    /// byte apart from `char`, and nothing was pushed.
    fn push_signed_char_read(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        vn: VarnodeId,
        op: OpId,
        spelling: crate::kuna_signedchar::Spelling,
    ) -> bool {
        use crate::kuna_signedchar::Spelling;
        let Some(byte) = crate::kuna_signedchar::signed_byte(arch) else { return false };
        match spelling {
            Spelling::Cast(cast) => {
                let Some(input) = fd.obank().get(cast).and_then(|o| o.get_in(0)) else { return false };
                self.push_cast_open(&byte, cast);
                self.push_vn_ir(fd, arch, input, cast);
                self.push_cast_close(&byte);
            }
            Spelling::Negative => {
                let Some(v) = fd.vbank().get(vn) else { return false };
                self.push_constant_ir_fmt_sign(v.get_offset(), 1, op, display_format::NONE, true);
            }
            Spelling::Wrap => {
                self.push_cast_open(&byte, op);
                self.signed_piece = crate::kuna_signedchar::char_piece(fd, vn);
                self.push_vn_ir_body(fd, arch, vn, op);
                self.signed_piece = None;
                self.push_cast_close(&byte);
            }
        }
        true
    }

    pub(crate) fn push_vn_ir_body(&mut self, fd: &Funcdata, arch: &Architecture, vn: VarnodeId, op: OpId) {
        // (kuna stackguard fold) A TLS base prints as its register at every use.
        if let Some(target) = crate::p9_emit::kuna_tlsfold::target_for_vn(fd, arch, &self.tls_folds, vn) {
            match target {
                crate::p9_emit::kuna_tlsfold::FoldTarget::Annotation(annot) => {
                    self.push_vn_explicit_ir(fd, arch, annot, op);
                }
                crate::p9_emit::kuna_tlsfold::FoldTarget::Name(name) => {
                    self.push_atom(&Atom::with_op(
                        name.to_string(),
                        TagType::VarToken,
                        crate::printlanguage::SyntaxHighlight::special_color,
                        op_key(op),
                    ));
                }
            }
            return;
        }
        let (implied, has_field, def) = {
            let v = match fd.vbank().get(vn) {
                Some(v) => v,
                None => return,
            };
            (v.is_implied(), v.has_implied_field(), v.get_def())
        };
        if implied {
            if let Some(c) = self.loop_tests.count(vn).cloned() {
                self.emit_loop_count(fd, arch, vn, &c, op); // (kuna looptest)
                return;
            }
            if let Some(to) = self.loop_tests.printed_as(vn) {
                if fd.vbank().get(to).is_some_and(|t| t.is_implied()) {
                    self.push_vn_ir_body(fd, arch, to, op); // (kuna looptest)
                } else {
                    self.push_vn_explicit_ir(fd, arch, to, op); // (kuna looptest)
                }
                return;
            }
            // C++ `PrintLanguage::recurse` (printlanguage.cc:533): an implied
            // Varnode carrying a resolved union/struct field renders as
            // `<def-expr>.field` via `pushImpliedField`; otherwise just expand the
            // defining op.
            if has_field && self.push_implied_field_ir(fd, arch, vn, op) {
                return;
            }
            if let Some(defop) = def {
                // defOp->getOpcode()->push(this,defOp,op): `op` is the reading op
                // (the C++ `readOp`), threaded so opIntSext/opIntZext can test
                // isExtensionCastImplied against the surrounding expression.
                let leaves_index = self.context.is_set(modifiers::ABSOLUTE_INDEX)
                    && !matches!(
                        fd.obank().get(defop).map(|o| o.code()),
                        Some(
                            OpCode::CPUI_INT_ADD
                                | OpCode::CPUI_INT_SUB
                                | OpCode::CPUI_INT_MULT
                                | OpCode::CPUI_COPY
                                | OpCode::CPUI_CAST
                        )
                    );
                if leaves_index {
                    self.context.unset_mod(modifiers::ABSOLUTE_INDEX);
                }
                self.op_push_ir(fd, arch, defop, Some(op));
                if leaves_index {
                    self.context.set_mod(modifiers::ABSOLUTE_INDEX);
                }
                return;
            }
        }
        if let Some(step) = self.for_inline_step(vn) {
            self.op_push_ir(fd, arch, step, Some(op)); // (kuna forstep)
            return;
        }
        if let Some((stmt, x)) = self.exit_embed {
            if x == vn {
                self.exit_embed = None;
                self.push_embedded_assignment(fd, arch, stmt); // (kuna loopexitcond)
                return;
            }
        }
        let excess = self.word_read_excess(fd, arch, vn);
        if let Some(excess) = excess {
            self.push_excess_open(excess, op);
        }
        self.push_vn_explicit_ir(fd, arch, self.loop_tests.leaf(vn), op); // (kuna looptest)
        if let Some(excess) = excess {
            self.push_excess_close(excess, op);
        }
    }

    /// C++ `PrintC::pushImpliedField` (printc.cc:2161-2192): an implied Varnode
    /// whose high data-type is a union (or a single-field struct) resolves, via the
    /// per-function union cache, to a specific field; render `<def-expr>.field`.
    ///
    /// Returns `true` when the field render was emitted (the C++ `proceed` arm);
    /// `false` when nothing resolved (the C++ "Just push original op" arm), so the
    /// caller falls back to expanding the defining op.
    ///
    /// STUB(merge high-type retention): the C++ reads the *unresolved* union parent
    /// off `vn->getHigh()->getType()`, then resolves the field through the cache.
    /// In the merged rust tree the implied Varnode's bare `get_type()` (the
    /// print-time high surface) has already been *updated* to the resolved field
    /// data-type by the cast/merge passes, so the union parent is not available
    /// here and `parent.needs_resolution()` is false for the value-member cases
    /// (`glob.intfield`, `(ptr->value).myint`).  This arm is therefore the faithful
    /// port but is *inert* until the HighVariable retains the needs-resolution
    /// union type at print time (a merge-stage surface owned elsewhere); it never
    /// changes a render today (gated on `has_implied_field`, union-resolution-only)
    /// and lights up the value-member renders once that retention lands.
    fn push_implied_field_ir(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        vn: VarnodeId,
        op: OpId,
    ) -> bool {
        // The bare type is the print-time high surface here.
        let parent = match fd.vbank().get(vn).map(|v| v.get_type().clone()) {
            Some(t) => t,
            None => return false,
        };
        let mut field: Option<(String, int4)> = None; // (name, ident)
        if parent.needs_resolution()
            && parent.get_metatype() != crate::dtype::type_metatype::TYPE_PTR
        {
            let slot = fd.obank().get(op).map(|o| o.get_slot(vn)).unwrap_or(-1);
            if let Some(res) = fd.get_union_field(&parent, op, slot) {
                let field_num = res.get_field_num();
                if field_num >= 0 {
                    match parent.get_metatype() {
                        // STRUCT with fieldNum == 0: beginField().
                        crate::dtype::type_metatype::TYPE_STRUCT if field_num == 0 => {
                            if let Some(f) = parent.get_field(0) {
                                field = Some((f.name.clone(), f.ident));
                            }
                        }
                        // UNION: getField(fieldNum).
                        crate::dtype::type_metatype::TYPE_UNION => {
                            if let Some(f) = parent.get_field(field_num) {
                                field = Some((f.name.clone(), f.ident));
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        let def_op = match fd.vbank().get(vn).and_then(|v| v.get_def()) {
            Some(d) => d,
            None => return false,
        };
        let (fieldname, fieldid) = match field {
            Some(f) => f,
            // C++: the no-proceed path pushes the def op; the caller does it here.
            None => return false,
        };
        self.push_op(&tokens::OBJECT_MEMBER, Some(op_key(op)));
        self.op_push_ir(fd, arch, def_op, Some(op));
        let field_atom = Atom::field(
            fieldname,
            TagType::FieldToken,
            crate::printlanguage::SyntaxHighlight::no_color,
            0,
            fieldid,
            op_key(op),
        );
        self.push_atom(&field_atom);
        true
    }

    /// `pushVn(vn, op, m)` — set the value-rendering mods (`print_load_value` /
    /// `print_store_value`) for the recursive descent into `vn`'s defining op, then
    /// restore.  In the direct-recursion RPN engine the mods live on `self.context`
    /// (the C++ stashes them on the deferred `nodepend` entry).
    pub(crate) fn push_vn_ir_m(&mut self, fd: &Funcdata, arch: &Architecture, vn: VarnodeId, op: OpId, m: uint4) {
        let save = self.context.mods();
        self.context.set_mods(m);
        self.push_vn_ir(fd, arch, vn, op);
        self.context.set_mods(save);
    }

    /// The `looptest` plan and (kuna forstep) the `for` headers of its top-tested loops,
    /// whose initializers print in the header instead of in front of the loop.
    fn loop_plans(
        &self,
        fd: &Funcdata,
        arch: &Architecture,
        sroot: BlockId,
    ) -> (crate::p8_structure::kuna_looptest::LoopTests, std::collections::BTreeMap<BlockId, crate::p8_structure::kuna_forstep::Step>) {
        let loop_tests = if matches!(self.lang().forms.do_while, crate::kuna_lang::DoWhileForm::CDoWhile) {
            crate::p8_structure::kuna_looptest::loop_tests(fd, sroot, arch.loop_test, &|high| {
                self.sign_plan.decl_type(high).cloned()
            })
        } else {
            Default::default()
        };
        let for_steps = loop_tests
            .top
            .iter()
            .filter_map(|&dw| crate::p8_structure::kuna_forstep::plan(fd, dw, arch.for_step).map(|st| (dw, st)))
            .collect();
        (loop_tests, for_steps)
    }

    /// (kuna forstep) The step whose expression a read of `vn` prints inside a `for` body.
    pub(crate) fn for_inline_step(&self, vn: VarnodeId) -> Option<OpId> {
        self.for_inline.iter().rev().find(|&&(v, _)| v == vn).map(|&(_, op)| op)
    }

    /// C++ `PrintC::checkArrayDeref(vn)` (printc.cc:354): is `vn` an implied value
    /// produced by a PTRSUB/PTRADD (optionally through a SEGMENTOP)?  Such a value
    /// renders with array/member notation rather than an explicit `*` dereference.
    fn check_array_deref(&self, fd: &Funcdata, vn: VarnodeId) -> bool {
        let v = match fd.vbank().get(vn) {
            Some(v) => v,
            None => return false,
        };
        // (kuna forstep) a `for` body's read of the stepped value prints the step
        let step = self.for_inline_step(vn);
        if (!v.is_implied() && step.is_none()) || !v.is_written() {
            return false;
        }
        let mut op = match step.or(v.get_def()) {
            Some(o) => o,
            None => return false,
        };
        if fd.obank().get(op).map(|o| o.code()) == Some(OpCode::CPUI_SEGMENTOP) {
            let vn2 = match fd.obank().get(op).and_then(|o| o.get_in(2)) {
                Some(v) => v,
                None => return false,
            };
            let v2 = match fd.vbank().get(vn2) {
                Some(v) => v,
                None => return false,
            };
            if !v2.is_implied() || !v2.is_written() {
                return false;
            }
            op = match v2.get_def() {
                Some(o) => o,
                None => return false,
            };
        }
        let code = fd.obank().get(op).map(|o| o.code());
        code == Some(OpCode::CPUI_PTRSUB) || code == Some(OpCode::CPUI_PTRADD)
    }

    /// C++ `PrintC::opLoad` (printc.cc:507).  A LOAD renders either as an array/
    /// member value (when the pointer is a PTRSUB/PTRADD, absorbing the deref) or
    /// as an explicit `*ptr`.  A statement LOAD through the byte-copy helper copies
    /// straight into its printed destination member's scalar type.
    fn op_load_ir(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) {
        if self.out_lang == crate::kuna_lang::OutLang::Go {
            if let Some(view) = super::kuna_gostringindex::prove(fd, op) {
                self.push_op(&tokens::SUBSCRIPT, Some(op_key(op)));
                self.push_go_call("unsafe.String", op);
                self.push_op(&tokens::COMMA, Some(op_key(op)));
                self.push_vn_ir(fd, arch, view.data, op);
                self.push_vn_ir(fd, arch, view.len, op);
                self.push_vn_ir(fd, arch, view.index, op);
                return;
            }
        }
        if self.out_lang == crate::kuna_lang::OutLang::C {
            if let Some(mut access) = crate::kuna_stackmem::access(fd, op) {
                if self.stmt_op == Some(op) {
                    if let Some(target) = self.storage_load_member_type(fd, arch, op, access.size) {
                        access.datatype = target;
                    }
                }
                self.op_storage_copy_ir(fd, arch, op, access);
                return;
            }
        }

        if self.push_computed_port(fd, arch, op, None)
            || self.push_code_access(fd, arch, op)
            || self.push_constant_data(fd, arch, op)
        {
            return;
        }
        let ptr = match fd.obank().get(op).and_then(|o| o.get_in(1)) {
            Some(v) => v,
            None => return,
        };
        if let Some((name, function)) = arch.import_data.then(|| import_slot_name(fd, arch, ptr)).flatten() {
            let read = fd.obank().get(op).and_then(|o| o.get_out()).and_then(|out| fd.vbank().get(out));
            if let Some(read) = read.filter(|_| !function) {
                let loads = &mut self.import_data_names.entry(name.clone()).or_default().loads;
                if !loads.iter().any(|seen| std::rc::Rc::ptr_eq(seen, read.get_type())) {
                    loads.push(read.get_type().clone());
                }
            }
            self.push_atom(&Atom::with_op_vn(
                name,
                TagType::VarToken,
                crate::printlanguage::SyntaxHighlight::global_color,
                op_key(op),
                vn_key(ptr),
            ));
            return;
        }
        if self.push_post_increment(fd, arch, op, ptr, true) {
            return;
        }
        let usearray = self.check_array_deref(fd, ptr) || self.is_value_indirect_input(fd, ptr);
        let mut m = self.context.mods();
        if usearray && !self.context.is_set(modifiers::FORCE_POINTER) {
            m |= modifiers::PRINT_LOAD_VALUE;
        } else {
            self.push_op(&tokens::DEREFERENCE, Some(op_key(op)));
        }
        self.push_vn_ir_m(fd, arch, ptr, op, m);
    }

    /// (kuna `postinc`) `*ptr++` for a LOAD or STORE `kuna_postinc` marked, or
    /// `ptr++` for a caller that takes the pointer (`deref` off).
    fn push_post_increment(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId, ptr: VarnodeId, deref: bool) -> bool {
        let marked = fd.obank().get(op).is_some_and(|o| o.get_addlflags() & crate::op::pcodeop_addlflags::kuna_postinc != 0);
        if !marked {
            return false;
        }
        if deref {
            self.push_op(&tokens::DEREFERENCE, Some(op_key(op)));
        }
        self.push_op(&tokens::POST_INCREMENT, Some(op_key(op)));
        self.push_vn_explicit_ir(fd, arch, ptr, op);
        self.push_atom(&Atom::syntax("", TagType::BlankToken, crate::printlanguage::SyntaxHighlight::no_color));
        true
    }

    fn storage_load_member_type(
        &self,
        fd: &Funcdata,
        arch: &Architecture,
        op: OpId,
        size: int4,
    ) -> Option<std::rc::Rc<crate::dtype::Datatype>> {
        let out = fd.obank().get(op)?.get_out()?;
        self.partial_piece_type(fd, arch, out, op, -1).filter(|ty| storage_copy_scalar(ty, size))
    }

    /// A byte-copy LOAD whose destination member differs in float-ness from the
    /// helper's own type; only its own statement copies into the member's type.
    fn converts_storage_load(&self, fd: &Funcdata, arch: &Architecture, op: OpId) -> bool {
        let float = |ty: &crate::dtype::Datatype| ty.get_metatype() == type_metatype::TYPE_FLOAT;
        self.out_lang == crate::kuna_lang::OutLang::C
            && fd.obank().get(op).is_some_and(|o| o.code() == OpCode::CPUI_LOAD)
            && crate::kuna_stackmem::access(fd, op).is_some_and(|access| {
                self.storage_load_member_type(fd, arch, op, access.size)
                    .is_some_and(|ty| float(&ty) != float(&access.datatype))
            })
    }

    /// C++ `PrintC::opStore` (printc.cc:520).  `*ptr = value` (or member/array
    /// notation absorbing the deref).  A byte-copy helper's compound initializer
    /// takes the rendered source member's scalar type, so it copies those bits.
    fn op_store_ir(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) {
        if self.out_lang == crate::kuna_lang::OutLang::Rust
            && !self.options.nocasts
            && self.op_rust_store_width(fd, arch, op)
        {
            return;
        }
        if self.out_lang == crate::kuna_lang::OutLang::C {
            if let Some(mut access) = crate::kuna_stackmem::access(fd, op) {
                if let Some(target) = access.value.and_then(|value| self.partial_piece_type(fd, arch, value, op, 2))
                    .filter(|ty| storage_copy_scalar(ty, access.size))
                {
                    access.datatype = target;
                }
                self.op_storage_copy_ir(fd, arch, op, access);
                return;
            }
        }
        if self.emit_wide_store(fd, arch, op) {
            return;
        }
        if self.push_computed_port(fd, arch, op, fd.obank().get(op).and_then(|o| o.get_in(2)))
            || self.push_code_access(fd, arch, op)
        {
            return;
        }
        let mods = self.context.mods();
        self.push_op(&tokens::ASSIGNMENT, Some(op_key(op)));
        let ptr = match fd.obank().get(op).and_then(|o| o.get_in(1)) {
            Some(v) => v,
            None => return,
        };
        let val = fd.obank().get(op).and_then(|o| o.get_in(2));
        if self.push_constant_data(fd, arch, op) {
            if let Some(val) = val {
                self.push_store_value(fd, arch, val, op, mods);
            }
            return;
        }
        if self.push_post_increment(fd, arch, op, ptr, true) {
            if let Some(val) = val {
                self.push_store_value(fd, arch, val, op, mods);
            }
            return;
        }
        let usearray = self.check_array_deref(fd, ptr) || self.is_value_indirect_input(fd, ptr);
        let mut m = mods;
        if usearray && !self.context.is_set(modifiers::FORCE_POINTER) {
            m |= modifiers::PRINT_STORE_VALUE;
        } else {
            self.push_op(&tokens::DEREFERENCE, Some(op_key(op)));
        }
        // C++ pushes value (slot 2) then pointer (slot 1) onto the LIFO
        // nodepend, so the LIFO reversal makes the pointer the LHS:
        // `ptr = value`.  The direct-recursion engine here renders in push
        // order (first push = leftmost operand, the inverse of the C++ LIFO),
        // so to keep the pointer on the LHS of `=` we push the pointer first,
        // then the value — exactly as op_binary_ir inverts in0/in1.
        self.push_vn_ir_m(fd, arch, ptr, op, m);
        if let Some(val) = val {
            if self.out_lang == crate::kuna_lang::OutLang::Go
                && self.push_go_store_value(fd, arch, ptr, val, op, mods)
            {
                return;
            }
            if self.out_lang == crate::kuna_lang::OutLang::Rust && !self.options.nocasts
                && self.push_rust_store_value(fd, arch, ptr, val, op, mods)
            {
                return;
            }
            self.push_store_value(fd, arch, val, op, mods);
        }
    }

    /// The value a store writes: its variable, or under `storesink` the value
    /// the arm being printed assigns it.
    fn push_store_value(&mut self, fd: &Funcdata, arch: &Architecture, val: VarnodeId, op: OpId, mods: uint4) {
        let Some((_, arm)) = self.sink_value.filter(|&(store, _)| store == op) else {
            self.push_vn_ir_m(fd, arch, val, op, mods);
            return;
        };
        let save = self.context.mods();
        self.context.set_mods(mods);
        self.op_push_ir(fd, arch, arm, Some(op));
        self.context.set_mods(save);
    }

    /// (kuna `storesink`) The stores of this function printed in both arms of
    /// the `if` they follow ([`crate::p8_structure::kuna_storesink`]): C
    /// output, arms that print as plain assignments, and not a `0`/`1` select
    /// printed as a boolean.
    fn plan_store_sinks(&self, fd: &Funcdata, arch: &Architecture) -> Vec<crate::p8_structure::kuna_storesink::StoreSink> {
        if self.out_lang != crate::kuna_lang::OutLang::C || !arch.store_sink || fd.sblocks_get_size() == 0 {
            return Vec::new();
        }
        let mut sinks = Vec::new();
        let mut stack = vec![fd.sblocks_root()];
        while let Some(id) = stack.pop() {
            let node = fd.sblocks_ref().block(id);
            stack.extend((0..node.get_size()).map(|i| node.get_block(i)));
            if node.get_type() != crate::block::BlockType::If || node.get_size() != 3 {
                continue;
            }
            let Some(sink) = crate::p8_structure::kuna_storesink::matched(fd, id) else { continue };
            if self.ite_boolean_match(fd, id).is_some()
                || sink.arms.iter().any(|&op| self.needs_storage_assignment(fd, op) || self.converts_storage_load(fd, arch, op))
            {
                continue;
            }
            sinks.push(sink);
        }
        sinks
    }

    /// Converts a pointer compound initializer whose rendered operand is not
    /// already a pointer the declared type accepts implicitly (an integer
    /// carrier, a constant, or an unrelated pointer).
    fn push_storage_initializer_cast(
        &mut self,
        fd: &Funcdata,
        datatype: &std::rc::Rc<crate::dtype::Datatype>,
        rendered: Option<VarnodeId>,
        op: OpId,
    ) {
        use crate::dtype::type_metatype::{TYPE_PTR, TYPE_VOID};
        if datatype.get_metatype() != TYPE_PTR {
            return;
        }
        let is_void = |t: &std::rc::Rc<crate::dtype::Datatype>| {
            t.get_ptr_to().is_some_and(|p| p.get_metatype() == TYPE_VOID)
        };
        let accepted = rendered.and_then(|vn| fd.vbank().get(vn)).is_some_and(|v| {
            let ty = v.get_type();
            ty.get_metatype() == TYPE_PTR
                && (std::rc::Rc::ptr_eq(ty, datatype)
                    || matches!(ty.compare(datatype, 10), Ok(0))
                    || is_void(ty)
                    || is_void(datatype))
        });
        if !accepted {
            self.push_cast_open(datatype, op);
        }
    }

    fn op_storage_copy_ir(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId, access: crate::kuna_stackmem::Access) {
        use crate::printlanguage::SyntaxHighlight;
        static COMPOUND: OpToken = op_token("", " }", 2, 66, false, TokenType::Postsurround, 0, 0);
        let (front, back) = declarator_parts(&access.datatype, self.rt_ctx.clone());
        let ty = format!("{front}{back}");
        if access.value.is_none() {
            let pointer_size = fd.vbank().get(access.pointer).unwrap().get_size();
            let pointer_type = fd.get_arch().types().unwrap().get_type_pointer(pointer_size, std::rc::Rc::clone(&access.datatype), 1).unwrap();
            self.push_op(&tokens::DEREFERENCE, Some(op_key(op)));
            self.push_cast_open(&pointer_type, op);
        }
        self.push_op(&tokens::FUNCTION_CALL, Some(op_key(op)));
        self.push_atom(&Atom::syntax("__builtin_memcpy", TagType::FuncToken, SyntaxHighlight::funcname_color));
        self.push_op(&tokens::COMMA, Some(op_key(op)));
        self.push_op(&tokens::COMMA, Some(op_key(op)));
        let mods = self.context.mods() & !(modifiers::PRINT_LOAD_VALUE | modifiers::PRINT_STORE_VALUE);
        if let Some(value) = access.value {
            self.push_storage_pointer_ir(fd, arch, op, &access, mods);
            self.push_op(&tokens::ADDRESSOF, Some(op_key(op)));
            self.push_op(&COMPOUND, Some(op_key(op)));
            self.push_atom(&Atom::syntax(format!("({ty}){{ "), TagType::TypeToken, SyntaxHighlight::type_color));
            self.push_storage_initializer_cast(fd, &access.datatype, Some(value), op);
            self.push_vn_ir_m(fd, arch, value, op, mods);
        } else {
            self.push_atom(&Atom::syntax(format!("&({ty}){{0}}"), TagType::TypeToken, SyntaxHighlight::type_color));
            self.push_storage_pointer_ir(fd, arch, op, &access, mods);
        }
        self.push_constant_ir(access.size as u64, 4, op);
    }

    fn push_stackbyte_source_ir(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        source: VarnodeId,
        op: OpId,
        mods: uint4,
        read_op: Option<OpId>,
    ) {
        if let Some(load) = crate::kuna_stackbytes::safe_load_op(fd, source, op) {
            // Address-tied LOAD outputs can share the destination stackview
            // HighVariable. Expand the proved-safe read itself, bypassing that
            // merged high's field name.
            let float = fd.obank().get(load).and_then(|load| load.get_in(1))
                .and_then(|pointer| fd.vn_type_read_facing(pointer, load).get_ptr_to())
                .filter(|ty| ty.get_metatype() == crate::dtype::type_metatype::TYPE_FLOAT
                    && matches!(ty.get_size(), 4 | 8)
                    && fd.vbank().get(source).is_some_and(|value| value.get_size() == ty.get_size()));
            if let Some(float) = float {
                // Byte projections consume the representation of the replayed LOAD.
                if self.rt_ctx.ccarm && float.get_size() == 4 {
                    self.push_float_bits_open(arch, op, false);
                } else {
                    let (front, back) = declarator_parts(&float, self.rt_ctx.clone());
                    let word = arch.types().get_base(float.get_size(), crate::dtype::type_metatype::TYPE_UINT).unwrap();
                    let (word_front, word_back) = declarator_parts(&word, self.rt_ctx.clone());
                    self.push_bitcast_open(op, &format!("{front}{back}"), &format!("{word_front}{word_back}"));
                }
            }
            let saved_mods = self.context.mods();
            self.context.set_mods(mods);
            self.op_push_ir(fd, arch, load, Some(op));
            self.context.set_mods(saved_mods);
        } else if let Some(global) = crate::kuna_stackbytes::safe_global_source(
            fd,
            source,
            op,
            read_op,
        )
        {
            // Render the physical data-space address, preserving storage identity
            // even if the RAM Varnode was coalesced with the stackview HighVariable.
            self.push_annotation_ir(fd, arch, global, op);
        } else {
            self.push_vn_ir_m(fd, arch, source, op, mods);
        }
    }

    fn emit_byte_assignment_ir(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        op: OpId,
        assignment: crate::kuna_stackbytes::Assignment,
    ) {
        use crate::dtype::type_metatype;
        use crate::printlanguage::SyntaxHighlight;
        static COMPOUND: OpToken = op_token("", " }", 2, 66, false, TokenType::Postsurround, 0, 0);
        let factory = arch.types();
        let byte_type = factory.get_base(1, type_metatype::TYPE_UINT).unwrap();
        let mods = self.context.mods() & !(modifiers::PRINT_LOAD_VALUE | modifiers::PRINT_STORE_VALUE);
        let stack_big_endian = fd
            .get_arch()
            .manage()
            .get_stack_space()
            .is_some_and(|stack| stack.is_big_endian());
        for _ in 1..assignment.ranges.len() {
            self.push_op(&tokens::COMMA, Some(op_key(op)));
        }
        for range in assignment.ranges {
            let size = range.bytes.len() as i32;
            let datatype = factory.get_type_array(size, std::rc::Rc::clone(&byte_type)).unwrap();
            let scalar_source = if matches!(size, 1 | 2 | 4 | 8) {
                range.bytes.first().and_then(|first| match first {
                    crate::kuna_stackbytes::Byte::Value {
                        source,
                        read_op,
                        ..
                    } => {
                        let full_width = fd
                            .vbank()
                            .get(*source)
                            .is_some_and(|value| value.get_size() == size);
                        let complete_range = full_width
                            && range.bytes.iter().enumerate().all(|(index, byte)| {
                                let expected = if stack_big_endian {
                                    size - 1 - index as i32
                                } else {
                                    index as i32
                                };
                                matches!(
                                    byte,
                                    crate::kuna_stackbytes::Byte::Value {
                                        source: candidate,
                                        byte,
                                        read_op: candidate_read_op,
                                    } if *candidate == *source
                                        && *byte == expected
                                        && *candidate_read_op == *read_op
                                )
                            });
                        complete_range.then_some((*source, *read_op))
                    }
                    crate::kuna_stackbytes::Byte::Constant(_) => None,
                })
            } else {
                None
            };
            if arch.tasking_c && size == 2 && range.offset == 0
                && fd.vbank().get(assignment.output).is_some_and(|v| v.get_size() == size && v.get_space().get_word_size() == 2)
                && crate::kuna_stackviews::access_type(fd, assignment.output, op, -1).is_some()
            {
                if let Some((source, read_op)) = scalar_source {
                    self.push_op(&tokens::ASSIGNMENT, Some(op_key(op)));
                    self.push_vn_explicit_ir(fd, arch, assignment.output, op);
                    self.push_stackbyte_source_ir(fd, arch, source, op, mods, read_op);
                    continue;
                }
            }
            let (front, back) = if let Some((source, _)) = scalar_source {
                let source_size = fd.vbank().get(source).unwrap().get_size();
                let datatype = factory.get_base(source_size, type_metatype::TYPE_UINT).unwrap();
                declarator_parts(&datatype, self.rt_ctx.clone())
            } else {
                declarator_parts(&datatype, self.rt_ctx.clone())
            };
            let access = crate::kuna_stackmem::Access {
                pointer: assignment.output,
                value: None,
                datatype,
                size,
                address: Some(crate::kuna_stackmem::ByteAddress {
                    name: assignment.name.clone(),
                    offset: assignment.offset + range.offset,
                    terms: Vec::new(),
                    pointer_size: assignment.pointer_size,
                }),
            };
            self.push_op(&tokens::FUNCTION_CALL, Some(op_key(op)));
            self.push_atom(&Atom::syntax("__builtin_memcpy", TagType::FuncToken, SyntaxHighlight::funcname_color));
            self.push_op(&tokens::COMMA, Some(op_key(op)));
            self.push_op(&tokens::COMMA, Some(op_key(op)));
            self.push_storage_pointer_ir(fd, arch, op, &access, mods);
            self.push_op(&tokens::ADDRESSOF, Some(op_key(op)));
            self.push_op(&COMPOUND, Some(op_key(op)));
            self.push_atom(&Atom::syntax(format!("({front}{back}){{ "), TagType::TypeToken, SyntaxHighlight::type_color));
            if let Some((source, read_op)) = scalar_source {
                self.push_stackbyte_source_ir(
                    fd,
                    arch,
                    source,
                    op,
                    mods,
                    read_op,
                );
            } else {
                for _ in 1..range.bytes.len() {
                    self.push_op(&tokens::COMMA, Some(op_key(op)));
                }
                for byte in range.bytes {
                    match byte {
                        crate::kuna_stackbytes::Byte::Constant(value) => {
                            self.push_constant_ir(u64::from(value), 1, op);
                        }
                        crate::kuna_stackbytes::Byte::Value {
                            source,
                            byte,
                            read_op,
                        } => {
                            self.push_cast_open(&byte_type, op);
                            let source_size = fd.vbank().get(source).unwrap().get_size();
                            if byte > 0 {
                                self.push_op(&tokens::SHIFT_RIGHT, Some(op_key(op)));
                            }
                            if source_size > 1 {
                                let unsigned = factory
                                    .get_base(source_size, type_metatype::TYPE_UINT)
                                    .unwrap();
                                self.push_cast_open(&unsigned, op);
                            }
                            self.push_stackbyte_source_ir(
                                fd,
                                arch,
                                source,
                                op,
                                mods,
                                read_op,
                            );
                            if byte > 0 {
                                self.push_constant_ir((byte * 8) as u64, 4, op);
                            }
                        }
                    }
                }
            }
            self.push_constant_ir(size as u64, 4, op);
        }
    }

    /// The rendered declaration decides whether a whole local is a byte array.
    /// Recovered register values can have that declaration without a frame Symbol.
    fn local_byte_array_name(
        &self,
        fd: &Funcdata,
        arch: &Architecture,
        vn: VarnodeId,
    ) -> Option<(String, std::rc::Rc<crate::dtype::Datatype>)> {
        let value = fd.vbank().get(vn)?;
        if value.is_implied() || value.is_persist() || value.is_volatile() {
            return None;
        }
        let high = value.get_high()?;
        if fd.high_bank().get(high)?.kuna_global() {
            return None;
        }
        let (_, _, _, _, declared) = self.rendered_local_decl(fd, arch, high);
        let declared = declared?;
        if !super::kuna_bytearrayc::byte_array(&declared)
            || declared.get_size() != value.get_size()
        {
            return None;
        }
        let (name, offset, _) = self.emitted_high_symbol(fd, high)?;
        (offset <= 0).then_some((name, declared.get_array_base()?))
    }

    fn local_array_assignment(
        &self,
        fd: &Funcdata,
        arch: &Architecture,
        op: OpId,
    ) -> Option<crate::p9_emit::kuna_stackassign::Assignment> {
        let operation = fd.obank().get(op)?;
        if !matches!(operation.code(), OpCode::CPUI_COPY | OpCode::CPUI_CAST) {
            return None;
        }
        let output = operation.get_out()?;
        let input = operation.get_in(0)?;
        let size = fd.vbank().get(output)?.get_size();
        if fd.vbank().get(input)?.get_size() != size {
            return None;
        }
        let datatype = fd.vn_type_read_facing(input, op);
        if datatype.get_metatype() != crate::dtype::type_metatype::TYPE_FLOAT
            || datatype.get_size() != size
        {
            return None;
        }
        let (name, _) = self.local_byte_array_name(fd, arch, output)?;
        Some(crate::p9_emit::kuna_stackassign::Assignment {
            output,
            operand: Some(input),
            raw_constant: false,
            datatype,
            size,
            name,
            offset: 0,
            pointer_size: arch.manage().get_default_data_space()?.get_addr_size() as i32,
        })
    }

    fn emit_storage_assignment_ir(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        op: OpId,
        assignment: crate::p9_emit::kuna_stackassign::Assignment,
    ) {
        use crate::printlanguage::SyntaxHighlight;
        static COMPOUND: OpToken = op_token("", " }", 2, 66, false, TokenType::Postsurround, 0, 0);
        let array_source = super::kuna_bytearrayc::byte_array(&assignment.datatype)
            .then(|| assignment.operand.and_then(|input| crate::p9_emit::kuna_stackassign::loaded_bytes(fd, input))
                .or_else(|| crate::p9_emit::kuna_stackassign::load_pointer(fd, op)))
            .flatten();
        let (front, back) = declarator_parts(&assignment.datatype, self.rt_ctx.clone());
        let access = crate::kuna_stackmem::Access {
            pointer: assignment.output,
            value: assignment.operand,
            datatype: std::rc::Rc::clone(&assignment.datatype),
            size: assignment.size,
            address: Some(crate::kuna_stackmem::ByteAddress {
                name: assignment.name,
                offset: assignment.offset,
                terms: Vec::new(),
                pointer_size: assignment.pointer_size,
            }),
        };
        self.push_op(&tokens::FUNCTION_CALL, Some(op_key(op)));
        self.push_atom(&Atom::syntax(
            if array_source.is_some() { "__builtin_memmove" } else { "__builtin_memcpy" },
            TagType::FuncToken,
            SyntaxHighlight::funcname_color,
        ));
        self.push_op(&tokens::COMMA, Some(op_key(op)));
        self.push_op(&tokens::COMMA, Some(op_key(op)));
        let mods = self.context.mods() & !(modifiers::PRINT_LOAD_VALUE | modifiers::PRINT_STORE_VALUE);
        self.push_storage_pointer_ir(fd, arch, op, &access, mods);
        if let Some((pointer, load, pointer_size)) = array_source {
            let (pointer, reader, cast) =
                crate::p9_emit::kuna_stackassign::memmove_source(fd, pointer, load).unwrap_or((pointer, load, true));
            if cast {
                let types = fd.get_arch().types().unwrap();
                let byte = types.get_base(1, crate::dtype::type_metatype::TYPE_UINT).unwrap();
                let pointer_type = types.get_type_pointer(pointer_size, byte, 1).unwrap();
                self.push_cast_open(&pointer_type, op);
            }
            self.push_vn_ir_m(fd, arch, pointer, reader, mods);
            self.push_constant_ir(assignment.size as u64, 4, op);
            return;
        }
        self.push_op(&tokens::ADDRESSOF, Some(op_key(op)));
        self.push_op(&COMPOUND, Some(op_key(op)));
        self.push_atom(&Atom::syntax(format!("({front}{back}){{ "), TagType::TypeToken, SyntaxHighlight::type_color));
        let rendered = match assignment.operand {
            Some(_) if assignment.raw_constant => None,
            Some(input) => Some(input),
            None => Some(assignment.output),
        };
        self.push_storage_initializer_cast(fd, &assignment.datatype, rendered, op);
        if let Some(input) = assignment.operand {
            if assignment.raw_constant {
                self.push_constant_ir(fd.vbank().get(input).unwrap().get_offset(), assignment.size, op);
            } else {
                self.push_vn_ir_m(fd, arch, input, op, mods);
            }
        } else {
            self.stmt_op = Some(op);
            self.op_push_ir(fd, arch, op, None);
            self.stmt_op = None;
        }
        self.push_constant_ir(assignment.size as u64, 4, op);
    }

    fn push_storage_pointer_ir(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        op: OpId,
        access: &crate::kuna_stackmem::Access,
        mods: u32,
    ) {
        let Some(address) = access.address.as_ref() else {
            self.push_vn_ir_m(fd, arch, access.pointer, op, mods);
            return;
        };
        for term in address.terms.iter().rev() {
            let token = if term.scale < 0 { &tokens::BINARY_MINUS } else { &tokens::BINARY_PLUS };
            self.push_op(token, Some(op_key(op)));
        }
        if address.offset != 0 {
            self.push_op(&tokens::BINARY_PLUS, Some(op_key(op)));
        }
        let types = fd.get_arch().types().unwrap();
        let byte = types.get_base(1, crate::dtype::type_metatype::TYPE_UINT).unwrap();
        let size = address.pointer_size;
        let pointer = types.get_type_pointer(size, byte, 1).unwrap();
        self.push_cast_open(&pointer, op);
        self.push_op(&tokens::ADDRESSOF, Some(op_key(op)));
        self.push_atom(&Atom::with_op_vn(
            address.name.clone(),
            TagType::VarToken,
            crate::printlanguage::SyntaxHighlight::var_color,
            op_key(op),
            vn_key(access.pointer),
        ));
        if address.offset != 0 {
            self.push_constant_ir(address.offset as u64, 4, op);
        }
        for term in &address.terms {
            if term.scale.unsigned_abs() != 1 {
                self.push_op(&tokens::MULTIPLY, Some(op_key(op)));
            }
            self.push_vn_ir_m(fd, arch, term.value, term.op, mods);
            if term.scale.unsigned_abs() != 1 {
                self.push_constant_ir(term.scale.unsigned_abs(), 4, op);
            }
        }
    }

    /// Emit the base expression and the ordinary members leading to the bitfield.
    fn push_bitfield_path(
        &mut self,
        expr: &crate::bitfield::expression::BitFieldExpression,
        op: OpId,
        as_member: bool,
        base: impl FnOnce(&mut Self),
    ) {
        for _ in &expr.member_path {
            self.push_op(&tokens::OBJECT_MEMBER, Some(op_key(op)));
        }
        if as_member {
            self.push_op(&tokens::OBJECT_MEMBER, Some(op_key(op)));
        } else {
            self.push_member_through_pointer(Some(op_key(op)));
        }
        base(self);
        for (owner, field) in &expr.member_path {
            let atom = Atom::field(field.name.clone(), TagType::FieldToken,
                crate::printlanguage::SyntaxHighlight::no_color, 0, field.ident, op_key(op));
            self.push_atom_with_owner(&atom, Some(owner));
        }
    }

    /// Ghidra resolves a bitfield component by its owning type and ordinal.
    fn push_bitfield_atom(&mut self, field: &crate::dtype::TypeBitField, owner: Option<&Datatype>, op: OpId) {
        let atom = Atom::field(
            field.name.clone(), TagType::BitFieldToken, crate::printlanguage::SyntaxHighlight::no_color,
            0, field.ident, op_key(op),
        );
        self.push_atom_with_owner(&atom, owner);
    }

    /// C++ `PrintC::opZpullOp` (printc.cc:1294) / `PrintC::opSpullOp`
    /// (printc.cc:1320): render a bitfield read.  Both bodies are identical (the
    /// signed/unsigned distinction lives in the recovery's type, not the render),
    /// so they share this method.
    ///
    /// When the read goes through a LOAD, the structure pointer is pushed with
    /// member (`.`) or pointer (`->`) syntax and the bitfield name follows.  When
    /// the read is of a bound (partial) symbol, the symbol detail is pushed with
    /// member syntax.  On an unrecognized form, fall back to the functional
    /// `ZPULL(...)`/`SPULL(...)` render.
    fn op_pull_ir(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) {
        let expr = crate::bitfield::expression::PullExpression::new(fd, op);
        let bitfield = match (expr.is_valid(), &expr.expr.bitfield) {
            (true, Some(b)) => b.clone(),
            _ => {
                // If no other way to print it, print as functional operator.
                self.op_func_ir(fd, arch, op);
                return;
            }
        };
        if let Some(load_op) = expr.load_op {
            let mut m = self.context.mods();
            let use_member = expr.struct_ptr.is_some_and(|p| self.check_array_deref(fd, p));
            if use_member {
                m |= modifiers::PRINT_LOAD_VALUE;
            }
            if let Some(sp) = expr.struct_ptr {
                self.push_bitfield_path(&expr.expr, op, use_member, |printer| {
                    printer.push_vn_ir_m(fd, arch, sp, load_op, m);
                });
            }
            self.push_bitfield_atom(&bitfield, expr.expr.the_struct.as_deref(), op);
        } else {
            // Bound-symbol read: `symbol.field`.
            if let Some(in0) = fd.obank().get(op).and_then(|o| o.get_in(0)) {
                let (base, read) = expr.value_base.unwrap_or((in0, op));
                if expr.has_symbol && !expr.expr.member_path.is_empty() {
                    self.push_op(&tokens::OBJECT_MEMBER, Some(op_key(op)));
                    self.push_bitfield_struct_symbol(fd, arch, base, read, &expr.expr);
                } else {
                    self.push_bitfield_path(&expr.expr, op, true, |printer| {
                        if let Some(call) = expr.value_base.and_then(|_| {
                            let node = fd.vbank().get(base)?;
                            node.is_implied().then(|| node.get_def()).flatten()
                        }).filter(|id| fd.obank().get(*id).is_some_and(|op|
                            matches!(op.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND)))
                        {
                            printer.op_push_ir(fd, arch, call, Some(read));
                        } else {
                            printer.push_vn_ir(fd, arch, base, read);
                        }
                    });
                }
            }
            self.push_bitfield_atom(&bitfield, expr.expr.the_struct.as_deref(), op);
        }
    }

    /// C++ `PrintC::emitBitFieldStore` (printc.cc:2595-2620): render a bitfield
    /// write through a STORE as `ptr->field = value` (or `ptr.field = value`).
    ///
    /// On an unrecognized form, fall back to the normal STORE render.
    fn emit_bitfield_store(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) {
        let expr = crate::bitfield::expression::InsertStoreExpression::new(fd, op);
        let bitfield = match (expr.is_valid(), &expr.expr.bitfield, expr.insert_op, expr.struct_ptr) {
            (true, Some(b), Some(_), Some(_)) => b.clone(),
            _ => {
                // The normal STORE push.
                self.op_store_ir(fd, arch, op);
                return;
            }
        };
        let insert_op = expr.insert_op.unwrap();
        let struct_ptr = expr.struct_ptr.unwrap();
        // We assume the STORE is a statement.
        self.push_op(&tokens::ASSIGNMENT, Some(op_key(op)));
        let mut m = self.context.mods();
        let use_member = self.check_array_deref(fd, struct_ptr);
        if use_member {
            m |= modifiers::PRINT_STORE_VALUE;
        }
        self.push_bitfield_path(&expr.expr, insert_op, use_member, |printer| {
            printer.push_vn_ir_m(fd, arch, struct_ptr, op, m);
        });
        self.push_bitfield_atom(&bitfield, expr.expr.the_struct.as_deref(), op);
        // The value being written.
        if let Some(val) = fd.obank().get(insert_op).and_then(|o| o.get_in(1)) {
            self.push_vn_ir_m(fd, arch, val, op, self.context.mods());
        }
    }

    /// Push the structure-carrying Symbol token of a bit-field assignment LHS,
    /// faithful to C++ `pushPartialSymbol(symbol, offsetToBitStruct,
    /// theStruct->getSize(), out, op, -1, false)` (printc.cc:2633).  The key is
    /// `sz = theStruct->getSize()` (the WHOLE struct), so the partial walk stops at
    /// the struct and renders the bare symbol name — the bit-field field token is
    /// appended by the caller.  Falls back to the plain explicit name when the
    /// output high carries no composite Symbol (the bit-field op already validated
    /// the form, so this is the degenerate no-symbol case).
    fn push_bitfield_struct_symbol(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        out: VarnodeId,
        op: OpId,
        expr: &crate::bitfield::expression::BitFieldExpression,
    ) {
        let named = fd
            .vbank()
            .get(out)
            .and_then(|v| v.get_high())
            .and_then(|high| self.emitted_high_symbol(fd, high))
            .map(|(name, _, ty)| (name, ty));
        if let Some((name, Some(st))) = named {
            let mt = st.get_metatype();
            if (mt == crate::dtype::type_metatype::TYPE_STRUCT
                || mt == crate::dtype::type_metatype::TYPE_UNION)
                && self.push_partial_symbol_ir(
                    fd,
                    arch,
                    &name,
                    std::rc::Rc::clone(&st),
                    expr.offset_to_bit_struct as int8,
                    expr.the_struct.as_ref().map_or(st.get_size(), |owner| owner.get_size()),
                    out,
                    op,
                    -1,
                    false,
                )
            {
                return;
            }
            // Whole-symbol cover (the common bit-field case): render the bare name.
            self.push_atom(&Atom::with_op_vn(
                name,
                TagType::VarToken,
                crate::printlanguage::SyntaxHighlight::var_color,
                op_key(op),
                vn_key(out),
            ));
            return;
        }
        // No composite Symbol bound: fall back to the explicit-name surface.
        self.push_vn_explicit_ir(fd, arch, out, op);
    }

    /// C++ `PrintC::emitBitFieldExpression` (printc.cc:2622-2637): render a
    /// bitfield write into an explicit (mapped) Varnode as `symbol.field = value`.
    ///
    /// On an unrecognized form, fall back to the functional `INSERT(...)` render.
    fn emit_bitfield_expression(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) {
        let expr = crate::bitfield::expression::InsertExpression::new(fd, op);
        let bitfield = match (expr.expr.is_valid(), &expr.expr.bitfield) {
            (true, Some(b)) => b.clone(),
            _ => {
                // If no other way to print it, print as functional operator.
                self.op_func_ir(fd, arch, op);
                return;
            }
        };
        self.push_op(&tokens::ASSIGNMENT, Some(op_key(op)));
        self.push_op(&tokens::OBJECT_MEMBER, Some(op_key(op)));
        // C++ `pushPartialSymbol(symbol, offsetToBitStruct, theStruct->getSize(),
        // out, op, -1, false)` (printc.cc:2633): the (partial) symbol carrying the
        // *structure* — note `sz == theStruct->getSize()`, not the bit-field
        // Varnode's truncated size, so the partial walk stops at the struct
        // (`off==0 && sz==structSize` -> break) and renders the bare symbol name;
        // the bit-field field token is appended by `push_bitfield_atom` below.
        // Passing the truncated Varnode size here instead would drive the walk into
        // the artificial `._<off>_<sz>_` member (`v1._0_1_.fieldb`).
        if let Some(out) = fd.obank().get(op).and_then(|o| o.get_out()) {
            self.push_bitfield_struct_symbol(fd, arch, out, op, &expr.expr);
        }
        self.push_bitfield_atom(&bitfield, expr.expr.the_struct.as_deref(), op);
        if let Some(val) = fd.obank().get(op).and_then(|o| o.get_in(1)) {
            self.push_vn_ir_m(fd, arch, val, op, self.context.mods());
        }
    }

    /// C++ `PrintC::opPtradd` (printc.cc:900).  `ptr[index]` (value), `&ptr[index]`
    /// (array-notation address), or `ptr + index` (plain pointer arithmetic).
    fn op_ptradd_ir(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) {
        let raw_address = self.context.is_set(modifiers::RUST_RAW_INDEX_ADDRESS);
        if raw_address {
            self.context
                .set_mods(self.context.mods() & !modifiers::RUST_RAW_INDEX_ADDRESS);
        }
        if self.out_lang == crate::kuna_lang::OutLang::Go {
            self.op_go_ptradd(fd, arch, op);
            return;
        }
        if self.out_lang == crate::kuna_lang::OutLang::Rust
            && !self.options.nocasts
            && (self.op_rust_ptradd(fd, arch, op) || self.op_rust_array_address(fd, arch, op))
        {
            return;
        }
        let printval = self
            .context
            .is_set(modifiers::PRINT_LOAD_VALUE | modifiers::PRINT_STORE_VALUE);
        let m = self.context.mods() & !(modifiers::PRINT_LOAD_VALUE | modifiers::PRINT_STORE_VALUE);
        if printval {
            self.push_op(&tokens::SUBSCRIPT, Some(op_key(op)));
        } else if self.options.array_notation() {
            // (kuna) S9 pointer-notation sub-stage: EMIT &base[index].
            let tok = if raw_address {
                &crate::kuna_rustarrayaddr::RAW_ADDRESS
            } else {
                self.lang_token(&tokens::ADDRESSOF)
            };
            self.push_op(tok, Some(op_key(op)));
            self.push_op(&tokens::SUBSCRIPT, Some(op_key(op)));
        } else {
            self.push_op(&tokens::BINARY_PLUS, Some(op_key(op)));
        }
        // C++ pushes in1 (index) then in0 (base) onto the LIFO nodepend; the direct
        // RPN engine drains in push order, so push in0 (base) then in1 (index) to
        // render `base[index]`.
        let in0 = fd.obank().get(op).and_then(|o| o.get_in(0));
        let in1 = fd.obank().get(op).and_then(|o| o.get_in(1));
        let byte_stride = fd
            .obank()
            .get(op)
            .and_then(|o| o.get_in(2))
            .and_then(|v| fd.vbank().get(v))
            .is_some_and(|v| v.is_constant() && v.get_offset() == 1);
        if let Some(base) = in0 {
            // The target spells an unknown byte pointer as void *. Its unit
            // stride still means one DATA word, even under an outer cast.
            let word_pointer = (!printval && byte_stride && self.rt_ctx.ccarm && self.rt_ctx.enabled
                && !self.options.nocasts && self.out_lang == crate::kuna_lang::OutLang::C)
                .then(|| {
                    use crate::dtype::type_metatype::{TYPE_UINT, TYPE_UNKNOWN};
                    let ty = self.printed_operand_type(fd, base, op);
                    let unit = ty.get_word_size()?;
                    let to = ty.get_ptr_to()?;
                    if unit != 2 || ty.get_size() != 2 || to.get_metatype() != TYPE_UNKNOWN || to.get_size() != 1 {
                        return None;
                    }
                    let types = arch.types();
                    let word = types.get_base(unit as int4, TYPE_UINT).ok()?;
                    types.get_type_pointer(ty.get_size(), word, unit).ok()
                }).flatten();
            if let Some(ty) = &word_pointer { self.push_cast_open(ty, op); }
            self.push_vn_ir_m(fd, arch, base, op, m);
            if let Some(ty) = &word_pointer { self.push_cast_close(ty); }
        }
        // (kuna) An index into an absolute location is an unsigned byte offset
        // of the pointer's width; an index into a variable base stays a signed
        // delta (`p[-1]`).  When the offset can carry the sum past the pointer
        // width, reduce the sum there: the machine wraps, C does not.
        let absolute = in0.filter(|_| byte_stride).and_then(|base| Self::absolute_location_base(fd, base));
        let address_index = match (absolute, in0, in1) {
            (Some(base), Some(base_vn), Some(index)) => fd
                .vbank()
                .get(base_vn)
                .map(|b| b.get_size())
                .filter(|size| *size > 0)
                .is_some_and(|size| {
                    Self::index_offset_names_object(fd, arch.manage(), base_vn, index, size, base)
                }),
            _ => false,
        };
        let index_mods = if address_index { m | modifiers::ABSOLUTE_INDEX } else { m };
        let wrap = if address_index && self.out_lang == crate::kuna_lang::OutLang::C {
            let constant = in1.is_some_and(|i| fd.vbank().get(i).is_some_and(|v| v.is_constant()));
            match in0.and_then(|b| fd.vbank().get(b)).map(|b| b.get_size()) {
                Some(size) if !constant => {
                    arch.types().get_base(size, crate::dtype::type_metatype::TYPE_UINT).ok()
                }
                _ => None,
            }
        } else {
            None
        };
        if let Some(utype) = &wrap {
            self.push_cast_open(utype, op);
        }
        if let Some(in1) = in1 {
            if self.out_lang == crate::kuna_lang::OutLang::Rust
                && !self.options.nocasts
                && (printval || self.options.array_notation())
                && self.push_rust_array_index(fd, arch, in1, op, m)
            {
                return;
            }
            self.push_vn_ir_m(fd, arch, in1, op, index_mods);
        }
        if let Some(utype) = &wrap {
            self.push_cast_close(utype);
        }
    }

    /// (kuna) The address space a pointer-valued base addresses, so a constant
    /// index can be resolved against the object table of the space the pointer
    /// actually points into.  A `PTRSUB` off a spacebase carries the space on
    /// the spacebase's pointer type (the `TypeSpacebase` stand-in for
    /// `Varnode::getSpaceFromConst`); a constant base uses its own pointer
    /// type's address space.  `None` when the type is gone, so the caller keeps
    /// the default data space.
    fn pointer_value_space(fd: &Funcdata, vn: VarnodeId) -> Option<std::rc::Rc<AddrSpace>> {
        let mut cur = vn;
        for _ in 0..4 {
            let v = fd.vbank().get(cur)?;
            let ty = v.get_type();
            if ty.get_metatype() == type_metatype::TYPE_PTR {
                if let Some(spc) = ty.get_pointer_space() {
                    return Some(spc);
                }
                if let Some((Some(spc), _)) = ty.get_ptr_to().and_then(|to| to.spacebase_parts()) {
                    return Some(spc);
                }
            }
            if v.is_constant() || v.is_spacebase() {
                return None;
            }
            let def = v.get_def().and_then(|d| fd.obank().get(d))?;
            match def.code() {
                OpCode::CPUI_PTRSUB
                | OpCode::CPUI_COPY
                | OpCode::CPUI_CAST
                | OpCode::CPUI_INDIRECT
                | OpCode::CPUI_PTRADD => cur = def.get_in(0)?,
                _ => return None,
            }
        }
        None
    }

    /// (kuna) Does the index expression `vn` carry a constant whose
    /// pointer-width representative, added to the absolute `base` address
    /// without leaving the pointer width, names an address inside a known
    /// object?  Such a constant is an absolute byte offset (it prints unsigned,
    /// and a sum carrying it can leave the pointer width, so it is reduced
    /// there); any other constant is a signed delta (`p[-1]`).
    fn index_offset_names_object(
        fd: &Funcdata,
        manage: &kuna_base::space::AddrSpaceManager,
        base_vn: VarnodeId,
        vn: VarnodeId,
        ptr_size: int4,
        base: u64,
    ) -> bool {
        let bits = 8 * ptr_size as u32;
        if !(8..=64).contains(&bits) {
            return false;
        }
        let mask = if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 };
        let top = 1u64 << (bits - 1);
        let space = Self::pointer_value_space(fd, base_vn)
            .or_else(|| manage.get_default_data_space().map(std::rc::Rc::clone));
        let mut pending = vec![vn];
        let mut visited = 0usize;
        while let Some(cur) = pending.pop() {
            visited += 1;
            if visited > 16 {
                return false;
            }
            let Some(v) = fd.vbank().get(cur) else { continue };
            if v.is_constant() {
                let off = v.get_offset() & mask;
                if off & top == 0 {
                    continue;
                }
                let Some(target) = base.checked_add(off).filter(|t| *t <= mask) else { continue };
                let Some(space) = space.clone() else { continue };
                let address = Address::new(space, target);
                if fd.get_arch().query_container_global(&address, 1, &Address::new_invalid()).is_some() {
                    return true;
                }
                continue;
            }
            let Some(def) = v.get_def().and_then(|d| fd.obank().get(d)) else { continue };
            if matches!(
                def.code(),
                OpCode::CPUI_COPY
                    | OpCode::CPUI_CAST
                    | OpCode::CPUI_INT_ADD
                    | OpCode::CPUI_INT_SUB
                    | OpCode::CPUI_INT_MULT
                    | OpCode::CPUI_INT_LEFT
                    | OpCode::CPUI_INT_RIGHT
                    | OpCode::CPUI_INT_ZEXT
                    | OpCode::CPUI_INT_SEXT
                    | OpCode::CPUI_PTRADD
            ) {
                for i in 0..def.num_input() {
                    if let Some(x) = def.get_in(i) {
                        pending.push(x);
                    }
                }
            }
        }
        false
    }

    /// (kuna) The address of `vn` when it is an absolute location — a constant
    /// address or a `PTRSUB` off a constant (the global spacebase) — so an index
    /// into it is an unsigned byte offset of the pointer's width rather than a
    /// signed delta from a variable.  A register base, the stack pointer
    /// included, is a variable and yields `None`.
    fn absolute_location_base(fd: &Funcdata, vn: VarnodeId) -> Option<u64> {
        let mut cur = vn;
        for _ in 0..4 {
            let v = fd.vbank().get(cur)?;
            if v.is_constant() {
                return Some(v.get_offset());
            }
            let def = v.get_def().and_then(|d| fd.obank().get(d))?;
            match def.code() {
                OpCode::CPUI_PTRSUB => {
                    let base = def.get_in(0).and_then(|b| fd.vbank().get(b))?;
                    let off = def.get_in(1).and_then(|o| fd.vbank().get(o))?;
                    return (base.is_constant() && off.is_constant())
                        .then(|| base.get_offset().wrapping_add(off.get_offset()));
                }
                OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INDIRECT => {
                    cur = def.get_in(0)?;
                }
                _ => return None,
            }
        }
        None
    }

    /// C++ `PrintC::pushPartialSymbol` (printc.cc:2019-2141), the STRUCT / UNION /
    /// ARRAY arms of the type walk (the symbol-mapped member-access render
    /// `glob.intfield` / `val.c` / `globvar.b.bval1` and the array-element render
    /// `v1.arr[i]` for a struct field that is an array).
    ///
    /// Reconciled with the kuna naming layer: the base symbol name comes from the
    /// HighVariable's `kuna_name` binding (the `pushSymbol(sym,vn,op)` stand-in,
    /// printc.cc:2127) rather than a `Symbol *`; the walked data-type is the
    /// `kuna_symbol_type` (the `sym->getType()` stand-in, printc.cc:2030).  The
    /// UNION `findTruncation` (type.cc:2613-2627) reads the Funcdata union
    /// resolution cache via [`Funcdata::get_union_field`]; the STRUCT
    /// `findTruncation` (type.cc:1878) walks the field table
    /// ([`Datatype::find_truncation`]).
    ///
    /// Returns `true` when the walk produced a genuine member token (the partial
    /// cover render fired) and `false` otherwise — on `false` the caller renders
    /// the bare symbol name, so a non-partial read stays byte-identical.  The
    /// `allowCast` SUBPIECE-cast arm (printc.cc:2094-2105) is not reached from this
    /// entry (`allow_cast == false`); a whole-array Symbol is still handled by the
    /// caller's existing `name[index]` branch (this ARRAY arm only fires for an
    /// array nested inside a struct field, e.g. `mypiece.arr[i]`).
    #[allow(clippy::too_many_arguments)]
    fn push_partial_symbol_ir(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        name: &str,
        sym_type: std::rc::Rc<crate::dtype::Datatype>,
        off_in: int8,
        sz_in: int4,
        vn: VarnodeId,
        op: OpId,
        slot: int4,
        allow_cast: bool,
    ) -> bool {
        let whole = std::rc::Rc::clone(&sym_type);
        let walk = self.partial_walk(fd, arch, sym_type, off_in, sz_in, vn, op, slot, allow_cast);
        self.push_partial_walk(fd, arch, name, &whole, walk, sz_in, vn, op)
    }

    /// The member walk of [`Self::push_partial_symbol_ir`] (C++ `pushPartialSymbol`'s
    /// type descent), without emitting anything: the member tokens, the trailing
    /// truncation cast, and the type an artificial `._<off>_<sz>_` member was taken
    /// out of.
    #[allow(clippy::too_many_arguments)]
    fn partial_walk(
        &self,
        fd: &Funcdata,
        arch: &Architecture,
        sym_type: std::rc::Rc<crate::dtype::Datatype>,
        off_in: int8,
        sz_in: int4,
        vn: VarnodeId,
        op: OpId,
        slot: int4,
        allow_cast: bool,
    ) -> PartialWalk {
        use crate::dtype::type_metatype;
        // PartialSymbolEntry stack (C++ `vector<PartialSymbolEntry> stack`,
        // printc.cc:2026): each entry is a resolved member token — either an
        // `object_member` (`.field`) for a struct/union field, or a `subscript`
        // (`[index]`) for an array element (printc.cc:2062-2070).
        let mut stack: Vec<PartialEntry> = Vec::new();
        let stack_views = sym_type.get_name().starts_with("stack_views_");
        let mut ct = Some(sym_type);
        let mut off: int8 = off_in;
        let mut sz: int4 = sz_in;
        // C++ `Datatype *finalcast = 0` (printc.cc:2024): set by the `allowCast`
        // arm when the trailing truncation is a SUBPIECE-style cast (`(undefined1)
        // v1.flagfield`); rendered as a leading `(cast)` before the member tokens.
        let mut finalcast: Option<std::rc::Rc<crate::dtype::Datatype>> = None;
        // (kuna `partialaccess`) The type an artificial `._<off>_<sz>_` member was
        // taken out of.
        let mut unnamed_in: Option<std::rc::Rc<crate::dtype::Datatype>> = None;
        let mut truncated: Option<std::rc::Rc<crate::dtype::Datatype>> = None;
        let volatile_annotation = fd.vbank().get(vn).is_some_and(|v| v.is_annotation() && v.is_volatile());
        let facing_type = crate::kuna_aggregatefields::edge_type(fd, vn, op, slot);

        while let Some(cur) = ct.clone() {
            // (kuna arraycoverwidth) The upstream whole-symbol break exits the
            // walk before the ARRAY arm can see a cover that spans more than one
            // element, so a 16-byte `movaps` transfer through a `char v30[16]`
            // bank left the caller to render `v30[0]` -- a one-byte lvalue for a
            // sixteen-byte access.  Such a cover has no subscript that describes
            // it; letting the walk continue reaches the artificial-field branch
            // below and renders `v30._0_16_`, the same width-carrying notation a
            // PARTIAL multi-element access already gets.  Scalars, structs,
            // unions and single-element covers keep the upstream break.
            let wide_array_cover =
                sz != 0 && crate::kuna_arraycoverwidth::spans_multiple_elements(&cur, sz);
            let scalar_frame_cover = stack_views
                && cur.get_metatype() == type_metatype::TYPE_STRUCT
                && fd.vbank().get(vn).is_some_and(|v| {
                    !matches!(v.get_type().get_metatype(), type_metatype::TYPE_STRUCT | type_metatype::TYPE_UNION)
                });
            let aggregate_annotation = volatile_annotation && matches!(cur.get_metatype(),
                type_metatype::TYPE_ARRAY | type_metatype::TYPE_STRUCT | type_metatype::TYPE_UNION);
            if off == 0
                && !aggregate_annotation
                && !wide_array_cover
                && !scalar_frame_cover
                && (sz == 0
                    || (sz == cur.get_size()
                        && (!cur.needs_resolution()
                            || cur.get_metatype() == type_metatype::TYPE_PTR
                            || (cur.get_metatype() == type_metatype::TYPE_STRUCT
                                && facing_type.as_ref().is_some_and(|ty| std::rc::Rc::ptr_eq(ty, &cur))))))
            {
                break;
            }
            let mut succeeded = false;
            let meta = cur.get_metatype();
            if meta == type_metatype::TYPE_STRUCT {
                if crate::kuna_aggregatefields::resolves_whole_struct(fd, &cur, sz, op, slot) {
                    break;
                }
                match cur.find_truncation(off, sz, op, slot) {
                    Ok(Some((idx, newoff))) => {
                        if let Some(f) = cur.get_field(idx) {
                            off = newoff;
                            stack.push(PartialEntry::Member(f.name.clone(), f.ident));
                            ct = Some(std::rc::Rc::clone(&f.field_type));
                            succeeded = true;
                        }
                    }
                    Ok(None) | Err(_) => {
                        // C++ printc.cc:2057-2059: `else if (op->code()==CPUI_ZPULL ||
                        // CPUI_SPULL) break;` — the final byte field cannot be
                        // resolved because it is a *bit field* extracted by a
                        // ZPULL/SPULL; the Varnode is already fully resolved (the
                        // bitfield op carries the member), so stop WITHOUT emitting an
                        // artificial `._o_s_` token (which would wrongly produce
                        // `v1._0_1_.fieldb`).
                        let opc = fd.obank().get(op).map(|o| o.code());
                        if opc == Some(OpCode::CPUI_ZPULL) || opc == Some(OpCode::CPUI_SPULL) {
                            break;
                        }
                    }
                }
            } else if meta == type_metatype::TYPE_ARRAY {
                // C++ `TypeArray::getSubEntry` (type.cc:1430): the access maps to
                // element `el = off / elementAlignSize`, with `newoff = off %
                // elementAlignSize` the remaining offset INTO that element.  A
                // request spanning more than one element returns null (no subscript).
                if let Some(elem) = cur.get_array_base() {
                    let elsize = elem.get_align_size().max(1);
                    let noff = off % elsize as int8;
                    let nel = (off / elsize as int8) as int4;
                    if noff + sz as int8 <= elsize as int8 {
                        off = noff;
                        stack.push(PartialEntry::Subscript(nel));
                        ct = Some(elem);
                        succeeded = true;
                    }
                }
            } else if meta == type_metatype::TYPE_UNION {
                // TypeUnion::findTruncation (type.cc:2613): read the cached union
                // resolution for this (type, op, slot) edge.  No new scoring.
                let field = if cur.needs_resolution() {
                    fd.get_union_resolution(&cur, op, slot)
                        .map(|r| r.get_field_num())
                        .filter(|&n| n >= 0)
                        .and_then(|n| cur.get_field(n).map(|f| (n, f.offset, f.name.clone(), f.ident, std::rc::Rc::clone(&f.field_type))))
                } else {
                    None
                };
                let field = self.assigned_pointer(fd, vn, op, sz)
                    .and_then(|_| super::kuna_wordhelpers::pointer_member(&cur, off, sz))
                    .and_then(|n| cur.get_field(n).map(|f| (n, f.offset, f.name.clone(), f.ident, std::rc::Rc::clone(&f.field_type))))
                    .or(field);
                match field {
                    Some((_n, foff, fname, fident, ftype)) => {
                        // newoff = offset - field->offset; truncation must fit the
                        // field (type.cc:2621-2624).
                        let newoff = off - foff as int8;
                        if newoff + sz as int8 > ftype.get_size() as int8 {
                            // Truncation spans more than one field: findTruncation
                            // returns null.  Fall to the `else if size==sz` check.
                            if cur.get_size() == sz && !volatile_annotation {
                                break;
                            }
                            // !succeeded artificial-field fallthrough below.
                        } else {
                            off = newoff;
                            stack.push(PartialEntry::Member(fname, fident));
                            ct = Some(ftype);
                            succeeded = true;
                        }
                    }
                    None => {
                        // else if (ct->getSize() == sz) break; (printc.cc:2091).
                        if cur.get_size() == sz && !volatile_annotation {
                            break;
                        }
                    }
                }
            } else if allow_cast {
                // C++ `else if (allowCast)` (printc.cc:2094-2105): the walk has
                // reached a scalar leaf (e.g. the `flags` enum field) but the access
                // truncates it (a 1-byte read of the 8-byte `flagfield`).  When the
                // truncation is a low-end SUBPIECE-style cast, render it as a leading
                // `(outtype)` cast over the whole member: `(undefined1)v1.flagfield`.
                // `vn->getHigh()->getType()`: by the W10 print convention the high
                // type is pinned to the Varnode's own type at print-time (the same
                // stand-in `vn_high_type` uses), so read it directly.
                let outtype = fd.vbank().get(vn).map(|v| std::rc::Rc::clone(v.get_type()));
                // `getFirstWholeMap()->getAddr().getSpace()` is the Symbol's storage
                // space (the stack space for a stack local); its endianness gates the
                // SUBPIECE direction.  The Varnode's own space is the same storage
                // here, so use it as the C++ `spc == 0` fallback already does.
                let is_big = fd
                    .vbank()
                    .get(vn)
                    .and_then(|v| v.get_addr().get_space().map(|s| s.is_big_endian()))
                    .unwrap_or(false);
                if let (Some(outtype), Some(strat)) = (outtype, cast_strategy_for(arch)) {
                    let off_u = if off >= 0 { off as uint4 } else { 0 };
                    if strat.is_subpiece_cast_endian(&outtype, &cur, off_u, is_big) {
                        finalcast = Some(outtype);
                        truncated = Some(std::rc::Rc::clone(&cur));
                        ct = None;
                        succeeded = true;
                    }
                }
                // If the truncation is NOT a plain SUBPIECE-style cast, fall through
                // to the `!succeeded` artificial-field branch (C++ printc.cc:2106):
                // the leftover offset/size renders as `._<off>_<sz>_`.
            } else if !stack.is_empty() {
                // ARRAY/scalar leaf with allowCast disabled, but a member token was
                // already collected: emit the leftover as an artificial `._o_s_`
                // member rather than discarding the resolved prefix (C++ reaches the
                // `!succeeded` branch here too).  Leaving `succeeded == false`.
            }
            // NOTE: two leaves land here with an empty stack.  A SCALAR whose
            // truncation is not a SUBPIECE cast, and an ARRAY whose access spans
            // more than one element (`TypeArray::getSubEntry` returns null): an
            // 8-byte write into `undefined1[16]` has no subscript that describes
            // it, so it renders `v1._0_8_` — the size the subscript could not
            // carry.  C++ `pushPartialSymbol`
            // (printc.cc:2106-2117) takes the `!succeeded` artificial-field branch for a
            // scalar truncation that is not a SUBPIECE cast — the LOSS-245 store LHS
            // `local._2_2_ = big(...)` (an int2 write at offset 2 of the tied int8
            // `local`, `allowCast` off because the assignment output is not a read).
            // So this scalar leaf FALLS THROUGH (no bail) to the `._<off>_<sz>_` token
            // emitter below, matching the C++ render.  (Previously this bailed with
            // `return false` so a scalar rendered its bare name; that suppressed the
            // partial-field render for tied scalar sub-accesses.)
            if !succeeded {
                // Subtype was not good (printc.cc:2106-2117): generate an artificial
                // member name based on offset/size (`unnamedField(off,sz)` →
                // `._<off>_<sz>_`).  Reached when a composite member walk lands on an
                // offset/size with no exact field — the C++ emits the synthetic
                // `_o_s_` token and stops (`ct = 0`).
                if sz == 0 {
                    sz = cur.get_size() - off as int4;
                }
                unnamed_in = Some(std::rc::Rc::clone(&cur));
                stack.push(PartialEntry::Unnamed(off, sz));
                ct = None;
            }
        }

        if allow_cast && finalcast.is_none() && !stack.is_empty() {
            let value = if fd.obank().get(op).is_some_and(|o| super::kuna_piecesign::reads_sign(o.code())) {
                crate::kuna_declhightype::merged_type(fd, vn)
            } else {
                fd.vbank().get(vn).map(|v| std::rc::Rc::clone(v.get_type()))
            };
            if let (Some(member), Some(value)) = (&ct, value) {
                if super::kuna_piecesign::changes_sign(&value, member) {
                    finalcast = Some(value);
                } else {
                    finalcast = super::kuna_piecesign::void_member_access(fd, &*arch.types(), member, vn, op, slot);
                }
            }
        }
        let member = truncated.or_else(|| ct.clone());
        let result_type = finalcast.clone().or(ct);
        PartialWalk { stack, finalcast, unnamed_in, result_type, member }
    }

    /// Emit a walked partial access: the member path over `name`, whose whole
    /// type is `whole`, with the trailing truncation cast, or the typed rendering
    /// `partialaccess` gives an artificial `._<off>_<sz>_` member. Returns
    /// `false` for a whole-symbol cover, which the caller renders as the bare
    /// name.
    #[allow(clippy::too_many_arguments)]
    fn push_partial_walk(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        name: &str,
        whole: &std::rc::Rc<crate::dtype::Datatype>,
        walk: PartialWalk,
        sz_in: int4,
        vn: VarnodeId,
        op: OpId,
    ) -> bool {
        let PartialWalk { mut stack, finalcast, unnamed_in, member, .. } = walk;
        // No member tokens collected and no trailing cast: this is a whole-symbol
        // cover, render bare (the caller emits the plain name).
        if stack.is_empty() && finalcast.is_none() {
            return false;
        }

        if self.out_lang == crate::kuna_lang::OutLang::Go && finalcast.is_none() && sz_in > 0 {
            if let (Some(PartialEntry::Unnamed(offset, size)), Some(container)) =
                (stack.last(), unnamed_in.as_deref())
            {
                let offset = *offset;
                let rendered = self.go_value_type(fd, arch, vn, op);
                if let Some(view) = crate::kuna_gobyteview::plan(fd, arch, vn, op, container, offset, *size, rendered) {
                    stack.pop();
                    if let crate::kuna_gobyteview::View::Integer(pointer) = &view {
                        self.push_op(&tokens::DEREFERENCE, Some(op_key(op)));
                        self.push_cast_open(pointer, op);
                        self.push_go_call("unsafe.Add", op);
                        self.push_op(&tokens::COMMA, Some(op_key(op)));
                        self.push_go_call("unsafe.Pointer", op);
                        self.push_op(&tokens::ADDRESSOF, Some(op_key(op)));
                    }
                    self.push_partial_path(name, &stack, vn, op);
                    if matches!(view, crate::kuna_gobyteview::View::Integer(_)) {
                        self.push_constant_ir_fmt_sign(offset as uintb, 0, op, display_format::NONE, false);
                    }
                    return true;
                }
            }
        }

        let overlapped = self.overlapped_object(fd, arch, vn);
        let piece = match stack.last() {
            Some(PartialEntry::Unnamed(o, s))
                if *s > 0 && self.options.partial_access && self.out_lang == crate::kuna_lang::OutLang::C =>
            {
                crate::kuna_partialaccess::Piece::plan(fd, arch, vn, op, *o, *s, sz_in == 0, overlapped, unnamed_in.as_deref())
            }
            _ => None,
        };
        if piece.is_some() {
            stack.pop();
        }
        if let Some(p) = &piece {
            self.push_piece_open(p, op);
        }

        // A leading `(cast)` over the whole member access (Rust: a trailing
        // `as T`, closed at the single exit below).
        let final_cast_open = match (&finalcast, self.options.nocasts) {
            (Some(fc), false) if !(stack.is_empty() && self.partial_cast_drops(fd, arch, vn, op, fc, whole, name)) => {
                self.push_cast_open(fc, op);
                Some(fc.clone())
            }
            _ => None,
        };
        if let Some(member) = member.as_ref().filter(|_| overlapped) {
            self.push_volatile_view(member, op);
        } else if let Some(pointer) = member.as_ref().filter(|member| super::kuna_wordhelpers::is_word(member))
            .and_then(|member| self.assigned_pointer(fd, vn, op, member.get_size()))
        {
            self.push_word_view(&pointer, op);
            self.push_op(&tokens::ADDRESSOF, Some(op_key(op)));
        }
        self.push_partial_path(name, &stack, vn, op);
        if let Some(fc) = &final_cast_open {
            self.push_cast_close(fc);
        }
        if let Some(p) = &piece {
            self.push_piece_close(p, op);
        }
        true
    }

    /// The member path of a partial access over `name`: every member, subscript
    /// and artificial `._<off>_<sz>_` entry of `stack`.
    fn push_partial_path(&mut self, name: &str, stack: &[PartialEntry], vn: VarnodeId, op: OpId) {
        // Push the member ops in REVERSE stack order (C++ printc.cc:2124-2126:
        // `for(i=stack.size()-1;i>=0;--i) pushOp(stack[i].token,op)`).  The
        // outermost access (the last-resolved element) binds tightest, so e.g. for
        // `v1.arr[i]` the stack is `[Member("arr"), Subscript(i)]` and the ops emit
        // SUBSCRIPT then OBJECT_MEMBER, yielding `(v1.arr)[i]` not `(v1[i]).arr`.
        for entry in stack.iter().rev() {
            match entry {
                PartialEntry::Member(_, _) | PartialEntry::Unnamed(_, _) => {
                    // C++ both the field and the artificial-name entry use
                    // `entry.token = &object_member` (printc.cc:2049 / 2109).
                    self.push_op(&tokens::OBJECT_MEMBER, Some(op_key(op)));
                }
                PartialEntry::Subscript(_) => {
                    self.push_op(&tokens::SUBSCRIPT, Some(op_key(op)));
                }
            }
        }
        // The base name (the kuna_name stand-in for pushSymbol).
        self.push_atom(&Atom::with_op_vn(
            name.to_string(),
            TagType::VarToken,
            crate::printlanguage::SyntaxHighlight::var_color,
            op_key(op),
            vn_key(vn),
        ));
        // Per entry, in forward order (printc.cc:2128-2140): a field emits its name
        // Atom (`Atom(field->name,fieldtoken,...,parent,field->ident,op)`); an array
        // subscript emits the index as a constant-color integer literal
        // (`push_integer(entry.offset,...)`, printc.cc:2133).
        for entry in stack {
            match entry {
                PartialEntry::Member(fname, fident) => {
                    self.push_atom(&Atom::field(
                        fname.clone(),
                        TagType::FieldToken,
                        crate::printlanguage::SyntaxHighlight::no_color,
                        0,
                        *fident,
                        op_key(op),
                    ));
                }
                PartialEntry::Subscript(index) => {
                    // C++ `push_integer(entry.offset, entry.size, (entry.offset < 0),
                    // syntax, 0, op, 0)` (printc.cc:2132): an array-subscript entry
                    // has `entry.size == 0`, so the index renders through the integer
                    // formatter — the `val<=10 -> dec` / `mostNaturalBase` hex/dec
                    // rule, NOT an unconditional decimal.
                    let sign = *index < 0;
                    self.push_constant_ir_fmt_sign(
                        *index as uintb,
                        0,
                        op,
                        display_format::NONE,
                        sign,
                    );
                }
                PartialEntry::Unnamed(eoff, esize) => {
                    // C++ printc.cc:2129-2135 (`entry.field == 0`): a negative/zero
                    // `size` renders the offset as an integer; a positive size emits
                    // the synthetic `_<off>_<size>_` field atom.
                    if *esize <= 0 {
                        self.push_constant_ir_fmt_sign(
                            *eoff as uintb,
                            *esize,
                            op,
                            display_format::NONE,
                            *eoff < 0,
                        );
                    } else {
                        let field = crate::printlanguage::unnamed_field(*eoff as int4, *esize);
                        self.push_atom(&Atom::with_op(
                            field,
                            TagType::Syntax,
                            crate::printlanguage::SyntaxHighlight::no_color,
                            op_key(op),
                        ));
                    }
                }
            }
        }
    }

    /// (kuna `partialaccess`) The member walk `push_vn_explicit_ir` gives `vn`
    /// when it prints as part of a mapped Symbol, with the Symbol's name.
    fn piece_walk(
        &self,
        fd: &Funcdata,
        arch: &Architecture,
        vn: VarnodeId,
        op: OpId,
        slot: int4,
        allow_cast: bool,
    ) -> Option<(String, PartialWalk)> {
        use crate::dtype::type_metatype;
        let v = fd.vbank().get(vn)?;
        if v.is_constant() || v.is_implied() {
            return None;
        }
        let (name, sym_off, sym_type) = self.emitted_high_symbol(fd, v.get_high()?)?;
        let st = sym_type?;
        let symoff = sym_off.max(0);
        let asize = v.get_size();
        let composite = matches!(
            st.get_metatype(),
            type_metatype::TYPE_STRUCT | type_metatype::TYPE_UNION | type_metatype::TYPE_ARRAY
        );
        if !composite && !((symoff > 0 || asize < st.get_size()) && symoff + asize <= st.get_size()) {
            return None;
        }
        Some((name, self.partial_walk(fd, arch, st, symoff as int8, asize, vn, op, slot, allow_cast)))
    }

    /// The type of the member or cast this access actually prints, including
    /// the typed pointer used when no member names the Symbol's bytes.
    pub(super) fn partial_piece_type(
        &self,
        fd: &Funcdata,
        arch: &Architecture,
        vn: VarnodeId,
        op: OpId,
        slot: int4,
    ) -> Option<std::rc::Rc<crate::dtype::Datatype>> {
        if self.out_lang != crate::kuna_lang::OutLang::C {
            return None;
        }
        let (_, walk) = self.piece_walk(fd, arch, vn, op, slot, slot >= 0)?;
        let Some(PartialEntry::Unnamed(off, size)) = walk.stack.last() else {
            // Named frame members follow the explicit stackviews control too.
            if !crate::kuna_stackviews::enabled(fd) {
                let value = fd.vbank().get(vn)?;
                let high = fd.high_bank().get(value.get_high()?)?;
                if (0..high.num_instances()).any(|index| {
                    fd.vbank().get(high.get_instance(index)).is_some_and(|value| {
                        value.get_space().get_type() == kuna_base::space::spacetype::IPTR_SPACEBASE
                    })
                }) {
                    return None;
                }
            }
            use crate::dtype::type_metatype;
            let width = fd.vbank().get(vn)?.get_size();
            return walk.result_type.filter(|ty| ty.get_size() == width && matches!(
                ty.get_metatype(), type_metatype::TYPE_BOOL | type_metatype::TYPE_INT
                    | type_metatype::TYPE_UINT | type_metatype::TYPE_UNKNOWN
                    | type_metatype::TYPE_FLOAT | type_metatype::TYPE_PTR
            ));
        };
        if !self.options.partial_access {
            return None;
        }
        if *size <= 0 {
            return None;
        }
        match crate::kuna_partialaccess::Piece::plan(fd, arch, vn, op, *off, *size, false, false, walk.unnamed_in.as_deref())? {
            crate::kuna_partialaccess::Piece::Pointer {
                pointee: crate::kuna_partialaccess::Pointee::Typed(pointer),
                ..
            } => pointer.get_ptr_to(),
            _ => None,
        }
    }

    /// (kuna `partialaccess`) A plain store or copy of a width C has no scalar
    /// for, into bytes no member names, as the compiler's `__builtin_memset` or
    /// `__builtin_memmove` of exactly those bytes. Like the printer's other copies
    /// they need no declaration: a program that never calls `memset` or `memcpy`
    /// imports neither, so a unit would declare neither. The source is a
    /// constant whose bytes are all equal, the same kind of piece, or a variable;
    /// a whole array variable takes a copy out of such a piece the same way.
    /// Anything else (an intrinsic, an expression) declines and the statement
    /// keeps its assignment.
    fn emit_wide_copy(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) -> bool {
        use crate::dtype::type_metatype;
        use crate::kuna_partialaccess::is_scalar_width;
        if !self.options.partial_access || self.out_lang != crate::kuna_lang::OutLang::C {
            return false;
        }
        let Some((out, input)) = fd
            .obank()
            .get(op)
            .filter(|o| o.code() == OpCode::CPUI_COPY)
            .and_then(|o| Some((o.get_out()?, o.get_in(0)?)))
        else {
            return false;
        };
        let Some(ov) = fd.vbank().get(out) else { return false };
        let size = ov.get_size();
        if size <= 0 || is_scalar_width(size) || ov.get_type().get_metatype() == type_metatype::TYPE_FLOAT {
            return false;
        }
        let target = self.wide_piece(fd, arch, out, op, -1, false);
        let Some(source) = self.wide_source(fd, arch, input, op, 0) else { return false };
        let whole_array = is_wide_variable(ov)
            && matches!(ov.get_type().get_metatype(), type_metatype::TYPE_ARRAY | type_metatype::TYPE_UNKNOWN);
        if target.is_none() && !(whole_array && matches!(source, WideSource::Piece(..))) {
            return false;
        }
        self.push_wide_call(&source, op);
        match target {
            Some((name, walk, off)) => self.push_piece_address(arch, &name, &walk, off, out, op),
            None => {
                self.push_op(&tokens::ADDRESSOF, Some(op_key(op)));
                self.push_vn_ir(fd, arch, out, op);
            }
        }
        self.push_wide_source(fd, arch, source, input, op);
        true
    }

    /// (kuna `partialaccess`) `*p = v` where `p` points at an array: C assigns
    /// no array, so the statement writes the same bytes with the compiler's
    /// builtin. A volatile target and a value with no address to copy from (the
    /// result of an operator) keep the assignment.
    fn emit_wide_store(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) -> bool {
        use crate::kuna_typequal::is_volatile;
        if !self.options.partial_access
            || self.out_lang != crate::kuna_lang::OutLang::C
            || self.sink_value.is_some_and(|(store, _)| store == op)
        {
            return false;
        }
        let Some((ptr, value)) = fd.obank().get(op).and_then(|o| Some((o.get_in(1)?, o.get_in(2)?))) else {
            return false;
        };
        let size = fd.vbank().get(value).map(|v| v.get_size());
        let array = fd.vn_type_read_facing(ptr, op).get_ptr_to().is_some_and(|t| {
            t.get_metatype() == type_metatype::TYPE_ARRAY
                && Some(t.get_size()) == size
                && !is_volatile(&t)
                && !t.get_array_base().is_some_and(|element| is_volatile(&element))
        });
        if !array || self.is_value_indirect_input(fd, ptr) {
            return false;
        }
        let Some(source) = self.wide_source(fd, arch, value, op, 2) else { return false };
        self.push_wide_call(&source, op);
        if !self.push_post_increment(fd, arch, op, ptr, false) {
            let mods = self.context.mods() & !(modifiers::PRINT_LOAD_VALUE | modifiers::PRINT_STORE_VALUE);
            self.push_vn_ir_m(fd, arch, ptr, op, mods);
        }
        self.push_wide_source(fd, arch, source, value, op);
        true
    }

    /// (kuna `partialaccess`) The walk to the artificial member `vn` prints as,
    /// with the member's byte offset, when it covers the whole of `vn`.
    fn wide_piece(
        &self,
        fd: &Funcdata,
        arch: &Architecture,
        vn: VarnodeId,
        op: OpId,
        slot: int4,
        allow_cast: bool,
    ) -> Option<(String, PartialWalk, int8)> {
        let size = fd.vbank().get(vn)?.get_size();
        let (name, walk) = self.piece_walk(fd, arch, vn, op, slot, allow_cast)?;
        match walk.stack.last() {
            Some(&PartialEntry::Unnamed(off, s)) if s == size && walk.finalcast.is_none() => Some((name, walk, off)),
            _ => None,
        }
    }

    /// (kuna `partialaccess`) Where a builtin reads the bytes of `vn` from;
    /// `None` when they are neither one repeated byte nor in a variable.
    fn wide_source(&self, fd: &Funcdata, arch: &Architecture, vn: VarnodeId, op: OpId, slot: int4) -> Option<WideSource> {
        let v = fd.vbank().get(vn)?;
        if v.is_constant() {
            let (size, value) = (v.get_size(), v.get_offset());
            let low = (value & 0xff) as u8;
            let equal = (0..size.min(8) as u32).all(|i| ((value >> (8 * i)) & 0xff) as u8 == low)
                && (size <= 8 || value == 0);
            return equal.then_some(WideSource::Fill(low));
        }
        match self.wide_piece(fd, arch, vn, op, slot, true) {
            Some((name, walk, off)) => Some(WideSource::Piece(name, walk, off)),
            None => is_wide_variable(v).then_some(WideSource::Variable),
        }
    }

    /// (kuna `partialaccess`) Open the builtin that writes `source`; the
    /// caller pushes the target's address, then [`Self::push_wide_source`]. The
    /// instruction reads all its bytes before it writes one, and nothing proves the
    /// two places apart (a pointer may lead into the source), so a copy is a memmove.
    fn push_wide_call(&mut self, source: &WideSource, op: OpId) {
        let key = Some(op_key(op));
        self.push_op(&tokens::FUNCTION_CALL, key);
        let callee = if matches!(source, WideSource::Fill(_)) { "__builtin_memset" } else { "__builtin_memmove" };
        self.push_atom(&Atom::syntax(callee, TagType::FuncToken, crate::printlanguage::SyntaxHighlight::funcname_color));
        self.push_op(&tokens::COMMA, key);
        self.push_op(&tokens::COMMA, key);
    }

    /// (kuna `partialaccess`) The builtin's last two arguments: the fill byte
    /// or the address of `vn`, and the byte count of `vn`.
    fn push_wide_source(&mut self, fd: &Funcdata, arch: &Architecture, source: WideSource, vn: VarnodeId, op: OpId) {
        match source {
            WideSource::Fill(byte) => self.push_constant_ir_fmt_sign(byte as uintb, 0, op, display_format::NONE, false),
            WideSource::Piece(name, walk, off) => self.push_piece_address(arch, &name, &walk, off, vn, op),
            WideSource::Variable => {
                self.push_op(&tokens::ADDRESSOF, Some(op_key(op)));
                self.push_vn_ir(fd, arch, vn, op);
            }
        }
        let size = fd.vbank().get(vn).map_or(0, |v| v.get_size());
        self.push_constant_ir_fmt_sign(size as uintb, 0, op, display_format::NONE, false);
    }

    /// (kuna `partialaccess`) The address of the bytes a walk ends in an
    /// artificial member for: `&v` at offset 0, `&buf[off]` in a byte array,
    /// `(char *)&v + off` otherwise.
    fn push_piece_address(&mut self, arch: &Architecture, name: &str, walk: &PartialWalk, off: int8, vn: VarnodeId, op: OpId) {
        let key = Some(op_key(op));
        let path = &walk.stack[..walk.stack.len().saturating_sub(1)];
        let bytes_array = walk.unnamed_in.as_ref().is_some_and(|c| {
            c.get_metatype() == crate::dtype::type_metatype::TYPE_ARRAY
                && c.get_array_base().is_some_and(|e| e.get_size() == 1)
        });
        if off == 0 {
            self.push_op(&tokens::ADDRESSOF, key);
            self.push_partial_path(name, path, vn, op);
        } else if bytes_array {
            self.push_op(&tokens::ADDRESSOF, key);
            self.push_op(&tokens::SUBSCRIPT, key);
            self.push_partial_path(name, path, vn, op);
            self.push_constant_ir_fmt_sign(off as uintb, 0, op, display_format::NONE, false);
        } else {
            let types = arch.types();
            let char_ptr = types
                .get_type_char(1)
                .and_then(|c| types.get_type_pointer(types.get_size_of_pointer(), c, 1));
            self.push_op(&tokens::BINARY_PLUS, key);
            if let Ok(cp) = &char_ptr {
                self.push_cast_open(cp, op);
            }
            self.push_op(&tokens::ADDRESSOF, key);
            self.push_partial_path(name, path, vn, op);
            if let Ok(cp) = &char_ptr {
                self.push_cast_close(cp);
            }
            self.push_constant_ir_fmt_sign(off as uintb, 0, op, display_format::NONE, false);
        }
    }

    /// (kuna `partialaccess`) Open the cast to the pointer an access reads
    /// through.
    fn push_pointee_cast_open(&mut self, pointee: &crate::kuna_partialaccess::Pointee, op: OpId) {
        match pointee {
            crate::kuna_partialaccess::Pointee::Typed(ptr) => self.push_cast_open(ptr, op),
            crate::kuna_partialaccess::Pointee::Int128 { volatile } => {
                self.push_op(&tokens::TYPECAST, Some(op_key(op)));
                self.push_atom(&Atom::syntax(
                    if *volatile { "volatile unsigned __int128 *" } else { "unsigned __int128 *" },
                    TagType::TypeToken,
                    crate::printlanguage::SyntaxHighlight::type_color,
                ));
            }
        }
    }

    /// (kuna `partialaccess`) Close [`Self::push_pointee_cast_open`].
    fn push_pointee_cast_close(&mut self, pointee: &crate::kuna_partialaccess::Pointee) {
        if let crate::kuna_partialaccess::Pointee::Typed(ptr) = pointee {
            self.push_cast_close(ptr);
        }
    }

    /// (kuna `partialaccess`) Open the rendering that replaces a
    /// `._<off>_<size>_` token; the symbol and its member path follow.
    fn push_piece_open(&mut self, p: &crate::kuna_partialaccess::Piece, op: OpId) {
        use crate::kuna_partialaccess::{Form, Piece};
        match p {
            Piece::Sub { name, .. } => {
                self.push_op(&tokens::FUNCTION_CALL, Some(op_key(op)));
                self.push_atom(&Atom::with_op(
                    name.clone(),
                    TagType::OpToken,
                    crate::printlanguage::SyntaxHighlight::no_color,
                    op_key(op),
                ));
                self.push_op(&tokens::COMMA, Some(op_key(op)));
            }
            Piece::Pointer { form, pointee, bytes } => {
                match form {
                    Form::Index(_) => self.push_op(&tokens::SUBSCRIPT, Some(op_key(op))),
                    _ => self.push_op(&tokens::DEREFERENCE, Some(op_key(op))),
                }
                self.push_pointee_cast_open(pointee, op);
                if let (Form::Bytes(_), Some(bytes)) = (form, bytes) {
                    self.push_op(&tokens::BINARY_PLUS, Some(op_key(op)));
                    self.push_cast_open(bytes, op);
                }
                match form {
                    Form::Decay => {}
                    Form::Element(_) => {
                        self.push_op(&tokens::ADDRESSOF, Some(op_key(op)));
                        self.push_op(&tokens::SUBSCRIPT, Some(op_key(op)));
                    }
                    _ => self.push_op(&tokens::ADDRESSOF, Some(op_key(op))),
                }
            }
        }
    }

    /// (kuna `partialaccess`) Close what [`Self::push_piece_open`] opened.
    fn push_piece_close(&mut self, p: &crate::kuna_partialaccess::Piece, op: OpId) {
        use crate::kuna_partialaccess::{Form, Piece};
        match p {
            Piece::Sub { value_offset, .. } => {
                self.push_constant_ir_fmt_sign(*value_offset as uintb, 0, op, display_format::NONE, false);
            }
            Piece::Pointer { form, pointee, bytes } => match form {
                Form::Index(k) => {
                    self.push_pointee_cast_close(pointee);
                    self.push_constant_ir_fmt_sign(*k as uintb, 0, op, display_format::NONE, false);
                }
                Form::Base | Form::Decay => self.push_pointee_cast_close(pointee),
                Form::Element(k) => {
                    self.push_constant_ir_fmt_sign(*k as uintb, 0, op, display_format::NONE, false);
                    self.push_pointee_cast_close(pointee);
                }
                Form::Bytes(off) => {
                    if let Some(bytes) = bytes {
                        self.push_cast_close(bytes);
                    }
                    self.push_constant_ir_fmt_sign(*off as uintb, 0, op, display_format::NONE, false);
                    self.push_pointee_cast_close(pointee);
                }
            },
        }
    }

    /// C++ `PrintC::pushAnnotation` (printc.cc:1929): render a volatile
    /// read/write annotation operand.  Compute the annotation size from the
    /// userop (`extractAnnotationSize`), query the local scope's container at the
    /// annotation address, and render the whole Symbol (`NVRAM` when it covers
    /// exactly) or the partial-symbol array element (`NVRAM[30]`).  When no Symbol
    /// contains the access, fall to the register-name / `dat_<addr>` unnamed tail
    /// (printc.cc:1957-1974).
    fn push_annotation_ir(&mut self, fd: &Funcdata, arch: &Architecture, vn: VarnodeId, op: OpId) {
        let v = match fd.vbank().get(vn) {
            Some(v) => v,
            None => return,
        };
        let vaddr = v.get_addr().clone();
        let vsize = v.get_size();
        let opaddr = fd.obank().get(op).map(|o| o.get_addr().clone());

        // size = glb->userops.getOp(userind)->extractAnnotationSize(vn, op) for a
        // CALLOTHER; 0 otherwise.
        let mut size = 0i32;
        if let Some(o) = fd.obank().get(op) {
            if o.code() == OpCode::CPUI_CALLOTHER {
                let userind = o
                    .get_in(0)
                    .and_then(|c| fd.vbank().get(c))
                    .map(|cvn| cvn.get_offset())
                    .unwrap_or(0);
                let out_size = o.get_out().and_then(|x| fd.vbank().get(x)).map(|x| x.get_size());
                let in2_size = if o.num_input() > 2 {
                    o.get_in(2).and_then(|x| fd.vbank().get(x)).map(|x| x.get_size())
                } else {
                    None
                };
                if let Some(u) = arch.userops.get_op(userind as u32) {
                    size = u.extract_annotation_size(out_size, in2_size);
                }
            }
        }

        // entry = symScope->queryContainer(addr, size||1, op->getAddr()).  The
        // `map addr` global Symbol lives in the architecture's global scope, which
        // the detached per-function `localmap` reaches only through the
        // `GlobalQuery` snapshot (the same wire the high-naming pass uses); query
        // it for the covering Symbol.  When `size` was 0 the C++ queries with 1 and
        // then adopts the entry's own size — here `name_for_global_varnode` already
        // returns the covering Symbol regardless of the probe size.
        let usepoint = opaddr.unwrap_or_else(|| vaddr.clone());
        let query_size = if size != 0 { size } else { 1 };
        let arch_handle = fd.get_arch();
        let entry = arch_handle.name_for_global_varnode(&vaddr, query_size, &usepoint);
        // size adopts vn->getSize() only when the userop reported 0 and no entry.
        let size = if size != 0 { size } else { vsize };

        if let Some((name, sym_off, sym_type)) = entry {
            // A volatile annotation has no high variable. Record the mapped
            // register here, where its address and printed name are still paired.
            if let Some(ty) = arch.pipeline_register_type(&name) {
                if vaddr.get_space().is_some_and(|space| {
                    arch.translate().get_register_name(space, vaddr.get_offset(), ty.get_size()) == name
                }) {
                    self.unit_registers.record(&name, ty.get_size(), ty, self.rt_ctx.clone());
                }
            }
            if sym_off == 0 {
                self.named_globals.record(fd, arch, &vaddr, &name);
            } else if sym_off > 0 && vaddr.get_offset() >= sym_off as u64 {
                let base = &vaddr - i64::from(sym_off);
                self.named_globals.record(fd, arch, &base, &name);
            }
            // The volatile annotation Symbol renders in special_color (C++
            // pushSymbol: `sym->isVolatile()` -> special_color).  The mapped global
            // carried the `volatil` flag (set by `volatile [ram,...]`), so use it.
            let color = crate::printlanguage::SyntaxHighlight::special_color;
            // Whole-symbol when the access starts at the symbol base and spans the
            // whole type (C++ entry->getSize() == size).  Otherwise a partial cover.
            let whole = sym_off == 0 && sym_type.as_ref().is_some_and(|t| {
                use crate::dtype::type_metatype::{TYPE_ARRAY, TYPE_STRUCT, TYPE_UNION};
                t.get_size() == size && !matches!(t.get_metatype(), TYPE_ARRAY | TYPE_STRUCT | TYPE_UNION)
            });
            if !whole {
                // Partial symbol (printc.cc:1953-1954 pushPartialSymbol).  For an
                // array of scalars the access maps to element
                // `sym_off / elsize` — the array-subscript shape
                // push_vn_explicit_ir renders for symbol-bound highs; any other
                // partial cover takes the member walk (`s.b`, `a[2][1]`).
                if let Some(st) = &sym_type {
                    use crate::dtype::type_metatype::{TYPE_ARRAY, TYPE_STRUCT, TYPE_UNION};
                    let composite = st.get_array_base().is_some_and(|elem| {
                        matches!(elem.get_metatype(), TYPE_ARRAY | TYPE_STRUCT | TYPE_UNION)
                    });
                    if st.get_metatype() == TYPE_ARRAY && !composite {
                        if let Some(elem) = st.get_array_base() {
                            let elsize = elem.get_align_size().max(1);
                            if sym_off >= 0 && (sym_off % elsize) == 0 && size == elem.get_size() && st.get_size() >= elsize {
                                let index = sym_off / elsize;
                                self.push_op(&tokens::SUBSCRIPT, Some(op_key(op)));
                                self.push_atom(&Atom::with_op_vn(
                                    name,
                                    TagType::VarToken,
                                    color,
                                    op_key(op),
                                    vn_key(vn),
                                ));
                                // C++ `pushPartialSymbol` ARRAY arm: the subscript
                                // index renders via `push_integer(el, 0, (el < 0),
                                // syntax, 0, op, 0)` (printc.cc:2132) — the
                                // `val<=10 -> dec` / `mostNaturalBase` hex/dec rule,
                                // not an unconditional decimal.
                                let sign = index < 0;
                                self.push_constant_ir_fmt_sign(
                                    index as uintb,
                                    0,
                                    op,
                                    display_format::NONE,
                                    sign,
                                );
                                return;
                            }
                        }
                    }
                    if self.push_partial_symbol_ir(
                        fd, arch, &name, std::rc::Rc::clone(st), sym_off as int8,
                        size, vn, op, 1, false,
                    ) {
                        return;
                    }
                }
            }
            // Whole symbol, or a partial cover the array/struct walk did not turn
            // into a member token: render the bare Symbol name (printc.cc:1951).
            self.push_atom(&Atom::with_op_vn(
                name,
                TagType::VarToken,
                color,
                op_key(op),
                vn_key(vn),
            ));
            return;
        }

        // No containing Symbol: register name, then kuna `dat_<addr>` / `Space<hex>`
        // (printc.cc:1957-1974).
        let spc = match vaddr.get_space() {
            Some(s) => s,
            None => return,
        };
        let regname = arch.translate().get_register_name(spc, vaddr.get_offset(), size);
        let name = if !regname.is_empty() {
            self.unit_registers.record(&regname, size, v.get_type(), self.rt_ctx.clone());
            regname
        } else if kuna_global_naming(arch, spc) {
            if crate::kuna_wordc::applies(arch) && self.push_data_words(fd, arch, vn, op, &vaddr, size) {
                return;
            }
            self.globalref.record_volatile(arch, &vaddr, size);
            kuna_global_data_name(fd, arch, &vaddr)
        } else {
            let mut s = String::new();
            let sn = spc.get_name();
            let mut chars = sn.chars();
            if let Some(c0) = chars.next() {
                s.extend(c0.to_uppercase());
            }
            s.push_str(chars.as_str());
            let byte_addr =
                kuna_base::space::AddrSpace::byte_to_address(vaddr.get_offset(), spc.get_word_size());
            s.push_str(&format!("{:0width$x}", byte_addr, width = 2 * spc.get_addr_size() as usize));
            s
        };
        self.push_atom(&Atom::with_op_vn(
            name,
            TagType::VarToken,
            crate::printlanguage::SyntaxHighlight::special_color,
            op_key(op),
            vn_key(vn),
        ));
    }

    /// C++ `PrintLanguage::pushVnExplicit` (printlanguage.cc:218) + the
    /// `PrintC` leaf-naming (`pushVnExplicit`/`pushUnnamedLocation`, printc.cc:
    /// 1900-2017): annotation -> constant -> SymbolEntry -> register name ->
    /// kuna `dat_<addr>` global -> `Space<hex>` fallback.
    pub(crate) fn push_vn_explicit_ir(&mut self, fd: &Funcdata, arch: &Architecture, vn: VarnodeId, op: OpId) {
        let v = match fd.vbank().get(vn) {
            Some(v) => v,
            None => return,
        };
        // C++ `PrintLanguage::pushVnExplicit` (printlanguage.cc:221): an annotation
        // operand (the volatile read/write address ref) routes through
        // `pushAnnotation`, never the constant/symbol paths.
        if v.is_annotation() {
            self.push_annotation_ir(fd, arch, vn, op);
            return;
        }
        if v.is_constant() {
            let (off, sz) = (v.get_offset(), v.get_size());
            if self.is_structure_constant(sz) {
                self.push_wide_constant(op, off);
                return;
            }
            // C++ `PrintLanguage::pushVnExplicit` (printlanguage.cc:227) calls
            // `pushConstant(vn->getOffset(), ct, ...)` with `ct =
            // vn->getHighTypeReadFacing(op)`.  `pushConstant` (printc.cc:1813)
            // switches on `ct->getMetatype()`: a `TYPE_FLOAT` constant is rendered
            // by `push_float` (the decimal literal), every other metatype reaches
            // `push_integer` with `ct->getDisplayFormat()` as its `displayFormat`.
            let ct = fd.vn_type_read_facing(vn, op);
            if sz == 8 && self.prints_words() && crate::p9_emit::kuna_widedouble::is_double_word(&ct)
                && ct.get_metatype() != crate::dtype::type_metatype::TYPE_FLOAT
            {
                self.push_double_constant(off, op);
                return;
            }
            // (kuna `wintypes constants`) The SDK's name for a value in a slot
            // the Windows metadata ties to a set of them.
            if self.out_lang == crate::kuna_lang::OutLang::C && arch.sdk_constants.is_some() && !v.is_synthetic_literal() {
                if let Some(named) = crate::kuna_winconstants::name(fd, arch, vn, op, off, sz, &ct) {
                    for _ in 1..named.names.len() {
                        self.push_op(&tokens::BITWISE_OR, Some(op_key(op)));
                    }
                    for (name, value) in named.names.into_iter().zip(named.values) {
                        self.push_atom(&Atom::with_value(
                            name.to_string(),
                            TagType::VarToken,
                            crate::printlanguage::SyntaxHighlight::const_color,
                            op_key(op),
                            vn_key(vn),
                            off,
                        ));
                        self.unit_constants.insert(name, value);
                    }
                    return;
                }
            }
            if (self.out_lang == crate::kuna_lang::OutLang::Go && ct.get_metatype() == type_metatype::TYPE_BOOL)
                || (self.out_lang == crate::kuna_lang::OutLang::Rust && self.rust_boolean_constant(fd, arch, vn, op))
            {
                self.push_atom(&Atom::with_op_vn(if off == 0 { "false" } else { "true" },
                    TagType::VarToken, crate::printlanguage::SyntaxHighlight::const_color,
                    op_key(op), vn_key(vn)));
                return;
            }
            if ct.get_metatype() == crate::dtype::type_metatype::TYPE_FLOAT {
                // C++ `pushConstant` -> `push_float(val, ct->getSize(), ...)`.  The
                // float arm ignores the integer `displayFormat` entirely.
                self.push_float_ir(arch, off, ct.get_size(), op);
                return;
            }
            // Enum arm.  C++ `pushConstant` (printc.cc:1817-1833) switches on the
            // enum's base metatype (TYPE_INT / TYPE_UINT) and, when
            // `ct->isEnumType()`, delegates to `pushEnumConstant` (printc.cc:1822/
            // 1830) — which decomposes the value into the OR of matched flag names.
            // In kuna an enum carries metatype TYPE_INT/TYPE_UINT plus the
            // `enumtype` flag (dtype.rs:5244-5246), exactly as upstream, so the
            // dispatch is the `is_enum_type()` flag check (not a metatype match).
            if ct.is_enum_type() {
                self.push_enum_constant_ir(&ct, off, op, vn);
                return;
            }
            // Char arm.  C++ `pushConstant` (printc.cc:1819/1827): a TYPE_INT /
            // TYPE_UINT constant whose data-type `isCharPrint()` is rendered as a
            // quoted character literal (`pushCharConstant`, printc.cc:1675).  This
            // is the metatype-driven char render (distinct from the equate-Symbol
            // `force_char` display-format path, which already routes through the
            // integer arm below with a FORCE_CHAR display-format override).
            {
                use crate::dtype::type_metatype::{TYPE_INT, TYPE_UINT};
                if matches!(ct.get_metatype(), TYPE_INT | TYPE_UINT) && ct.is_char_print() {
                    self.push_char_constant_ir(fd, &ct, off, op, vn);
                    return;
                }
            }
            // Pointer arm.  C++ `pushConstant` (printc.cc:1842-1854): a TYPE_PTR /
            // TYPE_PTRREL constant whose pointed-to type `isCharPrint()` is rendered
            // as a quoted string literal when the constant resolves to readonly
            // character data (`pushPtrCharConstant`).  If the pointer does not
            // resolve to a readable readonly string, the C++ falls through to the
            // default integer print — so does this arm (it only short-circuits on a
            // successful string push).  The TYPE_CODE (function-name) sub-arm is a
            // documented LOSS below.
            use crate::dtype::type_metatype::{TYPE_PTR, TYPE_PTRREL};
            if matches!(ct.get_metatype(), TYPE_PTR | TYPE_PTRREL) {
                // (kuna `elemptr`) A pointer the rule gave `char *` says the bytes
                // are indexed, never that they end at a zero byte.
                if !v.is_synthetic_literal() && off != 0 && !crate::kuna_elemptr::reaches_element_pointer(fd, vn) {
                    if let Some(sub) = ct.get_ptr_to() {
                        // (kuna `cfstrings`) An entry reads as its string whatever its type,
                        // and so does a literal (kuna `cstringconst`).
                        let sub = if sub.is_char_print() {
                            Some(sub)
                        } else {
                            cfstring_char(arch, off)
                                .or_else(|| crate::kuna_cstringconst::literal_char(arch, off, ct.get_size()))
                        };
                        if let Some(sub) = sub {
                            // point = op->getAddr() (the using op's address; used only
                            // by a segmented resolver — flat spaces ignore it).
                            let point = fd
                                .obank()
                                .get(op)
                                .map(|o| o.get_addr().clone())
                                .unwrap_or_default();
                            // (kuna `elemptr`) A table indexed by a computed value
                            // prints as a literal only when the index cannot run
                            // past it.
                            let bound = if arch.elem_ptr {
                                crate::kuna_elemptr::literal_index_bound(fd, op, vn)
                            } else {
                                None
                            };
                            if self.push_ptr_char_constant_ir(
                                fd,
                                arch,
                                off,
                                ct.get_size(),
                                &sub,
                                &point,
                                op,
                                vn,
                                bound,
                            ) {
                                return;
                            }
                        }
                    }
                }
                // C++ `pushConstant` TYPE_PTR/TYPE_PTRREL arm (printc.cc:1842-1880).
                // After the `pushPtrCharConstant` string short-circuit (above) and
                // the TYPE_CODE function-name sub-arm (a documented LOSS) fail, the
                // C++ `break`s to the shared "Default printing" tail: the gated NULL
                // token, the optional leading typecast, then a force_hex integer.
                // This is what renders a pointer-typed null as `(int4 **)0x0` — the
                // for-loop iterator compare `loopvar != (int4 **)0x0` — rather than a
                // bare decimal `0`.  Previously this arm fell straight through to the
                // signed/unsigned integer path below, dropping both the leading
                // typecast and the force_hex, so the pointer constant printed as `0`.
                if (self.options.null || self.out_lang == crate::kuna_lang::OutLang::Go) && off == 0 {
                    self.push_atom(&Atom::with_op_vn(
                        if self.rt_ctx.ccarm && crate::kuna_worddata::sets_number(fd, arch, op) { "0" }
                        else { self.lang().null_literal }.to_string(),
                        if self.out_lang == crate::kuna_lang::OutLang::Rust { TagType::LiteralToken }
                        else { TagType::VarToken },
                        if self.out_lang == crate::kuna_lang::OutLang::Go { crate::printlanguage::SyntaxHighlight::const_color }
                        else { crate::printlanguage::SyntaxHighlight::var_color },
                        op_key(op),
                        vn_key(vn),
                    ));
                    return;
                }
                if !v.is_synthetic_literal() && self.out_lang == crate::kuna_lang::OutLang::C
                    && self.options.global_ref != crate::kuna_globalref::GlobalRefMode::Off
                    && ct.get_metatype() == crate::dtype::type_metatype::TYPE_PTR
                    && ct.get_word_size() == Some(1)
                    && ct.get_size() == arch.types().get_size_of_pointer()
                    && ct.get_ptr_to().is_some_and(|to| {
                        to.get_metatype() != crate::dtype::type_metatype::TYPE_CODE
                            && (self.options.struct_defs
                                || self.options.header_carries_types
                                || to.get_metatype() == crate::dtype::type_metatype::TYPE_VOID)
                    })
                {
                    if let Some(expression) = self.named_globals.object_address(fd, arch, off) {
                        if !self.options.nocasts { self.push_cast_open(&ct, op); }
                        self.push_atom(&Atom::with_op_vn(
                            expression, TagType::VarToken,
                            crate::printlanguage::SyntaxHighlight::var_color,
                            op_key(op), vn_key(vn),
                        ));
                        if !self.options.nocasts { self.push_cast_close(&ct); }
                        return;
                    }
                }
                if let Some((addr, cast)) = (!v.is_synthetic_literal()).then(|| self.globalref.decide(fd, arch, vn, op, off, &ct)).flatten() {
                    let cast = cast && !self.options.nocasts;
                    if cast { self.push_cast_open(&ct, op); }
                    self.push_global_ref_ir(fd, arch, addr, op, vn);
                    if cast { self.push_cast_close(&ct); }
                    return;
                }
                if self.out_lang == crate::kuna_lang::OutLang::Go {
                    self.push_go_pointer_conversion(&ct, false, op);
                } else if !self.options.nocasts {
                    self.push_cast_open(&ct, op);
                }
                self.context.push_mod();
                if !self.context.is_set(modifiers::FORCE_DEC) {
                    self.context.set_mod(modifiers::FORCE_HEX);
                }
                self.push_constant_ir_fmt_sign(off, sz, op, display_format::NONE, false);
                self.context.pop_mod();
                if !self.options.nocasts {
                    self.push_cast_close(&ct);
                }
                return;
            }
            // (kuna `cstringconst`) A constant at the start of a literal that a
            // call takes as an argument its prototype does not declare a scalar
            // reads as the literal.
            if !v.is_synthetic_literal() && self.out_lang == crate::kuna_lang::OutLang::C {
                if let Some(sub) = crate::kuna_cstringconst::call_literal_char(arch, fd, op, vn, off, sz) {
                    let point = fd.obank().get(op).map(|o| o.get_addr().clone()).unwrap_or_default();
                    if self.push_ptr_char_constant_ir(fd, arch, off, sz, &sub, &point, op, vn, None) {
                        return;
                    }
                }
            }
            // Integer path.  Inside `push_integer` (printc.cc:1376) the varnode
            // high's equate-Symbol format OVERRIDES the read-facing type's format
            // when present.  So: equate-Symbol format wins; otherwise the
            // read-facing type format (e.g. `force datatype octint4 oct` ->
            // `globaloct = 05555`).
            let mut lit = self.integer_literal(fd, arch, vn, &ct);
            if let Some(unsigned) = self.widen_suffix(fd, arch, vn, op) {
                lit.suffix_as_long(arch, unsigned);
            }
            if self.long_constant == Some(op) {
                lit.force_sized = true;
                lit.size_suffix = "L";
            }
            self.push_constant_ir_fmt_sign_flags(
                off,
                sz,
                op,
                lit.display_fmt,
                lit.sign,
                lit.force_unsigned,
                lit.force_sized,
                lit.size_suffix,
            );
            return;
        }
        if let Some((name, data)) = arch.import_data.then(|| import_slot_address(fd, arch, vn, op)).flatten() {
            if data {
                if let Some(object) = v.get_type().get_ptr_to() {
                    self.note_import_address(&name, object);
                }
                self.push_op(&tokens::ADDRESSOF, Some(op_key(op)));
            }
            self.push_atom(&Atom::with_op_vn(
                name,
                TagType::VarToken,
                crate::printlanguage::SyntaxHighlight::global_color,
                op_key(op),
                vn_key(vn),
            ));
            return;
        }
        // HighVariable name resolution (C++ `pushSymbolDetail`: `high->getSymbol()`
        // -> `pushSymbol` -> `sym->getDisplayName()`).  The merged tree binds the
        // angr default name directly on the HighVariable (`ActionNameVars` ->
        // `HighVariable::kuna_name`; the W4 `Symbol`/ScopeLocal stand-in), so a
        // named high renders its bound `vN` name here — for *every* member, which
        // is exactly how the C++ renders all instances of a merged local.
        if let Some(high) = v.get_high() {
            let named = self.emitted_high_symbol(fd, high);
            if let Some((name, sym_off, sym_type)) = named {
                if self.is_value_indirect_input(fd, vn) {
                    if !self.context.is_set(modifiers::PRINT_LOAD_VALUE | modifiers::PRINT_STORE_VALUE) {
                        self.push_op(&tokens::ADDRESSOF, Some(op_key(op)));
                    }
                    self.push_atom(&Atom::with_op_vn(
                        name, TagType::VarToken,
                        crate::printlanguage::SyntaxHighlight::var_color,
                        op_key(op), vn_key(vn),
                    ));
                    return;
                }
                if self.options.bytearray_c
                    && fd.obank().get(op).and_then(|o| o.get_out()) != Some(vn)
                    && self.push_bytearray_read(fd, arch, vn, op)
                {
                    return;
                }
                if self.push_labelled_word(fd, arch, vn, op) {
                    return;
                }
                if self.out_lang == crate::kuna_lang::OutLang::C {
                    let write = fd.obank().get(op).and_then(|o| o.get_out()) == Some(vn);
                    let site = self.named_globals.record_named(fd, arch, vn, write, &name);
                    // A named persistent register is still a register, not a
                    // program object at the same offset in the DATA space.
                    if site.is_none() && sym_off <= 0 {
                        if let Some(ty) = sym_type.as_ref() {
                            self.unit_registers.record_mapped(fd, arch, high, &name, ty, &self.rt_ctx);
                        }
                    }
                    if let Some(site) = site.filter(|_| self.options.header_carries_types) {
                        self.named_globals.note_site(vn_key(vn), site);
                    }
                }
                // Symbol-mapped struct/union member access (C++ `PrintC::
                // pushSymbolDetail` -> `pushPartialSymbol`, printlanguage.cc:256-258
                // + printc.cc:2019-2141).  When the mapped Symbol's data-type is a
                // composite (a UNION that resolves to a field for this op, or a
                // STRUCT whose member contains the access) the varnode is a partial
                // cover of the larger Symbol and renders `name.field` /
                // `name.b.bval1` rather than its raw name.  This is GUARDED tightly:
                // it fires only when the type walk genuinely yields a member token,
                // so a non-partial-cover read (the common case) is byte-unchanged
                // and falls straight through to the bare-name render below.
                if let Some(st) = sym_type.as_ref().filter(|_| self.rt_ctx.go_string_types.is_some()) {
                    if self.push_go_string_word(fd, arch, &name, st, sym_off, vn, op) {
                        return;
                    }
                }
                if let Some(st) = &sym_type {
                    let mt = st.get_metatype();
                    // C++ `pushSymbolDetail` (printlanguage.cc:256-258) routes EVERY
                    // composite-cover access through `pushPartialSymbol`, whose walk
                    // descends array/struct/union members uniformly.  The rust leaf
                    // render handled STRUCT/UNION here but split ARRAY off into a
                    // dedicated `name[index]` branch below, which computes
                    // `index = symboloff / elementAlignSize` WITHOUT consulting the
                    // access size — so an 8-byte write at offset 0 of an
                    // `undefined1[16]` rendered `v1[0] = a0`, claiming a one-byte
                    // store.  The walk's own ARRAY arm has the upstream
                    // `TypeArray::getSubEntry` guard (`noff + sz <= elsize`) and
                    // falls to the artificial `._<off>_<size>_` member when the
                    // access spans elements, so routing a plain ARRAY through it
                    // too both keeps `arr[3]` for a genuine in-element access and
                    // repairs the size-losing ones to `v1._0_8_`.  It also lets an
                    // array whose element needs union resolution (`simpunion
                    // arr[10]`, the `arr[3].ffield` access) descend past the
                    // subscript into the cached union field.  A whole-symbol cover
                    // still returns `false` and falls through to the branch below.
                    if mt == crate::dtype::type_metatype::TYPE_STRUCT
                        || mt == crate::dtype::type_metatype::TYPE_UNION
                        || mt == crate::dtype::type_metatype::TYPE_ARRAY
                    {
                        // C++ `pushSymbolDetail`: `isRead` is true when `op` reads
                        // `vn` (the input slot); false when `vn` is the output (the
                        // assignment LHS), where the artificial slot is -1.
                        let is_out =
                            fd.obank().get(op).and_then(|o| o.get_out()) == Some(vn);
                        let is_read = !is_out;
                        let inslot = if is_read {
                            fd.obank().get(op).map(|o| o.get_slot(vn)).unwrap_or(-1)
                        } else {
                            -1
                        };
                        // `symboloff` is the in-symbol byte offset; C++ resets a -1
                        // (whole-symbol) offset to 0 before the partial walk when the
                        // type needs resolution (printlanguage.cc:249-255).
                        let symoff = if sym_off < 0 { 0 } else { sym_off };
                        if self.push_partial_symbol_ir(
                            fd,
                            arch,
                            &name,
                            std::rc::Rc::clone(st),
                            symoff as int8,
                            v.get_size(),
                            vn,
                            op,
                            inslot,
                            is_read,
                        ) {
                            return;
                        }
                    }
                }
                // Array/struct member access: if the mapped Symbol is an array and
                // the access is at a non-base offset (or the symbol is strictly
                // larger than the access), render `name[index]` (C++
                // `PrintC::pushSymbolDetail`'s array branch).
                if let Some(st) = &sym_type {
                    if st.get_metatype() == crate::dtype::type_metatype::TYPE_ARRAY {
                        if let Some(elem) = st.get_array_base() {
                            // C++ `TypeArray::getSubEntry` (type.cc:1430-1434)
                            // strides by the element's *aligned* size, not its raw
                            // size: e.g. a 10-byte `float10` occupies 16 bytes per
                            // element, so `ldarr[1]` lives at byte offset 0x10.
                            let elsize = elem.get_align_size().max(1);
                            // The access maps to element `index` when it lies
                            // within the array and the offset divides the element.
                            if sym_off >= 0 && (sym_off % elsize) == 0 && st.get_size() > elsize {
                                let index = sym_off / elsize;
                                // `name[index]` via the subscript op-token.
                                self.push_op(&tokens::SUBSCRIPT, Some(op_key(op)));
                                self.push_atom(&Atom::with_op_vn(
                                    name,
                                    TagType::VarToken,
                                    crate::printlanguage::SyntaxHighlight::var_color,
                                    op_key(op),
                                    vn_key(vn),
                                ));
                                // C++ `pushPartialSymbol` ARRAY arm renders the index
                                // via `push_integer(el, 0, (el < 0), syntax, 0, op, 0)`
                                // (printc.cc:2132), so the subscript follows the
                                // `val<=10 -> dec` / `mostNaturalBase` hex/dec rule —
                                // not an unconditional decimal.  Without this an index
                                // whose natural base is 16 (e.g. `arr[0xb]`) lost the
                                // oracle's hex rendering.
                                let sign = index < 0;
                                self.push_constant_ir_fmt_sign(
                                    index as uintb,
                                    0,
                                    op,
                                    display_format::NONE,
                                    sign,
                                );
                                return;
                            }
                        }
                    }
                }
                // Scalar partial-cover access (C++ `pushSymbolDetail`,
                // printlanguage.cc:256-258): when a Varnode reads only PART of a
                // mapped SCALAR Symbol — `symboloff + vn->getSize() <=
                // sym->getType()->getSize()` and the access is NOT the whole symbol
                // — C++ routes it through `pushPartialSymbol`, NOT a bare name.  For
                // an int4/int2 sub-access of a tied int8 stack `local` (the
                // `mergeAddrTied`/`groupWith` partial-field members of LOSS-245),
                // `pushPartialSymbol`'s scalar arms render `(int4)local` (a
                // SUBPIECE-style `finalcast` for an off-0 truncation, printc.cc:2094-
                // 2105) or `local._2_2_` (the artificial `unnamedField` token for a
                // non-zero offset, printc.cc:2106-2117).  The composite branches above
                // already covered STRUCT/UNION/ARRAY symbols; this adds the scalar leaf
                // the C++ `pushSymbolDetail` treats identically.  `allowCast == isRead`
                // (the input slot is a read; the assignment LHS is an output), matching
                // the C++ `inslot`/`isRead` derivation.
                if let Some(st) = &sym_type {
                    let mt = st.get_metatype();
                    let is_composite = matches!(
                        mt,
                        crate::dtype::type_metatype::TYPE_STRUCT
                            | crate::dtype::type_metatype::TYPE_UNION
                            | crate::dtype::type_metatype::TYPE_ARRAY
                    );
                    let symoff = if sym_off < 0 { 0 } else { sym_off };
                    let asize = v.get_size();
                    // The C++ `pushSymbolDetail` gate (printlanguage.cc:256): the
                    // access fits within the symbol type and is a genuine PARTIAL
                    // (off > 0 or strictly narrower) — a whole-symbol cover keeps the
                    // bare name below (and `push_partial_symbol_ir` returns false for
                    // it anyway, so this is a no-op for the common full-width read).
                    let is_partial = symoff > 0 || asize < st.get_size();
                    if !is_composite
                        && is_partial
                        && (symoff as int8) + (asize as int8) <= st.get_size() as int8
                    {
                        let is_out =
                            fd.obank().get(op).and_then(|o| o.get_out()) == Some(vn);
                        let is_read = !is_out;
                        let inslot = if is_read {
                            fd.obank().get(op).map(|o| o.get_slot(vn)).unwrap_or(-1)
                        } else {
                            -1
                        };
                        if self.push_partial_symbol_ir(
                            fd,
                            arch,
                            &name,
                            std::rc::Rc::clone(st),
                            symoff as int8,
                            asize,
                            vn,
                            op,
                            inslot,
                            is_read,
                        ) {
                            return;
                        }
                    }
                }
                if let Some(whole) = sym_type.as_ref().filter(|ty| ty.get_size() == v.get_size()) {
                    if self.overlapped_object(fd, arch, vn) {
                        self.push_volatile_view(whole, op);
                    }
                }
                self.push_atom(&Atom::with_op_vn(
                    name,
                    TagType::VarToken,
                    crate::printlanguage::SyntaxHighlight::var_color,
                    op_key(op),
                    vn_key(vn),
                ));
                return;
            }
        }
        // No bound name: fall to the register / unnamed-location naming, which is
        // the faithful `pushUnnamedLocation` tail (printc.cc:1957-1974).
        //
        // (kuna) C++ `PrintC::pushSymbolDetail` renders EVERY member of a
        // HighVariable through `high->getSymbol()` — one shared name for the whole
        // variable.  A HighVariable that copy-shadow-merges a register/`unique`
        // scratch value with an addr-tied persistent GLOBAL — the `global =
        // COPY(reg)` store folded into the global's high, exactly as upstream's
        // variable-merge does (Ghidra's `goal_width` phi has all-register-EAX inputs
        // that every carry `hv=goal_width`) — therefore renders as the GLOBAL at
        // every member, never as the raw register.  kuna instead renders an unnamed
        // location from the *member's own* address, so a register/`unique` member of
        // such a mixed high would leak a stray `EAX` / `Unique<hex>`.  Mirror the C++
        // `getSymbol()` behavior: resolve the member to its high's canonical global
        // storage first — if any instance of this high lives at a real memory global
        // (a non-register `IPTR_PROCESSOR` address that renders `dat_<addr>`), render
        // THIS member from that global's (address,size) so the whole variable reads
        // one `dat_<addr>`.  A leaf that is itself a global, or whose high owns no
        // global member (an ordinary register/`unique` temp), is unaffected.
        let renders_as_global = |a: &kuna_base::address::Address, sz: int4| -> bool {
            match a.get_space() {
                Some(s) => {
                    arch.translate().get_register_name(s, a.get_offset(), sz).is_empty()
                        && kuna_global_naming(arch, s)
                }
                None => false,
            }
        };
        let mut loc = v.get_addr().clone();
        let mut size = v.get_size();
        let mut stack_pointer_storage = false;
        if let Some(h) = v.get_high() {
            if let Some(hv) = fd.high_bank().get(h) {
                for i in 0..hv.num_instances() {
                    let ivn = hv.get_instance(i);
                    if let Some(iv) = fd.vbank().get(ivn) {
                        if iv.is_spacebase() && iv.is_input() && iv.is_unaffected() {
                            loc = iv.get_addr().clone();
                            size = iv.get_size();
                            stack_pointer_storage = true;
                            break;
                        }
                    }
                }
            }
        }
        if !stack_pointer_storage && !renders_as_global(&loc, size) {
            if let Some(h) = v.get_high() {
                if let Some(hv) = fd.high_bank().get(h) {
                    for i in 0..hv.num_instances() {
                        let ivn = hv.get_instance(i);
                        if let Some(iv) = fd.vbank().get(ivn) {
                            if iv.is_addr_tied() && renders_as_global(iv.get_addr(), iv.get_size()) {
                                loc = iv.get_addr().clone();
                                size = iv.get_size();
                                break;
                            }
                        }
                    }
                }
            }
        }
        if !stack_pointer_storage && self.push_data_words(fd, arch, vn, op, &loc, size) {
            return;
        }
        if stack_pointer_storage && arch.tasking_c && crate::kuna_callerstack::copied_sp(fd, op) {
            if let Some(local) = &self.entry_stack {
                self.push_atom(&Atom::with_op_vn(
                    local.clone(), TagType::VarToken, crate::printlanguage::SyntaxHighlight::var_color,
                    op_key(op), vn_key(vn),
                ));
                return;
            }
        }
        let name = match if stack_pointer_storage {
            kuna_storage_location_name(&loc)
        } else {
            kuna_unnamed_location_name(fd, arch, &loc, size)
        } {
            Some(n) => n,
            None => return,
        };
        let register = stack_pointer_storage
            || loc.get_space().is_some_and(|s| !arch.translate().get_register_name(s, loc.get_offset(), size).is_empty());
        if register {
            self.unit_registers.record(&name, size, v.get_type(), self.rt_ctx.clone());
        }
        self.push_atom(&Atom::with_op_vn(
            name,
            TagType::VarToken,
            crate::printlanguage::SyntaxHighlight::special_color,
            op_key(op),
            vn_key(vn),
        ));
    }

    fn push_word_view(&mut self, view: &std::rc::Rc<crate::dtype::Datatype>, op: OpId) {
        self.push_op(&tokens::DEREFERENCE, Some(op_key(op)));
        self.push_op(&tokens::TYPECAST, Some(op_key(op)));
        self.push_atom(&Atom::syntax(
            declaration_text(view, "*", self.rt_ctx.clone()),
            TagType::TypeToken,
            crate::printlanguage::SyntaxHighlight::type_color,
        ));
    }

    /// (kuna) Is `vn` in a declared DATA object, and overlapped there by an
    /// access of another width ([`crate::kuna_worddata::overlapped`])?
    fn overlapped_object(&mut self, fd: &Funcdata, arch: &Architecture, vn: VarnodeId) -> bool {
        if self.out_lang != crate::kuna_lang::OutLang::C || !crate::kuna_wordc::applies(arch) {
            return false;
        }
        let data = arch.manage().get_default_data_space().map(|s| s.get_index());
        let Some(loc) = self.named_globals.storage_of(fd, data, vn) else { return false };
        fd.vbank().get(vn).is_some_and(|v| crate::kuna_worddata::overlapped(fd, arch, &loc, v.get_size()))
    }

    /// (kuna) Open `*(volatile T *)&` for the object or member of type `ty`
    /// pushed next. An array has no value to read, and is left as it is.
    fn push_volatile_view(&mut self, ty: &std::rc::Rc<crate::dtype::Datatype>, op: OpId) {
        use crate::kuna_typequal::{effective_qualifiers, qualified_type, VOLATILE};
        if ty.get_metatype() == crate::dtype::type_metatype::TYPE_ARRAY || effective_qualifiers(ty) & VOLATILE != 0 {
            return;
        }
        self.push_word_view(&qualified_type(std::rc::Rc::clone(ty), VOLATILE), op);
        self.push_op(&tokens::ADDRESSOF, Some(op_key(op)));
    }

    /// (kuna) A volatile access of a fixed EXT port or IO word, `ext_read(n)` or
    /// `ext_write(n, value)` ([`crate::kuna_extports`]).
    fn push_port_access(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId, display: uint4) -> bool {
        use crate::userop::userop_flags::{ANNOTATION_ASSIGNMENT, NO_OPERATOR};
        let Some(access) = fd.obank().get(op).filter(|_| self.out_lang == crate::kuna_lang::OutLang::C) else {
            return false;
        };
        let write = match display {
            ANNOTATION_ASSIGNMENT => true,
            NO_OPERATOR => false,
            _ => return false,
        };
        let Some(value) = (if write { access.get_in(2) } else { access.get_out() }) else { return false };
        let size = fd.vbank().get(value).map_or(0, |v| v.get_size());
        let Some(port) = access.get_in(1)
            .and_then(|v| fd.vbank().get(v))
            .filter(|v| v.is_annotation())
            .and_then(|v| crate::kuna_extports::fixed(fd, arch, v.get_addr(), size))
        else {
            return false;
        };
        let name = if write { port.outside.write } else { port.outside.read };
        self.unit_calls.record(fd, op, name);
        self.push_port_call(fd, op, name, (!write).then_some(value));
        if write {
            self.push_op(&tokens::COMMA, Some(op_key(op)));
        }
        self.push_atom(&Atom::with_op(
            port.text,
            TagType::Syntax,
            crate::printlanguage::SyntaxHighlight::const_color,
            op_key(op),
        ));
        if write {
            self.push_port_word(fd, arch, op, value, 2);
            self.push_vn_ir(fd, arch, value, op);
        }
        true
    }

    /// (kuna) A `LOAD` or, with a `value`, a `STORE` of a computed EXT port or IO word.
    fn push_computed_port(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId, value: Option<VarnodeId>) -> bool {
        if self.out_lang != crate::kuna_lang::OutLang::C {
            return false;
        }
        let Some((outside, port)) = crate::kuna_extports::computed(fd, arch, op) else { return false };
        let mods = self.context.mods();
        let name = if value.is_some() { outside.write_port } else { outside.read_port };
        self.unit_calls.record(fd, op, name);
        self.push_port_call(fd, op, name, fd.obank().get(op).and_then(|o| o.get_out()));
        if value.is_some() {
            self.push_op(&tokens::COMMA, Some(op_key(op)));
        }
        self.push_port_word(fd, arch, op, port, outside.number_size);
        if !self.push_post_increment(fd, arch, op, port, false) {
            self.push_vn_ir(fd, arch, port, op);
        }
        if let Some(value) = value {
            self.push_port_word(fd, arch, op, value, 2);
            self.push_store_value(fd, arch, value, op, mods);
        }
        true
    }

    /// (kuna) A `LOAD` or `STORE` of a CODE word, or the store of a pair of them
    /// ([`crate::kuna_codespace`]).
    fn push_code_access(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) -> bool {
        let Some(access) = crate::kuna_codespace::access(fd, op) else { return false };
        let mods = self.context.mods();
        let odd = self.code_pairs.iter().find(|&&(even, _)| even == op).map(|&(_, odd)| odd);
        let name = if odd.is_some() { crate::kuna_codespace::WRITE_PAIR } else { &access.name };
        self.unit_calls.record(fd, op, name);
        let input = |op: OpId| fd.obank().get(op).filter(|o| o.code() == OpCode::CPUI_STORE).and_then(|o| Some((op, o.get_in(2)?)));
        let values = std::iter::once(op).chain(odd).filter_map(input);
        self.push_port_call(fd, op, name, fd.obank().get(op).and_then(|o| o.get_out()));
        for _ in values.clone() {
            self.push_op(&tokens::COMMA, Some(op_key(op)));
        }
        self.push_port_word(fd, arch, op, access.at, 4);
        if !self.push_post_increment(fd, arch, op, access.at, false) {
            self.push_vn_ir(fd, arch, access.at, op);
        }
        for (store, value) in values {
            self.push_port_word(fd, arch, store, value, 4);
            self.push_store_value(fd, arch, value, store, mods);
        }
        true
    }

    /// The call `name(`, converted to the type of what it `read`s. The assignment to a
    /// signed variable converts by itself.
    fn push_port_call(&mut self, fd: &Funcdata, op: OpId, name: &str, read: Option<VarnodeId>) {
        use type_metatype::{TYPE_INT, TYPE_UINT, TYPE_UNKNOWN};
        let read = read.and_then(|v| fd.vbank().get(v));
        let assigned = read.is_some_and(|v| v.is_explicit());
        let ty = read.map(|v| std::rc::Rc::clone(v.get_type())).filter(|ty| match ty.get_metatype() {
            TYPE_UINT | TYPE_UNKNOWN => false,
            TYPE_INT => !assigned || ty.is_char_print() || ty.is_enum_type(),
            _ => true,
        });
        if let Some(ty) = ty {
            self.push_cast_open(&ty, op);
        }
        self.push_op(&tokens::FUNCTION_CALL, Some(op_key(op)));
        self.push_atom(&Atom::with_op(
            name,
            TagType::OpToken,
            crate::printlanguage::SyntaxHighlight::funcname_color,
            op_key(op),
        ));
    }

    /// The arguments of the port calls are integers, so a pointer needs a cast.
    fn push_port_word(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId, argument: VarnodeId, size: int4) {
        use type_metatype::{TYPE_INT, TYPE_UINT, TYPE_UNKNOWN};
        let integer = fd.vbank().get(argument)
            .is_none_or(|v| matches!(v.get_type().get_metatype(), TYPE_INT | TYPE_UINT | TYPE_UNKNOWN));
        if let Some(word) = arch.types().get_base(size, TYPE_UINT).ok().filter(|_| !integer) {
            self.push_cast_open(&word, op);
        }
    }

    /// (kuna) A labelled DATA word.
    fn push_labelled_word(&mut self, fd: &Funcdata, arch: &Architecture, vn: VarnodeId, op: OpId) -> bool {
        if !crate::kuna_wordc::applies(arch) {
            return false;
        }
        let data = arch.manage().get_default_data_space().map(|s| s.get_index());
        let Some(loc) = self.named_globals.storage_of(fd, data, vn) else { return false };
        let size = fd.vbank().get(vn).map_or(0, |v| v.get_size());
        if crate::kuna_worddata::label(fd, &loc).is_some() {
            return self.push_data_words(fd, arch, vn, op, &loc, size);
        }
        false
    }

    /// (kuna) `dat_<addr>`, `*(T *)&dat_<addr>` or `*(T *)0x<word>` for DATA
    /// words without a declared type ([`crate::kuna_worddata`]).
    fn push_data_words(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        vn: VarnodeId,
        op: OpId,
        loc: &kuna_base::address::Address,
        size: int4,
    ) -> bool {
        if self.out_lang != crate::kuna_lang::OutLang::C {
            return false;
        }
        let Some(access) = crate::p3_dataflow::kuna_storecopyeffects::read_value(fd, vn)
            .or_else(|| fd.vbank().get(vn))
            .and_then(|v| crate::kuna_worddata::access(fd, arch, loc, size, v.get_type()))
        else {
            return false;
        };
        self.push_data_access(fd, access, vn, op, loc);
        true
    }

    /// (kuna) The words that a `LOAD` or `STORE` through a constant address
    /// names, in its own memory. Address 0 is a word there like any other, so it
    /// must not reach the constant printer, which takes it for the null pointer.
    fn push_constant_data(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) -> bool {
        if self.out_lang != crate::kuna_lang::OutLang::C {
            return false;
        }
        let Some((ptr, loc, size, ty)) = crate::kuna_worddata::constant(fd, arch, op) else { return false };
        let declared = self.named_globals.containing(fd, arch, &loc, size, true);
        let Some(access) = crate::kuna_worddata::through_constant(fd, arch, &loc, size, &ty, declared) else {
            return false;
        };
        self.push_data_access(fd, access, ptr, op, &loc);
        true
    }

    fn push_data_access(
        &mut self,
        fd: &Funcdata,
        access: crate::kuna_worddata::Access,
        vn: VarnodeId,
        op: OpId,
        loc: &kuna_base::address::Address,
    ) {
        if let Some(view) = &access.view {
            self.push_word_view(view, op);
            if access.object.is_some() {
                self.push_op(&tokens::ADDRESSOF, Some(op_key(op)));
            }
        }
        let sign = access.sign.filter(|_| fd.obank().get(op).is_some_and(|o| !crate::kuna_worddata::assigns(fd, o, vn)));
        if let Some(sign) = &sign {
            self.push_cast_open(sign, op);
        }
        if let Some(ty) = access.object {
            self.named_globals.record_word(loc.get_space().expect("word storage").get_index(), loc.get_offset(), &access.base, ty);
        }
        self.push_atom(&Atom::with_op_vn(
            access.base,
            TagType::VarToken,
            crate::printlanguage::SyntaxHighlight::special_color,
            op_key(op),
            vn_key(vn),
        ));
        if let Some(sign) = &sign {
            self.push_cast_close(sign);
        }
    }

    /// C++ `PrintC::opPtrsub` (printc.cc:953).  `&ptr->field` / `ptr->field`
    /// (struct member) or `*ptr` / `ptr[0]` (array element), absorbing or emitting
    /// the dereference per the load/store value mods and the `&base[index]` flex.
    ///
    /// The SPACEBASE arm (a PTRSUB off a stack/global spacebase, requiring the
    /// Symbol/ScopeLocal surface) and the union arm are not on the pointer/array/
    /// struct corpus; they fall through to a functional render.
    /// STUB(W4 spacebase symbol) / STUB(W8 union).
    /// C++ `PrintC::pushTypePointerRel` (printc.hh:372-377): a PTRSUB acting
    /// relative to a `TypePointerRel` parent prints the `ADJ(...)` macro — a
    /// `function_call` op wrapping the `ADJ` token (rendered `funcname_color`).
    fn push_type_pointer_rel_ir(&mut self, op: OpId) {
        self.push_op(&tokens::FUNCTION_CALL, Some(op_key(op)));
        // The token is pushed as an *operator* token (C++ `optoken`), but with
        // funcname_color (matching the C++ Atom(typePointerRelToken,optoken,
        // funcname_color,op)).
        self.push_atom(&Atom::with_op(
            self.lang().kw_type_pointer_rel.to_string(),
            TagType::OpToken,
            crate::printlanguage::SyntaxHighlight::funcname_color,
            op_key(op),
        ));
    }

    /// The `symbol == 0` arm of C++ `PrintC::opPtrsub` (printc.cc:1096-1101): a
    /// spacebase `PTRSUB` whose offset no Symbol covers renders as the *storage*
    /// it names — `TypeSpacebase::getAddress(in1const, ptrsize, op->getAddr())`
    /// (type.cc:3542) pushed through `pushUnnamedLocation`, under the `&` the
    /// caller's value modifiers ask for.
    ///
    /// `sb_type` is the `TYPE_SPACEBASE` data-type `in0` points to.  A spacebase
    /// carrying no space (a hand-built fixture) is the one case with no storage to
    /// name; it keeps the functional render.
    fn push_spacebase_unnamed_ir(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        op: OpId,
        sb_type: &std::rc::Rc<crate::dtype::Datatype>,
        in1const: uintb,
        ptr_size: int4,
        valueon: bool,
    ) {
        let loc = spacebase_unnamed_address(arch, fd, op, sb_type, in1const, ptr_size);
        let constant_offset = fd.obank().get(op).and_then(|o| o.get_in(1))
            .and_then(|v| fd.vbank().get(v)).is_some_and(|v| v.is_constant());
        if !valueon && constant_offset && self.out_lang() == crate::kuna_lang::OutLang::C {
            let unnamed = |loc| crate::p6_variables::kuna_joinedparams::unnamed_start(fd, loc);
            let saved_return = self.entry_stack.as_ref().and_then(|local| {
                let words = crate::kuna_callerstack::saved_return(arch, fd, loc.as_ref()?)?;
                Some(crate::kuna_callerstack::above(local, words))
            });
            if let Some(address) = saved_return.or_else(|| loc.as_ref().and_then(|loc| {
                crate::kuna_callerstack::address(arch, fd, loc, ptr_size).or_else(|| unnamed(loc))
            })) {
                self.push_atom(&Atom::with_op(
                    address,
                    TagType::VarToken,
                    crate::printlanguage::SyntaxHighlight::special_color,
                    op_key(op),
                ));
                return;
            }
        }
        let name = loc.and_then(|loc| kuna_unnamed_location_name(fd, arch, &loc, ptr_size));
        let name = match name {
            Some(n) => n,
            None => {
                self.op_func_ir(fd, arch, op);
                return;
            }
        };
        if !valueon {
            // EMIT  &name  (printc.cc:1091)
            let tok = self.lang_token(&tokens::ADDRESSOF);
            self.push_op(tok, Some(op_key(op)));
        }
        self.push_atom(&Atom::with_op(
            name,
            TagType::VarToken,
            crate::printlanguage::SyntaxHighlight::special_color,
            op_key(op),
        ));
    }

    /// CFA references must retain their own call frame when the C is rebuilt.
    fn caller_stack_function(&self, fd: &Funcdata, arch: &Architecture) -> bool {
        if arch.archid != "x86:LE:64:default:gcc" && !crate::kuna_callerstack::is_aarch64(arch) {
            return false;
        }
        fd.obank().iter_alive().any(|op| {
            self.unnamed_address(fd, arch, op)
                .is_some_and(|(loc, size)| crate::kuna_callerstack::address(arch, fd, &loc, size).is_some())
        })
    }

    /// (kuna) Whether the C of a Carmel function uses the address of its saved return
    /// address, which needs the entry stack pointer.
    fn uses_saved_return(&self, fd: &Funcdata, arch: &Architecture) -> bool {
        self.out_lang() == crate::kuna_lang::OutLang::C
            && arch.remote_scope.is_none()
            && crate::kuna_wordc::applies(arch)
            && ((arch.tasking_c && Self::link_inputs(fd, arch).next().is_some())
                || fd.obank().iter_alive().any(|op| {
                    (arch.tasking_c && crate::kuna_callerstack::copied_sp(fd, op))
                        || self.unnamed_address(fd, arch, op)
                            .is_some_and(|(loc, _)| crate::kuna_callerstack::saved_return(arch, fd, &loc).is_some())
                }))
    }

    /// The storage and the pointer size of `op`, if it is a frame address that prints as
    /// an address and that no symbol names. One that only loads and stores go through
    /// prints as the object there.
    fn unnamed_address(&self, fd: &Funcdata, arch: &Architecture, op: OpId) -> Option<(Address, int4)> {
        let o = fd.obank().get(op).filter(|o| o.code() == OpCode::CPUI_PTRSUB)?;
        let in0 = o.get_in(0)?;
        let base = fd.vbank().get(in0)?;
        let offset = o.get_in(1).and_then(|v| fd.vbank().get(v)).filter(|v| v.is_constant())?;
        if offset.get_high().and_then(|h| self.emitted_high_symbol(fd, h)).is_some() {
            return None;
        }
        let output = o.get_out().and_then(|v| fd.vbank().get(v))?;
        if output.is_implied() && output.descend_iter().all(|useop| {
            fd.obank().get(useop).is_some_and(|u| {
                matches!(u.code(), OpCode::CPUI_LOAD | OpCode::CPUI_STORE)
                    && u.get_in(1) == o.get_out()
            })
        }) {
            return None;
        }
        let ptype = ptrsub_pointer_type(fd, in0, op)?;
        let ct = if ptype.is_formal_pointer_rel()
            && ptype.evaluate_thru_parent(offset.get_offset()) == Some(true)
        {
            ptype.get_rel_parent()
        } else {
            ptype.get_ptr_to()
        }?;
        let loc = spacebase_unnamed_address(arch, fd, op, &ct, offset.get_offset(), base.get_size())?;
        Some((loc, base.get_size()))
    }

    /// (kuna `globalref`) `&dat_<addr>`: the address of the global a constant
    /// pointer names, in place of the `(T *)0x<addr>` cast.
    fn push_global_ref_ir(&mut self, fd: &Funcdata, arch: &Architecture, addr: u64, op: OpId, vn: VarnodeId) {
        // (kuna `elemptr`) An array's name is already the address of its first
        // element, of exactly the pointer type the constant had.
        if !self.globalref.is_array(addr) {
            let tok = self.lang_token(&tokens::ADDRESSOF);
            self.push_op(tok, Some(op_key(op)));
        }
        self.push_atom(&Atom::with_op_vn(
            body_data_name(fd, arch, addr),
            TagType::VarToken,
            crate::printlanguage::SyntaxHighlight::special_color,
            op_key(op),
            vn_key(vn),
        ));
    }

    /// (kuna `globalref`) The plan of the last function printed: the globals it
    /// names by address and the unnamed data it reads directly.
    pub fn named_global_references(&self) -> &crate::kuna_namedglobals::References {
        &self.named_globals
    }

    pub fn globalref_plan(&self) -> &crate::kuna_globalref::Plan {
        &self.globalref
    }

    /// The helpers and user-defined operations the last function printed calls.
    pub fn unit_calls(&self) -> &crate::kuna_unitcalls::Calls {
        &self.unit_calls
    }

    /// (kuna) Record the type an address of the import `name` points to, when it
    /// is sized; every distinct one is kept.
    fn note_import_address(&mut self, name: &str, object: std::rc::Rc<crate::dtype::Datatype>) {
        if object.get_size() <= 0 {
            return;
        }
        let addresses = &mut self.import_data_names.entry(name.to_string()).or_default().addresses;
        if !addresses.iter().any(|seen| std::rc::Rc::ptr_eq(seen, &object)) {
            addresses.push(object);
        }
    }

    /// (kuna) `T name;` for each data import the last function printed names
    /// through its GOT slot, at every type it reads the import at. The body's
    /// casts were printed against those types, and a declaration at one of two
    /// could silently change what the other read computes, so a function that
    /// reads an import at two types declares both and leaves the header to
    /// report that they disagree, as it does for two functions.
    ///
    /// An address the function only takes is a candidate at each sized type it
    /// points to (a pointee of positive size), and counts only when no load
    /// names a type. Two sized pointees are two candidates, so they disagree
    /// the same way. An address whose pointee has no positive size, a
    /// `void *` parameter, is no candidate: the body still prints `&name`, and
    /// an import with no candidate stays undeclared, so the unit does not
    /// compile until its use is typed, instead of compiling at a guess.
    ///
    /// Names that are no C identifier are left out. A name that `macros`
    /// returns is a macro of the recompile prelude, whose `extern T name;` the
    /// preprocessor would rewrite, so it is refused (`Err`), and the function
    /// with it.
    pub fn import_data_declarations(
        &self,
        rt: RealTypeCtx,
        macros: impl FnOnce() -> std::collections::BTreeSet<String>,
    ) -> Result<Vec<String>, String> {
        let names: Vec<_> =
            self.import_data_names.iter().filter(|(name, _)| crate::kuna_unitcalls::declarable(name)).collect();
        let prelude = if names.is_empty() { Default::default() } else { macros() };
        let mut declarations = std::collections::BTreeSet::new();
        for (name, types) in names {
            if prelude.contains(name.as_str()) {
                return Err(format!(
                    "data import `{name}` is also a macro of the recompile prelude, so its declaration \
                     cannot be emitted and every use of it would expand as the macro; the engine does not \
                     rename an import yet"
                ));
            }
            let named = if types.loads.is_empty() { types.addresses.as_slice() } else { types.loads.as_slice() };
            for ty in named {
                declarations.insert(format!("{};", declaration_text(ty, name, rt.clone())));
            }
        }
        Ok(declarations.into_iter().collect())
    }

    /// The registers the last function printed names as variables.
    /// (kuna `wintypes constants`) The `#define` of each SDK name the last
    /// function printed for a constant (`#define FALSE 0`), and (kuna `kernlog`)
    /// of each log-level macro it printed.
    pub fn unit_constants(&self) -> impl Iterator<Item = String> + '_ {
        self.unit_constants.iter().map(|(name, value)| format!("#define {name} {value}"))
    }

    pub fn unit_registers(&self) -> &crate::kuna_unitregisters::Registers {
        &self.unit_registers
    }

    fn push_member_base_ir(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        base: VarnodeId,
        op: OpId,
        mods: uint4,
        pointer: &std::rc::Rc<crate::dtype::Datatype>,
    ) {
        let cast = !self.options.nocasts
            && crate::p9_emit::kuna_memberbase::needs_cast(fd, base, pointer);
        if cast {
            if self.out_lang == crate::kuna_lang::OutLang::Go {
                self.push_go_conversion(pointer, &fd.vn_type_read_facing(base, op), op);
            } else {
                self.push_cast_open(pointer, op);
            }
        }
        self.push_vn_ir_m(fd, arch, base, op, mods);
        if cast {
            self.push_cast_close(pointer);
        }
    }

    fn op_ptrsub_ir(&mut self, fd: &Funcdata, arch: &Architecture, op: OpId) {
        let in0 = match fd.obank().get(op).and_then(|o| o.get_in(0)) {
            Some(v) => v,
            None => return,
        };
        let in1const = fd
            .obank()
            .get(op)
            .and_then(|o| o.get_in(1))
            .and_then(|v| fd.vbank().get(v))
            .map(|v| v.get_offset())
            .unwrap_or(0);
        // ptype = in0->getHighTypeReadFacing(op)  (== get_type for the non-union corpus).
        let ptype = match ptrsub_pointer_type(fd, in0, op) {
            Some(t) => t,
            None => return,
        };
        if ptype.get_metatype() != crate::dtype::type_metatype::TYPE_PTR {
            // C++ throws; fall to the functional render so output stays parseable.
            self.op_func_ir(fd, arch, op);
            return;
        }
        // Relative-pointer parent resolution.
        let is_rel = ptype.is_formal_pointer_rel()
            && ptype.evaluate_thru_parent(in1const) == Some(true);
        let ct = if is_rel {
            ptype.get_rel_parent()
        } else {
            ptype.get_ptr_to()
        };
        let ct = match ct {
            Some(c) => c,
            None => return,
        };
        let ptr_size = fd.vbank().get(in0).map(|v| v.get_size()).unwrap_or(8);
        let m = self.context.mods()
            & !(modifiers::PRINT_LOAD_VALUE | modifiers::PRINT_STORE_VALUE);
        let mut valueon = (self.context.mods()
            & (modifiers::PRINT_LOAD_VALUE | modifiers::PRINT_STORE_VALUE))
            != 0;
        let flex = self.is_value_flexible_ir(fd, in0) || self.is_value_indirect_input(fd, in0);
        let word_size = ptype.get_word_size().unwrap_or(1);
        let metameta = ct.get_metatype();

        if metameta == crate::dtype::type_metatype::TYPE_STRUCT
            || metameta == crate::dtype::type_metatype::TYPE_UNION
        {
            // suboff = (int4)in1const  (+ relative offset).
            let mut suboff = in1const as int4 as int8;
            if is_rel {
                let addr_off = ptype.get_address_offset().unwrap_or(0) as int8;
                suboff = (((suboff + addr_off) as u64) & calc_mask(ptr_size)) as int8;
                if suboff == 0 {
                    // Special case where we do not print a field (printc.cc:988).
                    self.push_type_pointer_rel_ir(op);
                    let mm = if flex { m | modifiers::PRINT_LOAD_VALUE } else { m };
                    self.push_vn_ir_m(fd, arch, in0, op, mm);
                    return;
                }
            }
            let suboff_bytes = AddrSpace::address_to_byte_int(suboff, word_size);
            // (kuna `gostringargs`) Go strings have no fields; read them through
            // the equivalent header struct.
            if self.rt_ctx.go_string_types.is_some()
                && !is_rel
                && word_size == 1
                && self.push_go_string_member(
                    fd, arch, op, in0, &ct, suboff_bytes, valueon,
                    flex.then_some(m | modifiers::PRINT_LOAD_VALUE),
                )
            {
                return;
            }
            let (fieldname, fieldtype, fieldid) =
                if metameta == crate::dtype::type_metatype::TYPE_UNION {
                    // TYPE_UNION arm (printc.cc:1000-1014).  A non-zero offset is the
                    // C++ "PTRSUB accesses union with non-zero offset" throw.
                    if suboff_bytes != 0 {
                        // C++ throws; fall to the functional render so output stays
                        // parseable rather than aborting the whole function.
                        self.op_func_ir(fd, arch, op);
                        return;
                    }
                    // The cast plane (`ActionSetCasts::resolveUnion`) stored the
                    // resolution on this PTRSUB's write edge keyed on the
                    // pointer-to-union `ptype`; read it back here.
                    let res_field = fd
                        .get_union_field(&ptype, op, -1)
                        .map(|r| r.get_field_num())
                        .filter(|&n| n >= 0);
                    let field_num = match res_field {
                        Some(n) => n,
                        None => {
                            // C++ throws "PTRSUB for union that does not resolve
                            // to a field"; fall to the functional render.
                            self.op_func_ir(fd, arch, op);
                            return;
                        }
                    };
                    // fld = ((TypeUnion*)ct)->getField(resUnion->getFieldNum());
                    match ct.get_field(field_num) {
                        Some(f) => (f.name.clone(), Some(f.field_type.clone()), f.ident),
                        None => {
                            self.op_func_ir(fd, arch, op);
                            return;
                        }
                    }
                } else {
                    // TYPE_STRUCT arm (printc.cc:1015-1033).
                    // fld = ct->findTruncation(suboff,0,op,0,newoff)
                    let fld = ct.find_truncation(suboff_bytes, 0, op, 0).ok().flatten();
                    match fld {
                        Some((idx, _newoff)) => {
                            let f = ct.get_field(idx);
                            match f {
                                Some(f) => (f.name.clone(), Some(f.field_type.clone()), f.ident),
                                None => return,
                            }
                        }
                        None => {
                            if ct.get_size() as int8 <= suboff_bytes || suboff_bytes < 0 {
                                self.op_func_ir(fd, arch, op);
                                return;
                            }
                            if self.out_lang == crate::kuna_lang::OutLang::Go
                                && !valueon
                                && !ptype.is_formal_pointer_rel()
                                && word_size == 1
                                && self.push_go_record_prefix_address(fd, arch, op, &ct, suboff_bytes)
                            {
                                return;
                            }
                            // Default field name `field_0x<hex>`.
                            (format!("field_0x{suboff_bytes:x}"), None, suboff_bytes as int4)
                        }
                    }
                };
            let mut arrayvalue = false;
            // The '&' is dropped if the field is an array.
            if let Some(ft) = &fieldtype {
                if ft.get_metatype() == crate::dtype::type_metatype::TYPE_ARRAY {
                    arrayvalue = valueon; // If printing value, use [0]
                    valueon = true; // Don't print &
                }
            }
            let field_atom = Atom::field(
                fieldname,
                TagType::FieldToken,
                crate::printlanguage::SyntaxHighlight::no_color,
                // The Atom's ct marker is markup-only (the no-markup emitter
                // ignores it); the field name/offset carry the rendering.
                0,
                fieldid,
                op_key(op),
            );
            if !valueon {
                // Printing an ampersand.
                let tok = self.lang_token(&tokens::ADDRESSOF);
                self.push_op(tok, Some(op_key(op)));
                // `&` prints when the member operator is pushed. The field
                // token ends the argument before any enclosing calls close.
                if let (Some(c), PrintEmit::NoMarkup(emit)) = (&mut self.pointer_candidate, &mut self.emit) {
                    use crate::kuna_pointerargs::Emitted;
                    if matches!(c.emitted, Emitted::Name(id) if id == op)
                        && fieldtype.as_ref().is_some_and(|ty| ty.get_metatype() == crate::dtype::type_metatype::TYPE_UNION)
                    {
                        c.emitted = Emitted::UnionField(op, emit.output().len());
                        c.call.position = emit.position();
                    }
                }
                if flex {
                    // EMIT  &( ).name
                    self.push_op(&tokens::OBJECT_MEMBER, Some(op_key(op)));
                    if is_rel {
                        self.push_type_pointer_rel_ir(op);
                    }
                    self.push_vn_ir_m(fd, arch, in0, op, m | modifiers::PRINT_LOAD_VALUE);
                } else {
                    // EMIT  &( )->name
                    self.push_member_through_pointer(Some(op_key(op)));
                    if is_rel {
                        self.push_type_pointer_rel_ir(op);
                    }
                    self.push_member_base_ir(fd, arch, in0, op, m, &ptype);
                }
                self.push_atom(&field_atom);
            } else {
                if arrayvalue {
                    self.push_op(&tokens::SUBSCRIPT, Some(op_key(op)));
                }
                if flex {
                    // EMIT  ( ).name
                    self.push_op(&tokens::OBJECT_MEMBER, Some(op_key(op)));
                    if is_rel {
                        self.push_type_pointer_rel_ir(op);
                    }
                    self.push_vn_ir_m(fd, arch, in0, op, m | modifiers::PRINT_LOAD_VALUE);
                } else {
                    // EMIT  ( )->name
                    self.push_member_through_pointer(Some(op_key(op)));
                    if is_rel {
                        self.push_type_pointer_rel_ir(op);
                    }
                    self.push_member_base_ir(fd, arch, in0, op, m, &ptype);
                }
                self.push_atom(&field_atom);
                if arrayvalue {
                    self.push_constant_ir(0, 4, op);
                }
            }
        } else if metameta == crate::dtype::type_metatype::TYPE_ARRAY {
            // PTRSUB(*,0) drilling a pointer-to-array down to its element type.
            if !valueon {
                if flex {
                    // EMIT ( ) — absorb the dereference into in0.
                    if is_rel {
                        self.push_type_pointer_rel_ir(op);
                    }
                    self.push_vn_ir_m(fd, arch, in0, op, m | modifiers::PRINT_LOAD_VALUE);
                } else {
                    // EMIT *( )
                    self.push_op(&tokens::DEREFERENCE, Some(op_key(op)));
                    if is_rel {
                        self.push_type_pointer_rel_ir(op);
                    }
                    self.push_vn_ir_m(fd, arch, in0, op, m);
                }
            } else if flex {
                // EMIT ( )[0]
                self.push_op(&tokens::SUBSCRIPT, Some(op_key(op)));
                if is_rel {
                    self.push_type_pointer_rel_ir(op);
                }
                self.push_vn_ir_m(fd, arch, in0, op, m | modifiers::PRINT_LOAD_VALUE);
                self.push_constant_ir(0, 4, op);
            } else {
                // EMIT (* )[0]
                self.push_op(&tokens::SUBSCRIPT, Some(op_key(op)));
                self.push_op(&tokens::DEREFERENCE, Some(op_key(op)));
                if is_rel {
                    self.push_type_pointer_rel_ir(op);
                }
                self.push_vn_ir_m(fd, arch, in0, op, m);
                self.push_constant_ir(0, 4, op);
            }
        } else if metameta == crate::dtype::type_metatype::TYPE_SPACEBASE {
            // SPACEBASE arm (C++ `PrintC::opPtrsub`, printc.cc:1081-1121).  A
            // `PTRSUB(spacebase, off)` is a `&symbol` reference into a stack/global
            // frame.  `ActionNameVars::linkSpacebaseSymbol` decoded the reference
            // and parked the Symbol on the offset constant's HighVariable
            // (`Funcdata::link_symbol_reference` -> `kuna_name`/`symbol_offset`/
            // `kuna_symbol_type`), so this reads it back here.
            // The kuna stand-in: read the reference triple off in1's high.
            let in1 = fd.obank().get(op).and_then(|o| o.get_in(1));
            let (sym_name, sym_off, sym_type) = match in1.and_then(|v| fd.vbank().get(v)).and_then(|v| v.get_high()) {
                Some(high) => match self.emitted_high_symbol(fd, high) {
                    Some((name, off, ty)) => (Some(name), off, ty),
                    None => (None, -1, None),
                },
                None => (None, -1, None),
            };

            // C++ `opPtrsub` reaches a Symbol here whenever `linkSpacebaseSymbol`
            // attached one, and takes the `symbol == 0` arm otherwise.  In the kuna
            // model `link_symbol_reference` deliberately attaches ONLY a
            // defined-named Symbol (the mapped stack/global vars; an undefined-named
            // auto-local, or a frame whose spacebase could not be tracked to a
            // constant, is left unlinked — see `Funcdata::link_symbol_reference`),
            // so the symbol-less arm is reached far more often than upstream.  It is
            // the C++ `pushUnnamedLocation` leaf: the *storage* named by space and
            // offset (`Stack00000008`), never the functional `PTRSUB(<reg>, off)`
            // form — which is internal p-code leaking an undeclared operator and a
            // raw register name into the emitted C.
            let name = match &sym_name {
                Some(n) => n.clone(),
                None => {
                    self.push_spacebase_unnamed_ir(fd, arch, op, &ct, in1const, ptr_size, valueon);
                    return;
                }
            };

            let mut arrayvalue = false; // arrayvalue = false;
            if let Some(st) = &sym_type {
                // ct = symbol->getType(); (symbol != 0 always here)  (printc.cc:1086)
                let mt = st.get_metatype();
                if mt == crate::dtype::type_metatype::TYPE_ARRAY {
                    // The '&' is dropped if the output type is an array.
                    arrayvalue = valueon; // If printing value, use [0]
                    valueon = true; // If printing ptr, don't use &
                } else if mt == crate::dtype::type_metatype::TYPE_CODE {
                    valueon = true; // If printing ptr, don't use &
                }
            }

            // Readonly char-array string-literal coexistence (the kuna analog of
            // C++ `PrintC::pushConstant`'s TYPE_PTR -> `pushPtrCharConstant` arm,
            // printc.cc:1842-1880).  In upstream Ghidra a constant pointer to a
            // readonly char-printable object renders as the quoted literal even
            // when a data Symbol covers the address — the constant reaches
            // `pushConstant` and short-circuits to `pushPtrCharConstant` BEFORE any
            // symbol-name render.  kuna's analysis tier (StringLiteralPass /
            // ActionMapGlobals) instead promotes the same constant into a global
            // SPACEBASE `PTRSUB(spacebase, 0xADDR)` reference whose bound Symbol is
            // the planted `char[N]`, so the value arrives at THIS arm rather than
            // the `pushConstant` pointer arm — and the bare `pushSymbol` name
            // (`s_400915`) would SHADOW the literal.  To keep the data Symbol and
            // the literal coexisting (the Ghidra-observable behavior), route a
            // whole-symbol (`sym_off == 0`), pointer-value (`!arrayvalue`) reference
            // whose Symbol is a READONLY char-printable ARRAY through the same
            // `push_ptr_char_constant_ir` literal path the constant arm uses.
            // Guarded TIGHTLY (readonly + TYPE_ARRAY + char-printable element +
            // off==0 + printing-ptr) so every other symbol reference renders
            // EXACTLY as before — the XML datatest corpus never reaches this branch
            // with a readonly char-array spacebase symbol.
            if sym_off == 0 && !arrayvalue {
                if let Some(st) = &sym_type {
                    // (kuna `cfstrings`) A `__cfstring` entry reads as its string.
                    let cfstr = if valueon { None } else { cfstring_char(arch, in1const) };
                    if st.get_metatype() == crate::dtype::type_metatype::TYPE_ARRAY || cfstr.is_some() {
                        if let Some(elem) = cfstr.or_else(|| st.get_array_base()) {
                            if elem.is_char_print() {
                                let point = fd
                                    .obank()
                                    .get(op)
                                    .map(|o| o.get_addr().clone())
                                    .unwrap_or_default();
                                if self.push_ptr_char_constant_ir(
                                    fd,
                                    arch,
                                    in1const,
                                    ptr_size,
                                    &elem,
                                    &point,
                                    op,
                                    in1.unwrap_or_default(),
                                    None,
                                ) {
                                    return;
                                }
                            }
                        }
                    }
                }
            }

            if self.out_lang == crate::kuna_lang::OutLang::C {
                if let Some(address) = spacebase_unnamed_address(arch, fd, op, &ct, in1const, ptr_size) {
                    match ptrsub_value_access(fd, op, valueon && !arrayvalue) {
                        Some((value, write)) => {
                            self.named_globals.record_access(fd, arch, &address, value, write, !write, &name);
                        }
                        None => self.named_globals.record(fd, arch, &address, &name),
                    }
                }
            }

            // Saved virtual stack pointers address words through their byte view;
            // only a function with a recovered allocation has them.
            if fd.stack_alloc_on()
                && self.out_lang == crate::kuna_lang::OutLang::C
                && fd.obank().iter_alive().any(|id| fd.obank().get(id).is_some_and(|o|
                    o.code() == kuna_num::opcodes::OpCode::CPUI_CALLOTHER
                        && o.get_in(0).and_then(|v| fd.vbank().get(v)).is_some_and(|v| v.is_constant()
                            && v.get_offset() == crate::p3_dataflow::kuna_stackalloc::BUILTIN_STACK_ALLOC as u64)))
                && !valueon
                && sym_off <= 0
            {
                let byte_pointer = |p: &std::rc::Rc<crate::dtype::Datatype>| {
                    p.get_ptr_to().is_some_and(|t| {
                        t.get_size() == 1
                            && matches!(
                                t.get_metatype(),
                                crate::dtype::type_metatype::TYPE_INT
                                    | crate::dtype::type_metatype::TYPE_UINT
                                    | crate::dtype::type_metatype::TYPE_UNKNOWN
                            )
                    })
                };
                if let Some(out) = fd.obank().get(op).and_then(|o| o.get_out()) {
                    let mut pointer = Some(fd.vn_type_def_facing(out)).filter(byte_pointer);
                    if pointer.is_none() {
                        pointer = crate::printc::declared_variable_type(fd, out)
                            .filter(byte_pointer);
                    }
                    if pointer.is_none() {
                        pointer = fd
                            .vbank()
                            .get(out)
                            .into_iter()
                            .flat_map(|v| v.descend_iter())
                            .find_map(|user| {
                                let copy = fd.obank().get(user)?;
                                if copy.code() != OpCode::CPUI_COPY {
                                    return None;
                                }
                                crate::printc::declared_variable_type(
                                    fd,
                                    copy.get_out()?,
                                )
                                .filter(byte_pointer)
                            });
                    }
                    if let Some(pointer) = pointer {
                        self.push_cast_open(&pointer, op);
                    }
                }
            }
            if !valueon {
                // EMIT  &name  (printc.cc:1095)
                let tok = self.lang_token(&tokens::ADDRESSOF);
                self.push_op(tok, Some(op_key(op)));
            } else if arrayvalue {
                // EMIT  name  with a trailing subscript (printc.cc:1099)
                self.push_op(&tokens::SUBSCRIPT, Some(op_key(op)));
            }

            // int4 off = high->getSymbolOffset();  (printc.cc:1108)
            // off == 0 takes the bare `pushSymbol` arm; a `-1` `symboloffset` (the
            // whole-symbol cover the C++ `setSymbol` records for a size-matching
            // entry) is also a bare-name render, so `off <= 0` covers both.
            if sym_off <= 0 {
                if matches!(self.out_lang, crate::kuna_lang::OutLang::C | crate::kuna_lang::OutLang::Rust)
                    && sym_type.as_ref().is_some_and(|ty| ty.get_metatype() == crate::dtype::type_metatype::TYPE_CODE)
                {
                    if let Some(address) = spacebase_unnamed_address(arch, fd, op, &ct, in1const, ptr_size) {
                        let point = fd.obank().get(op).map(|o| o.get_addr().clone()).unwrap_or_default();
                        let prefix = if self.out_lang == crate::kuna_lang::OutLang::Rust {
                            crate::kuna_rustfuncptr::prefix(
                                fd, arch, &address, &point, &name, self.context.namespace_strategy(),
                            )
                        } else {
                            crate::kuna_funcptrnames::prefix(
                                fd, arch, &address, &point, &name, self.context.namespace_strategy(),
                            )
                        };
                        if let Some(prefix) = prefix {
                            for scope in prefix {
                                self.push_op(&tokens::SCOPE, None);
                                self.push_atom(&Atom::syntax(
                                    scope, TagType::Syntax, crate::printlanguage::SyntaxHighlight::global_color,
                                ));
                            }
                        }
                    }
                }
                // off == 0: pushSymbol(symbol, 0, op) — the bare name.
                let atom = match in1 {
                    Some(vn) => Atom::with_op_vn(
                        name.clone(),
                        TagType::VarToken,
                        crate::printlanguage::SyntaxHighlight::var_color,
                        op_key(op),
                        vn_key(vn),
                    ),
                    None => Atom::with_op(
                        name.clone(),
                        TagType::VarToken,
                        crate::printlanguage::SyntaxHighlight::var_color,
                        op_key(op),
                    ),
                };
                self.push_atom(&atom);
            } else {
                // off != 0: pushPartialSymbol(symbol, off, 0, 0, op, -1, false) —
                // `name.field` (printc.cc:1116).
                let st = sym_type.as_ref().map(std::rc::Rc::clone);
                let pushed = if let Some(st) = st {
                    self.push_partial_symbol_ir(
                        fd,
                        arch,
                        &name,
                        st,
                        sym_off as int8,
                        0,
                        in1.unwrap_or_default(),
                        op,
                        -1,
                        false,
                    )
                } else {
                    false
                };
                if !pushed {
                    // The partial walk produced no member token (a whole-symbol
                    // cover): render the bare name, matching `pushPartialSymbol`'s
                    // degenerate base case.
                    let atom = match in1 {
                        Some(vn) => Atom::with_op_vn(
                            name.clone(),
                            TagType::VarToken,
                            crate::printlanguage::SyntaxHighlight::var_color,
                            op_key(op),
                            vn_key(vn),
                        ),
                        None => Atom::with_op(
                            name.clone(),
                            TagType::VarToken,
                            crate::printlanguage::SyntaxHighlight::var_color,
                            op_key(op),
                        ),
                    };
                    self.push_atom(&atom);
                }
            }

            if arrayvalue {
                // The `[0]` subscript index.
                self.push_constant_ir(0, 4, op);
            }
        } else {
            // Union/other: functional fallback.
            self.op_func_ir(fd, arch, op);
        }
    }

    /// (kuna indirectargs) Is `vn` the ABI pointer input of a parameter printed
    /// as its value, so that `&name` stands for it and `name` for its target?
    pub(crate) fn is_value_indirect_input(&self, fd: &Funcdata, vn: VarnodeId) -> bool {
        self.out_lang == crate::kuna_lang::OutLang::C
            && fd.vbank().get(vn).is_some_and(|v| {
                v.is_input()
                    && v.get_high().is_some_and(|high| {
                        !self.indirect_input_aliases.contains(&high)
                            && self.emitted_high_symbol(fd, high).is_some()
                    })
            })
            && crate::kuna_indirectargs::is_indirect_input(fd, vn)
    }

    /// C++ `isValueFlexible(vn)` (printc.cc:919): the value `vn` is an implied
    /// PTRSUB/PTRADD result (possibly through a COPY) and so can absorb a
    /// dereference.
    fn is_value_flexible_ir(&self, fd: &Funcdata, vn: VarnodeId) -> bool {
        let v = match fd.vbank().get(vn) {
            Some(v) => v,
            None => return false,
        };
        if !(v.is_implied() && v.is_written()) {
            return false;
        }
        let def = match v.get_def() {
            Some(d) => d,
            None => return false,
        };
        let mut opc = fd.obank().get(def).map(|o| o.code()).unwrap_or(OpCode::CPUI_MAX);
        if opc == OpCode::CPUI_COPY {
            let invn = match fd.obank().get(def).and_then(|o| o.get_in(0)) {
                Some(v) => v,
                None => return false,
            };
            let iv = match fd.vbank().get(invn) {
                Some(v) => v,
                None => return false,
            };
            if !iv.is_implied() || !iv.is_written() {
                return false;
            }
            opc = iv
                .get_def()
                .and_then(|d| fd.obank().get(d).map(|o| o.code()))
                .unwrap_or(OpCode::CPUI_MAX);
        }
        opc == OpCode::CPUI_PTRSUB || opc == OpCode::CPUI_PTRADD
    }

    /// C++ `PrintC::push_integer` leaf for a constant (printc.cc:1360 region),
    /// reduced to [`resolve_integer_format`] + [`format_integer_token`].  No
    /// data-type display-format override (that is the type layer); the default
    /// `val<=10 -> dec` rule reproduces the oracle's `10` rendering.
    ///
    /// (kuna) The persistent integer-format force mods (`option integerformat
    /// dec`/`hex`, printlanguage.cc:705) are honored here so a bare IR constant
    /// follows the same forced-format rule the C++ `push_integer` reads from the
    /// modifier stack (printc.cc:1397-1404).  Without this the `integerformat
    /// dec` datatests (e.g. `divopt.xml`) rendered every divisor in hex.  When
    /// neither force is active the prior `mostNaturalBase` default is preserved.
    /// Render an enumeration constant — the enum arm of C++
    /// `PrintC::pushConstant` (printc.cc:1822/1830) which delegates to
    /// `PrintC::pushEnumConstant` (printc.cc:1735-1756).  `ct->getMatches`
    /// decomposes `val` into a list of flag-name tokens (logically ORed), an
    /// optional bitwise-complement (`~`), and an optional left-shift amount
    /// (the partial-enum `>> 0x20` rendering).  When no representation is
    /// possible (`matchname` empty) it falls back to the raw integer literal,
    /// honoring the enum's display format.
    ///
    /// The C++ RPN push order (printc.cc:1741-1755), transcribed faithfully:
    /// `shift_right` op (if shifted), then `bitwise_not` op (if complemented),
    /// then `matchname.size()-1` `enum_cat` (`|`) ops, then the flag-name atoms
    /// in forward order, then — when shifted — the shift-amount integer.  The
    /// direct-recursion engine emits in push order, so the op stack reads
    /// `(name0 | name1 | ...) >> shift` for a shifted-and-ORed representation.
    fn push_enum_constant_ir(&mut self, ct: &crate::dtype::Datatype, val: uintb, op: OpId, vn: VarnodeId) {
        // C++ `ct->getMatches(val, rep)` (printc.cc:1740).  Our `get_matches`
        // returns a Result (the Err is the non-enum invariant); the dispatch
        // only reaches here for an `is_enum_type()` data-type, so a `getMatches`
        // failure means a corrupt enum kind — fall back to the raw integer.
        let rep = match ct.get_matches(val) {
            Ok(rep) => rep,
            Err(_) => {
                self.push_constant_ir_fmt(val, ct.get_size(), op, ct.get_display_format());
                return;
            }
        };
        if !rep.match_name.is_empty() {
            // printc.cc:1742-1743 — `if (rep.shiftAmount != 0) pushOp(&shift_right,op);`
            if rep.shift_amount != 0 {
                self.push_op(&tokens::SHIFT_RIGHT, Some(op_key(op)));
            }
            // printc.cc:1744-1745 — `if (rep.complement) pushOp(&bitwise_not,op);`
            if rep.complement {
                let tok = self.lang_token(&tokens::BITWISE_NOT);
                self.push_op(tok, Some(op_key(op)));
            }
            // printc.cc:1746-1747 — `for(i=size-1;i>0;--i) pushOp(&enum_cat,op);`
            // one `|` op per gap between the matched names.
            for _ in 1..rep.match_name.len() {
                self.push_op(&tokens::ENUM_CAT, Some(op_key(op)));
            }
            // printc.cc:1748-1749 — the flag-name atoms in forward order.  The
            // C++ uses `Atom(name,tag,const_color,op,vn,val)` with `tag =
            // vartoken` (the tag pushVnExplicit threaded into pushConstant); for
            // a non-casetoken tag the 6-arg ctor stores the Varnode (not val).
            for name in &rep.match_name {
                self.push_atom(&Atom::with_value(
                    name.clone(),
                    TagType::VarToken,
                    crate::printlanguage::SyntaxHighlight::const_color,
                    op_key(op),
                    vn_key(vn),
                    val,
                ));
            }
            // The `>> 0x20` shift amount, rendered as a 4-byte unsigned literal,
            // no format (printc.cc:1750-1751).
            if rep.shift_amount != 0 {
                self.push_constant_ir_fmt(rep.shift_amount as uintb, 4, op, display_format::NONE);
            }
        } else {
            // printc.cc:1753-1754 — no named representation: the raw integer with
            // the enum's display format.
            self.push_constant_ir_fmt(val, ct.get_size(), op, ct.get_display_format());
        }
    }

    pub(crate) fn push_constant_ir(&mut self, val: uintb, sz: int4, op: OpId) {
        self.push_constant_ir_fmt(val, sz, op, display_format::NONE);
    }

    /// As [`push_constant_ir`](Self::push_constant_ir) but with the caller-resolved
    /// `displayFormat` override (C++ `push_integer`'s `displayFormat` argument,
    /// printc.cc:1360/1394).  A non-`NONE` `display_fmt_in` is the
    /// `vn->getHigh()->getSymbol()->getDisplayFormat()` value (the `force varnode`
    /// equate Symbol); it wins over the `val<=10`/`mostNaturalBase` default exactly
    /// as in [`resolve_integer_format`].
    fn push_constant_ir_fmt(&mut self, val: uintb, sz: int4, op: OpId, display_fmt_in: u32) {
        self.push_constant_ir_fmt_sign(val, sz, op, display_fmt_in, false);
    }

    /// As [`push_constant_ir_fmt`](Self::push_constant_ir_fmt) but threading the
    /// signedness the way C++ `PrintC::pushConstant` (printc.cc:1813) does: it
    /// switches on the constant's read-facing data-type metatype and calls
    /// `push_integer(..., sign, ...)` with `sign = (metatype == TYPE_INT)`
    /// (printc.cc:1832 vs. the `TYPE_UINT`/`TYPE_UNKNOWN` arms at 1824/1835 which
    /// pass `false`).  `push_integer` (printc.cc:1381-1391) then strips a set top
    /// bit into a leading `-` and the two\'s-complement magnitude, so a negative
    /// signed convert/equate constant renders `-512` / `-0xbb8` / `-0333` /
    /// `-0b...` rather than its full unsigned bit pattern.  `force_char` short-
    /// circuits the sign (printc.cc:1381), preserving the `L\'a\'` char convert.
    pub(crate) fn push_constant_ir_fmt_sign(
        &mut self,
        val: uintb,
        sz: int4,
        op: OpId,
        display_fmt_in: u32,
        sign: bool,
    ) {
        self.push_constant_ir_fmt_sign_flags(val, sz, op, display_fmt_in, sign, false, false, "");
    }

    /// As [`push_constant_ir_fmt_sign`](Self::push_constant_ir_fmt_sign) but
    /// threading the Varnode's `isUnsignedPrint()`/`isLongPrint()` flags, exactly
    /// as C++ `PrintC::push_integer` (printc.cc:1378-1379) reads them from the
    /// `vn` argument.  `force_unsigned` appends the `U` suffix and `force_sized`
    /// appends `size_suffix` (the `sizeSuffix` member, "LL"/"L", printc.cc:1430-
    /// 1433).  C++ clears `force_unsigned_token` when the value is printed signed
    /// (printc.cc:1387) — i.e. when `sign` is set and the format is not
    /// `force_char` — so this mirrors that gate before emitting the `U`.
    #[allow(clippy::too_many_arguments)]
    fn push_constant_ir_fmt_sign_flags(
        &mut self,
        val: uintb,
        sz: int4,
        op: OpId,
        display_fmt_in: u32,
        sign: bool,
        force_unsigned: bool,
        force_sized: bool,
        size_suffix: &str,
    ) {
        let tok = self.integer_token(val, sz, display_fmt_in, sign, force_unsigned, force_sized, size_suffix);
        self.push_atom(&Atom::with_op(
            tok,
            TagType::Syntax,
            crate::printlanguage::SyntaxHighlight::const_color,
            op_key(op),
        ));
    }

    /// The format, sign and suffixes the integer path of
    /// [`push_vn_explicit_ir`](Self::push_vn_explicit_ir) prints the constant `vn`
    /// with, whose read-facing type is `ct`.
    fn integer_literal(
        &self,
        fd: &Funcdata,
        arch: &Architecture,
        vn: VarnodeId,
        ct: &crate::dtype::Datatype,
    ) -> IntegerLiteral {
        let sym_fmt = fd.vn_high_display_format(vn);
        let display_fmt = if sym_fmt != display_format::NONE {
            sym_fmt
        } else {
            ct.get_display_format()
        };
        // C++ `pushConstant` (printc.cc:1817-1835) selects the `push_integer`
        // `sign` from the read-facing metatype: TYPE_INT -> signed
        // (printc.cc:1832), TYPE_UINT/TYPE_UNKNOWN -> unsigned (1824/1835).
        // The float/enum/char arms are dispatched before this path, so a plain
        // integer constant rendered here is signed exactly when its type is
        // TYPE_INT — which is what makes a negative `recv_signed(int4)` convert
        // constant print `-512` instead of its unsigned bit pattern.
        // (kuna) An index into an absolute location is an unsigned byte offset:
        // `0x8040` names that address, while `-0x7fc0` (the same two's
        // complement bits) is a different address in host-width arithmetic.
        let sign = ct.get_metatype() == crate::dtype::type_metatype::TYPE_INT
            && !self.context.is_set(modifiers::ABSOLUTE_INDEX);
        // C++ `push_integer` (printc.cc:1378-1379) reads the explicit-print
        // flags off the Varnode: `isUnsignedPrint()` -> a `U` suffix,
        // `isLongPrint()` -> the `sizeSuffix` ("LL"/"L").  These are set by
        // `CastStrategy::markExplicitUnsigned`/`markExplicitLongSize` during
        // ActionSetCasts; without threading them here the `(val & 1U)` /
        // `<long>L` literals lose their suffix.
        // (kuna outlang) The `U`/`L`/`LL` suffixes are C's way of pinning a
        // literal's type in an expression. A language that infers the literal
        // type has no spelling for them, and inventing one (Rust `u32`) would
        // assert a width this site does not know. Suppressed, not translated.
        let (force_unsigned, force_sized) = if self.lang().caps.integer_suffixes {
            fd.vbank()
                .get(vn)
                .map(|v| (v.is_unsigned_print(), v.is_long_print()))
                .unwrap_or((false, false))
        } else {
            (false, false)
        };
        let force_sized = force_sized
            || self.lang().caps.integer_suffixes
                && fd.vbank().get(vn).is_some_and(|v| {
                    let (negated, magnitude, format) = resolve_integer_format(
                        v.get_offset(),
                        v.get_size(),
                        sign,
                        display_fmt,
                        self.context.is_set(modifiers::FORCE_HEX),
                        self.context.is_set(modifiers::FORCE_DEC),
                    );
                    v.get_size() > 4 && negation_needs_long_suffix(negated, magnitude, format)
                });
        // C++ `sizeSuffix` (printc.cc:2412-2415): "LL" when long and int are
        // the same width, otherwise "L".
        let size_suffix = if force_sized {
            if arch.types().get_size_of_long() == arch.types().get_size_of_int() {
                "LL"
            } else {
                "L"
            }
        } else {
            ""
        };
        IntegerLiteral { display_fmt, sign, force_unsigned, force_sized, size_suffix }
    }

    /// (kuna `castternary`) The token the constant `vn` prints as where `op`
    /// reads it, when it takes the integer path of
    /// [`push_vn_explicit_ir`](Self::push_vn_explicit_ir).
    pub(super) fn integer_constant_token(
        &self,
        fd: &Funcdata,
        arch: &Architecture,
        vn: VarnodeId,
        op: OpId,
    ) -> Option<String> {
        use crate::dtype::type_metatype::{TYPE_INT, TYPE_UINT};
        let v = fd.vbank().get(vn)?;
        if !v.is_constant() || v.is_annotation() {
            return None;
        }
        let ct = fd.vn_type_read_facing(vn, op);
        if ct.is_enum_type() || ct.is_char_print() || !matches!(ct.get_metatype(), TYPE_INT | TYPE_UINT) {
            return None;
        }
        let lit = self.integer_literal(fd, arch, vn, &ct);
        Some(self.integer_token(
            v.get_offset(),
            v.get_size(),
            lit.display_fmt,
            lit.sign,
            lit.force_unsigned,
            lit.force_sized,
            lit.size_suffix,
        ))
    }

    /// The token [`push_constant_ir_fmt_sign_flags`](Self::push_constant_ir_fmt_sign_flags)
    /// prints for an integer constant under the current modifiers.
    #[allow(clippy::too_many_arguments)]
    fn integer_token(
        &self,
        val: uintb,
        sz: int4,
        display_fmt_in: u32,
        sign: bool,
        force_unsigned: bool,
        force_sized: bool,
        size_suffix: &str,
    ) -> String {
        let force_dec = self.context.is_set(modifiers::FORCE_DEC);
        let force_hex = self.context.is_set(modifiers::FORCE_HEX);
        // C++ `push_integer` (printc.cc:1387): the `U` suffix is suppressed when
        // the constant is rendered as signed (sign && displayFormat != force_char).
        let signed_render = sign && display_fmt_in != display_format::FORCE_CHAR;
        let force_unsigned = force_unsigned && !signed_render;
        let (print_negsign, val, display_fmt) =
            resolve_integer_format(val, sz, sign, display_fmt_in, force_hex, force_dec);
        // C++ `push_integer` (printc.cc:1417) gates the wide-char `L` prefix on
        // `doEmitWideCharPrefix()` (always true for PrintC) AND `sz > 1`.  The
        // earlier port passed `false` here, dropping the `L` from a size>1
        // force_char constant (e.g. the convert `L'a'` equate on a size-4 char).
        // (kuna outlang) A language whose character type is not an integer of the
        // declared width cannot spell every FORCE_CHAR constant. Rust's `char` is
        // a 4-byte Unicode scalar with a validity invariant and has no `'\xff'`;
        // its byte literal `b'a'` covers the 1-byte printable cases and the rest
        // fall back to the integer, which is always exact.
        let display_fmt = if display_fmt == display_format::FORCE_CHAR
            && self.lang().forms.char_lit == crate::kuna_lang::CharForm::RustByte
            && !rust_byte_literal_spellable(val, sz)
        {
            if force_hex || !force_dec { display_format::FORCE_HEX } else { display_format::FORCE_DEC }
        } else {
            display_fmt
        };
        if display_fmt == display_format::FORCE_CHAR
            && self.lang().forms.char_lit == crate::kuna_lang::CharForm::GoRune
            && u32::try_from(val).ok().and_then(char::from_u32).is_some()
        {
            let mut text = if print_negsign { "-'".to_string() } else { "'".to_string() };
            crate::kuna_langgo::escape(&mut text, val as i32, '\'');
            text.push('\'');
            return text;
        }
        let display_fmt = if display_fmt == display_format::FORCE_CHAR
            && self.lang().forms.char_lit == crate::kuna_lang::CharForm::GoRune
        { display_format::FORCE_HEX } else { display_fmt };
        let tok = format_integer_token(
            print_negsign,
            val,
            display_fmt,
            sz,
            force_unsigned,
            force_sized,
            !(self.rt_ctx.ccarm && sz == 2), // a two-byte char is not wide here
            size_suffix,
        );
        if display_fmt == display_format::FORCE_CHAR
            && self.lang().forms.char_lit == crate::kuna_lang::CharForm::RustByte
        {
            format!("b{tok}")
        } else if print_negsign && self.rt_ctx.ccarm && self.out_lang == crate::kuna_lang::OutLang::C
            && matches!(display_fmt, display_format::FORCE_HEX | display_format::FORCE_DEC | display_format::FORCE_OCT)
        {
            super::kuna_wordhelpers::negative_literal(&tok, val, sz).unwrap_or(tok)
        } else {
            tok
        }
    }

    /// Render a constant whose data-type prints as a character — C++
    /// `PrintC::pushCharConstant` (printc.cc:1675).  Resolves the varnode-high's
    /// equate/display-format override exactly as C++ does, honors the
    /// `caresAboutCharRepresentation == false` base-CastStrategy short-circuit
    /// (printc.cc:1693-1698, which routes a non-`force_char` forced format back to
    /// the integer print), then emits the `'a'` literal through the shared
    /// FORCE_CHAR formatter ([`push_constant_ir_fmt_sign`], which reproduces the
    /// printc.cc:1699-1723 size==1/`val>=0x80` and `printUnicode` arms).
    fn push_char_constant_ir(&mut self, fd: &Funcdata, ct: &crate::dtype::Datatype, val: uintb, op: OpId, vn: VarnodeId) {
        // C++ `bool isSigned = (ct->getMetatype() == TYPE_INT);` (printc.cc:1679).
        let is_signed = ct.get_metatype() == crate::dtype::type_metatype::TYPE_INT;
        // C++ resolves `displayFormat` from the varnode-high's equate Symbol /
        // type (printc.cc:1680-1692).  The equate short-circuit needs the W7
        // EquateSymbol graph (not yet ported — the equate path renders via the
        // integer arm's `force_char` route instead); here we read the Symbol /
        // read-facing display-format override that `vn_high_display_format`
        // already exposes (the same value C++ `sym->getDisplayFormat()` /
        // `high->getType()->getDisplayFormat()` produces for a non-equate high).
        let mut display_fmt = fd.vn_high_display_format(vn);
        if display_fmt == display_format::NONE {
            display_fmt = ct.get_display_format();
        }
        // printc.cc:1693-1698 — a forced format other than `force_char`, when the
        // CastStrategy does not care about the char representation (the base
        // `caresAboutCharRepresentation` returns false), prints as an integer.
        if display_fmt != display_format::NONE && display_fmt != display_format::FORCE_CHAR {
            self.push_constant_ir_fmt_sign(val, ct.get_size(), op, display_fmt, is_signed);
            return;
        }
        // The target's ordinary char fills a word. Avoid encoding a signed
        // word as a wide or multibyte host character.
        if self.rt_ctx.ccarm && ct.get_size() == 2 && display_fmt == display_format::NONE
            && !(0x20..=0x7e).contains(&val)
        {
            self.push_constant_ir_fmt_sign(val, 2, op, display_format::NONE, is_signed);
            return;
        }
        // (kuna) `'\xc8'` is -56 or 200 by the sign of the target's `char`, so a
        // `signed char` or `unsigned char` byte above 0x7f prints as a number, as
        // does a byte compared with one. Rust's `b'a'` is a `u8`, so a `signed
        // char` (`i8`) byte prints as a number there too.
        if ct.get_size() == 1 && display_fmt == display_format::NONE {
            let stated = if ct.is_core_type() { compared_byte_sign(fd, op, vn) } else { Some(is_signed) };
            let rust = self.lang().forms.char_lit == crate::kuna_lang::CharForm::RustByte;
            // Its `char` is a word, where `'\x80'` is positive.
            let stated = stated.or(self.rt_ctx.ccarm.then_some(is_signed));
            if let Some(sign) = stated.filter(|&sign| val >= 0x80 || (sign && rust)) {
                self.push_constant_ir_fmt_sign(val, 1, op, display_format::NONE, sign);
                return;
            }
        }
        // printc.cc:1699-1723: emit the `'a'` / `L'...'` / hex-escape literal.
        // `push_constant_ir_fmt_sign` -> `format_integer_token` reproduces the
        // size==1/`val>=0x80` ASCII guard and the `printUnicode`/`printCharHexEscape`
        // split under a FORCE_CHAR display-format.
        self.push_constant_ir_fmt_sign(val, ct.get_size(), op, display_format::FORCE_CHAR, is_signed);
    }

    /// Render a floating-point constant — the `TYPE_FLOAT` arm of C++
    /// `PrintC::pushConstant` (printc.cc:1859-1861) which delegates to
    /// `PrintC::push_float` (printc.cc:1448-1492).  Decodes the raw encoding `val`
    /// through `glb->translate->getFloatFormat(sz)`
    /// ([`FloatFormat::get_host_float`]/`extract_sign`/`print_decimal`) and emits
    /// the `INFINITY`/`NAN`/decimal token via [`format_float_token`].  When there
    /// is no `FloatFormat` for the size, the token is `FLOAT_UNKNOWN`.  (kuna) A
    /// finite 4-byte constant in C output takes an `f` suffix where `float` is
    /// 4 bytes, since an unsuffixed literal is a `double`.
    fn push_float_ir(&mut self, arch: &Architecture, val: uintb, sz: int4, op: OpId) {
        use kuna_num::float::floatclass;
        if self.push_float_literal_bits(arch, val, sz, op) {
            return;
        }
        let force_scinote = self.context.is_set(modifiers::FORCE_SCINOTE);
        if self.out_lang == crate::kuna_lang::OutLang::Go && matches!(sz, 4 | 8) {
            if let Some(format) = arch.translate().get_float_format(sz) {
                let (_, class) = format.get_host_float(val);
                if matches!(class, floatclass::infinity | floatclass::nan) || val == (1u64 << (sz * 8 - 1)) {
                    self.push_go_call(&format!("math.Float{}frombits", sz * 8), op);
                    self.push_atom(&Atom::syntax(format!("0x{val:x}"), TagType::Syntax, crate::printlanguage::SyntaxHighlight::const_color));
                    return;
                }
            }
        }
        let tok = match arch.translate().get_float_format(sz) {
            None => format_float_token(FloatClass::Unknown, false, "", force_scinote),
            Some(format) => {
                let (floatval, class) = format.get_host_float(val);
                let sign = format.extract_sign(val);
                match class {
                    floatclass::infinity => {
                        format_float_token(FloatClass::Infinity, sign, "", force_scinote)
                    }
                    floatclass::nan => {
                        format_float_token(FloatClass::Nan, sign, "", force_scinote)
                    }
                    // normalized / zero / denormalized all take the printDecimal
                    // path (C++ `push_float` else-branch).
                    _ => {
                        let decimal = format.print_decimal(floatval, force_scinote);
                        let mut token = format_float_token(FloatClass::Normal, sign, &decimal, force_scinote);
                        if self.out_lang == crate::kuna_lang::OutLang::C
                            && sz == 4 && arch.types().get_size_of_float() == 4
                        {
                            token.push('f');
                        }
                        token
                    }
                }
            }
        };
        self.push_atom(&Atom::with_op(
            tok,
            TagType::Syntax,
            crate::printlanguage::SyntaxHighlight::const_color,
            op_key(op),
        ));
    }

    /// Try to push a quoted string literal for a constant pointer to character
    /// data — C++ `PrintC::pushPtrCharConstant` (printc.cc:1767).  Resolves the
    /// constant pointer to a data-space address, requires the location to be
    /// readonly, then reads/escapes the string via [`Self::print_character_constant`].
    /// Returns `true` only when a literal token was pushed (so the caller can fall
    /// through to the integer print otherwise).
    fn push_ptr_char_constant_ir(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        val: uintb,
        ptr_size: int4,
        subct: &std::rc::Rc<crate::dtype::Datatype>,
        point: &Address,
        op: OpId,
        vn: VarnodeId,
        indexed: Option<Option<uintb>>,
    ) -> bool {
        if self.out_lang == crate::kuna_lang::OutLang::Go && subct.get_size() != 1 { return false; }
        if crate::kuna_kernlog::is_address_only(arch, fd, op, vn, val) { return false; }
        let spc = match arch.manage().get_default_data_space() {
            Some(s) => std::rc::Rc::clone(s),
            None => return false,
        };
        // `ptr_size` is the pointer-constant's width (C++ `ct->getSize()`).
        let mut full_encoding: uintb = 0;
        let stringaddr =
            match arch.resolve_constant(&spc, val, ptr_size, point, &mut full_encoding) {
                Ok(a) => a,
                Err(_) => return false,
            };
        if stringaddr.is_invalid() {
            return false;
        }
        // Check that the string location is readonly (the global-scope query).
        if !arch.is_global_read_only(&stringaddr, 1) {
            return false;
        }
        let mut s = String::new();
        let mut chars_emitted: int4 = 0;
        if !self.print_character_constant(arch, &mut s, &stringaddr, subct, &mut chars_emitted) {
            return false;
        }
        // (kuna `elemptr`) `indexed` is `Some(bound)` for the base of an access
        // indexed by a computed value, `bound` the largest index it can take when
        // something bounds it. The literal holds `chars_emitted` characters and
        // its NUL; an index that can reach past them -- or that nothing bounds --
        // reads bytes the literal does not have. A parser table whose bytes happen
        // to escape as text ends at its first zero byte, and the table does not.
        if let Some(bound) = indexed {
            if bound.is_none_or(|b| b > chars_emitted as uintb) {
                return false;
            }
        }
        // (kuna emptystrconst) A zero-character literal names no byte of the
        // image, so it is strictly less informative than the address it would
        // displace -- unless the bytes there really are string data, which is
        // what a genuine `""` looks like.  Read the neighbourhood and let the
        // sub-stage decide; an unreadable window is not evidence, so the
        // upstream literal stands.
        if chars_emitted == 0 {
            let mut window = [0u8; crate::kuna_emptystrconst::WINDOW];
            let readable = {
                let loader_rc = arch.translate().loader_rc();
                let mut loader = loader_rc.borrow_mut();
                loader.load_fill(&mut window, &stringaddr).is_ok()
            };
            if crate::kuna_emptystrconst::declines_literal(
                chars_emitted,
                if readable { Some(&window[..]) } else { None },
            ) {
                return false;
            }
        }
        if self.out_lang == crate::kuna_lang::OutLang::Go {
            let Ok(pointer) = arch.types().get_type_pointer(ptr_size, subct.clone(), 1) else { return false };
            if !self.push_go_string_pointer(&mut s, &pointer, op) { return false; }
        }
        if self.out_lang == crate::kuna_lang::OutLang::C
            && arch.cfstring_entries.contains(&stringaddr.get_offset())
        {
            s = crate::kuna_cfstr::wrap(&s, stringaddr.get_offset(), arch.cfstrings_annotate);
        }
        if let Some((name, value)) = crate::kuna_kernlog::definition(&s) {
            self.unit_constants.insert(name, value);
        }
        self.push_atom(&Atom::with_op_vn(
            s,
            TagType::VarToken,
            crate::printlanguage::SyntaxHighlight::const_color,
            op_key(op),
            vn_key(vn),
        ));
        true
    }

    /// Render readonly character data at `addr` as a quoted C string literal —
    /// C++ `PrintC::printCharacterConstant` (printc.cc:1602).  Reads the UTF-8
    /// string bytes through the `StringManager` (over the loadimage), emits the
    /// optional `L` wide prefix, then the escaped contents between quotes (with the
    /// truncation marker when the literal was clipped).  Returns `false` when no
    /// string data is available.
    fn print_character_constant(
        &self,
        arch: &Architecture,
        s: &mut String,
        addr: &Address,
        char_type: &std::rc::Rc<crate::dtype::Datatype>,
        chars_emitted: &mut int4,
    ) -> bool {
        use crate::stringmanage::StringManager;
        // Pull UTF-8 string data through the architecture's persistent
        // `stringManager` (C++ `glb->stringManager`).  Using the shared instance
        // (not a transient one) is what lets `getInternalString`-registered
        // strings — keyed on a constant-space hash address that is *not* in the
        // loadimage — resolve here: `getStringData` returns the cached bytes for a
        // hit and otherwise reads the loadimage exactly as before.
        let loader_rc = arch.translate().loader_rc();
        let mut is_trunc = false;
        let buffer: Vec<u8> = {
            let mut mgr = arch.string_manager.borrow_mut();
            let mut loader = loader_rc.borrow_mut();
            mgr.get_string_data(addr, char_type, &mut **loader, &mut is_trunc)
                .to_vec()
        };
        if buffer.is_empty() {
            return false;
        }
        // doEmitWideCharPrefix() (always true for PrintC) && size>1 && !opaque -> 'L'
        if self.out_lang != crate::kuna_lang::OutLang::Go && char_type.get_size() > 1 && !char_type.is_opaque_string() {
            s.push('L');
        }
        // (kuna kernlog) a kernel message's `\x01` + level prefix is its macro.
        let level = if self.out_lang == crate::kuna_lang::OutLang::C {
            crate::kuna_kernlog::level_macro(arch, addr, &buffer)
        } else {
            None
        };
        if let Some(level) = level {
            s.push_str(level);
            *chars_emitted += 2;
            if buffer.get(2).map_or(true, |&b| b == 0) {
                return true;
            }
            s.push(' ');
        }
        s.push('"');
        // escapeCharacterData(s, buffer, len, 1, glb->translate->isBigEndian()):
        // the buffer is already UTF-8 (charsize 1); walk codepoints and re-escape.
        let bigend = arch.translate().is_big_endian();
        let mut i: int4 = if level.is_some() { 2 } else { 0 };
        let count = buffer.len() as int4;
        while i < count {
            let mut skip: int4 = 1;
            let codepoint = StringManager::get_codepoint(&buffer[i as usize..], 1, bigend, &mut skip);
            if codepoint == 0 || codepoint == -1 {
                break;
            }
            match self.lang().forms.string_escape {
                crate::kuna_lang::StringEscape::CEscapes => print_unicode(s, codepoint),
                crate::kuna_lang::StringEscape::RustEscapes => print_unicode_rust(s, codepoint),
                crate::kuna_lang::StringEscape::GoEscapes => crate::kuna_langgo::escape(s, codepoint, '"'),
            }
            *chars_emitted += 1;
            i += skip;
        }
        if is_trunc {
            s.push_str("...\" /* TRUNCATED STRING LITERAL */");
        } else {
            s.push('"');
        }
        true
    }
}

/// The import a `LOAD` reads through when its pointer is a loader-marked
/// external-reference slot. The slot holds the import's address, so `*slot` is
/// the import itself. Resolved like `ActionDeindirect` resolves a call through
/// the same slot: `query_function` on the externref persist address. A pointer
/// held in a named local resolves only while another statement still reads that
/// local, so naming the import never leaves the local's assignment dead. Also
/// whether the loader marks the slot as a function import's.
fn import_slot_name(fd: &Funcdata, arch: &Architecture, mut vn: VarnodeId) -> Option<(String, bool)> {
    let mut named = None;
    while let Some(v) = fd.vbank().get(vn).filter(|v| v.is_written()) {
        if named.is_none() && !v.is_implied() {
            named = Some(vn);
        }
        let o = fd.obank().get(v.get_def()?)?;
        if o.code() != OpCode::CPUI_COPY {
            break;
        }
        vn = o.get_in(0)?;
    }
    let v = fd.vbank().get(vn)?;
    if !(v.is_persist() && v.is_external_ref()) {
        return None;
    }
    if named.is_some_and(|local| local != vn && !read_beyond_loads(fd, local, 4)) {
        return None;
    }
    let function = v
        .get_addr()
        .get_space()
        .is_some_and(|space| arch.function_import_slots.contains(&(space.get_index(), v.get_addr().get_offset())));
    fd.get_arch().query_function(v.get_addr()).map(|(name, _, _)| (name, function))
}

/// The import whose address `op` reads when `vn` is an import slot itself, not
/// a pointer through it, and whether the import is data: the loader fills the
/// slot with the import's address, so a read of the whole value it was loaded
/// with, before or after a call, is `&import` for a data object and `import`
/// for a function. An operator C does not apply to a pointer (a mask, a shift,
/// a multiply) keeps the slot name.
fn import_slot_address(fd: &Funcdata, arch: &Architecture, vn: VarnodeId, op: OpId) -> Option<(String, bool)> {
    if arch.data_import_slots.is_empty() && arch.function_import_slots.is_empty() {
        return None;
    }
    let v = fd.vbank().get(vn)?;
    let slot = v.get_addr();
    let space = slot.get_space()?;
    let key = (space.get_index(), slot.get_offset());
    let data = arch.data_import_slots.contains(&key);
    let reader = fd.obank().get(op)?;
    if !(v.is_persist() && (data || arch.function_import_slots.contains(&key)))
        || v.get_size() as u32 != space.get_addr_size()
        || reader.get_out() == Some(vn)
        || integer_only_operator(reader.code())
        || !holds_loaded_value(fd, vn, 8)
    {
        return None;
    }
    fd.get_arch().query_function(v.get_addr()).map(|(name, _, _)| (name, data))
}

/// An operator whose C spelling rejects a pointer operand.
fn integer_only_operator(code: OpCode) -> bool {
    matches!(
        code,
        OpCode::CPUI_INT_AND
            | OpCode::CPUI_INT_OR
            | OpCode::CPUI_INT_XOR
            | OpCode::CPUI_INT_NEGATE
            | OpCode::CPUI_INT_2COMP
            | OpCode::CPUI_INT_LEFT
            | OpCode::CPUI_INT_RIGHT
            | OpCode::CPUI_INT_SRIGHT
            | OpCode::CPUI_INT_MULT
            | OpCode::CPUI_INT_DIV
            | OpCode::CPUI_INT_SDIV
            | OpCode::CPUI_INT_REM
            | OpCode::CPUI_INT_SREM
    )
}

/// Is `vn` the slot's value at entry, carried only across calls (`INDIRECT`)
/// and joins (`MULTIEQUAL`), never a value the function stored into it?
fn holds_loaded_value(fd: &Funcdata, vn: VarnodeId, depth: u32) -> bool {
    let Some(v) = fd.vbank().get(vn) else { return false };
    let Some(def) = v.get_def().filter(|_| v.is_written()) else { return true };
    let Some(o) = fd.obank().get(def) else { return false };
    depth > 0
        && match o.code() {
            OpCode::CPUI_INDIRECT => o.get_in(0).is_some_and(|i| holds_loaded_value(fd, i, depth - 1)),
            OpCode::CPUI_MULTIEQUAL => {
                (0..o.num_input()).all(|k| o.get_in(k).is_some_and(|i| i == vn || holds_loaded_value(fd, i, depth - 1)))
            }
            _ => false,
        }
}

/// Does a printed op other than a `LOAD` through `vn` (directly or through
/// inline COPYs) read `vn`?
fn read_beyond_loads(fd: &Funcdata, vn: VarnodeId, depth: u32) -> bool {
    fd.vbank().get(vn).is_some_and(|v| {
        v.descend_iter().any(|d| {
            fd.obank().get(d).is_some_and(|o| {
                if o.not_printed() || (o.code() == OpCode::CPUI_LOAD && o.get_in(1) == Some(vn)) {
                    return false;
                }
                let inline_copy = o.code() == OpCode::CPUI_COPY
                    && o.get_out().and_then(|out| fd.vbank().get(out)).is_some_and(|out| out.is_implied());
                !inline_copy || depth == 0 || o.get_out().is_some_and(|out| read_beyond_loads(fd, out, depth - 1))
            })
        })
    })
}

/// A same-width scalar a byte-copy helper can copy into or out of without conversion.
fn storage_copy_scalar(ty: &crate::dtype::Datatype, size: int4) -> bool {
    ty.get_size() == size
        && matches!(ty.get_metatype(), type_metatype::TYPE_FLOAT | type_metatype::TYPE_INT
            | type_metatype::TYPE_UINT | type_metatype::TYPE_UNKNOWN | type_metatype::TYPE_PTR)
}

/// Identifiers a generated local suffix must not capture.
fn declaration_occupied_names(
    fd: &Funcdata,
    names: impl IntoIterator<Item = String>,
) -> Vec<String> {
    let mut names: Vec<String> = names.into_iter().collect();
    let name_style = fd.get_arch().kuna_name_style();
    names.extend((0..fd.num_calls()).filter_map(|index| {
        let call = fd.get_call_specs(index);
        if !call.get_name().is_empty() {
            Some(call.get_name().to_string())
        } else if !call.get_entry_address().is_invalid() {
            Some(call.fspec_printed_name(name_style))
        } else {
            // An unnamed CALLIND has no identifier to capture and its synthetic
            // call-spec address is deliberately invalid.
            None
        }
    }));
    names
}

/// Tells whether a symbol of the program, or data a caller states a name for,
/// has a name, so that a local declared with it would hide the global.
fn global_names_taken<'a>(fd: &Funcdata, arch: &'a Architecture) -> impl Fn(&str) -> bool + 'a {
    let globals = fd.get_arch().global_name_scope();
    move |name| {
        globals.as_ref().is_some_and(|globals| globals.has_symbol_name(name))
            || arch.stated_data_names.values().any(|stated| stated.name == name)
    }
}

/// Head op of an sblocks-arena basic block (when the structured node itself is
/// a Basic, not a Copy referencing bblocks).
fn sblocks_basic_head(fd: &Funcdata, bb: BlockId) -> Option<OpId> {
    use crate::block::BlockKind;
    match fd.sblocks_ref().block(bb).kind() {
        BlockKind::Basic(b) => b.op_head,
        _ => None,
    }
}

/// (kuna `loweredswitch`) The selector of the re-rolled switch `blk` and its
/// `char` type, when the selector is a one-byte character, or of no known type
/// and so read as the `char` its equality compares read it as.
fn lowered_char_selector(fd: &Funcdata, blk: BlockId) -> Option<(std::rc::Rc<crate::dtype::Datatype>, VarnodeId)> {
    let jt = fd.get_jump_table(fd.sblocks_ref().block(blk).switch_jt_index()? as int4);
    jt.kuna_lowered_var()?;
    let op = jt.get_indirect_op()?;
    let vn = fd.obank().get(op)?.get_in(0)?;
    let mut ct = fd.vn_type_read_facing(vn, op);
    if ct.get_metatype() == type_metatype::TYPE_UNKNOWN {
        ct = crate::p5_types::coreaction_infertypes::input_type_local(fd, op, 0);
    }
    (ct.get_size() == 1 && ct.is_char_print()).then_some((ct, vn))
}

/// Tail op of an sblocks-arena basic block.
/// (kuna `voidtailreturn`) The function's own trailing bare `return;`, when it is
/// safe to elide.
///
/// kuna (faithfully to Ghidra) always prints the final RETURN, so a void function
/// ends `... }\n  return;\n}`.  The C source it was compiled from has no `return`
/// there at all -- it falls off the end -- and pyjoern's CFG for the source
/// therefore has no node for it, while kuna's printed statement re-materialises
/// one: +1 node, +1..2 edges, and an `is_exitpoint` role flip that alone breaks
/// GED's isomorphism test.  It is also simply redundant C.
///
/// Returns the `OpId` to skip, or `None` when ANY of the four conditions fails:
///
/// 1. **The function returns void.**  A `return <value>;` is never redundant, and
///    a non-void function that falls off the end is a different (invalid) program.
/// 2. **The op is the tail of the LAST structured leaf**, reached by descending
///    only the containers that do not themselves print a construct (`Graph`, `Ls`).
///    Descending an `If`/`WhileDo`/`Switch` arm would elide a return that is
///    nested inside a printed construct, which is not the trailing statement.
/// 3. **That leaf is not an unstructured (goto) target.**  bash `rl_echo_signal_char`
///    prints `label_115e79:` immediately above its trailing `return;`; eliding the
///    statement would leave a label with no statement after it -- invalid C.
/// 4. **Exactly one structured leaf has that op as its tail.**  `returndup` and
///    `taildup` clone a shared epilogue by giving several structured leaves the
///    SAME RETURN `OpId`; suppressing by id would then also delete genuine
///    mid-body early returns.  Requiring a unique owner makes the elision
///    positional, not identity-based.
fn elidable_void_tail_return(fd: &Funcdata) -> Option<OpId> {
    use crate::block::BlockType;
    use crate::dtype::type_metatype;

    // (1) void return type.
    let out = fd.get_func_proto().get_output_type()?;
    if out.get_metatype() != type_metatype::TYPE_VOID {
        return None;
    }

    // (2) the last structured leaf, descending only non-printing containers.
    let mut cur = fd.sblocks_ref().root?;
    loop {
        match fd.sblocks_ref().block(cur).get_type() {
            BlockType::Graph | BlockType::Ls => {
                let list = fd.sblocks_ref().block(cur).get_list();
                cur = *list.last()?;
            }
            _ => break,
        }
    }
    if !matches!(fd.sblocks_ref().block(cur).get_type(), BlockType::Basic | BlockType::Copy) {
        return None;
    }
    // (3) not a goto target: a label would be left dangling.
    if fd.sblocks_ref().block(cur).is_unstructured_target() {
        return None;
    }
    let tail = structured_leaf_tail(fd, cur)?;
    let op = fd.obank().get(tail)?;
    if op.code() != OpCode::CPUI_RETURN || op.num_input() > 1 || op.not_printed() {
        return None;
    }
    // (kuna decodehalt) A decode-failure halt is a `RETURN` with one input, so it
    // matches the shape above -- but it is not the source's trailing fall-off, it
    // is the marker for flow kuna could not follow, and eliding it deletes the
    // only statement that says so.  Only the halt causes the rendering names are
    // kept; a `noreturn` halt keeps whatever `voidtailreturn` already did with it.
    if crate::kuna_decodehalt::halt_call_name(op.get_halt_type()).is_some() {
        return None;
    }

    // (4) exactly one structured leaf owns that op (returndup/taildup aliasing),
    // and (5) the function prints at least one OTHER statement.  A body whose only
    // statement is the return would come back completely empty -- not the source
    // shape this is chasing, and it leaves the ghidra markup document with no op to
    // cross-link to the `<ast>` (`kuna-ghidra` decompile_at_e2e pins exactly that:
    // "a bare `return;` still tags its statement/op").
    let mut owners = 0usize;
    let mut other_printed = false;
    let mut stack = vec![fd.sblocks_ref().root?];
    while let Some(b) = stack.pop() {
        let blk = fd.sblocks_ref().block(b);
        if matches!(blk.get_type(), BlockType::Basic | BlockType::Copy) {
            if structured_leaf_tail(fd, b) == Some(tail) {
                owners += 1;
                if owners > 1 {
                    return None;
                }
            }
            let mut cur = match blk.get_copy() {
                Some(u) => fd.bb_op_head(u),
                None => sblocks_basic_head(fd, b),
            };
            while let Some(inst) = cur {
                cur = fd.bb_op_next(inst);
                if inst == tail {
                    continue;
                }
                let Some(o) = fd.obank().get(inst) else { continue };
                if o.not_printed() || o.code() == OpCode::CPUI_BRANCH {
                    continue;
                }
                if let Some(out) = o.get_out() {
                    if fd.vbank().get(out).map(|v| v.is_implied()).unwrap_or(false) {
                        continue;
                    }
                }
                other_printed = true;
            }
        }
        stack.extend(blk.get_list().iter().copied());
    }
    if owners != 1 || !other_printed {
        return None;
    }
    Some(tail)
}

/// (kuna `voidtailreturn`) The last printed op of a structured LEAF, resolving a
/// `BlockCopy` mirror through to the bblocks basic block it stands for.
///
/// `emit_block_copy` emits its ops via `emit_basic_block_ops(.., under, true)`,
/// so a leaf's printed tail lives on the underlying bblocks block whenever the
/// sblocks node is a mirror -- which is the normal shape for the trailing block
/// of a structured function.  `sblocks_basic_tail` only knows the direct
/// `BlockKind::Basic` case and returns `None` for the mirror.
fn structured_leaf_tail(fd: &Funcdata, bb: BlockId) -> Option<OpId> {
    if let Some(under) = fd.sblocks_ref().block(bb).get_copy() {
        return fd.bb_op_tail(under);
    }
    sblocks_basic_tail(fd, bb)
}

fn sblocks_basic_tail(fd: &Funcdata, bb: BlockId) -> Option<OpId> {
    use crate::block::BlockKind;
    match fd.sblocks_ref().block(bb).kind() {
        BlockKind::Basic(b) => b.op_tail,
        _ => None,
    }
}

/// The `getIndex()` to feed `commsorter.setupBlockList` for an sblocks basic
/// node.  When the node is a `BlockCopy` mirror, use the underlying bblocks
/// block's index (the comment placement was keyed by the live basic block);
/// otherwise the node's own index.
fn sblocks_basic_block_index(fd: &Funcdata, bb: BlockId) -> int4 {
    if let Some(under) = fd.sblocks_ref().block(bb).get_copy() {
        fd.bblocks_ref().block(under).get_index()
    } else {
        fd.sblocks_ref().block(bb).get_index()
    }
}

/// Resolve the pointer type shared by address emission and frame discovery.
fn ptrsub_pointer_type(fd: &Funcdata, vn: VarnodeId, op: OpId) -> Option<std::rc::Rc<crate::dtype::Datatype>> {
    fd.vbank().get(vn)?;
    let ptype = fd.vn_type_read_facing(vn, op);
    Some(if ptrsub_resolves(&ptype) {
        ptype
    } else {
        high_pointer_type(fd, vn).filter(|t| ptrsub_resolves(t)).unwrap_or(ptype)
    })
}

/// Can `opPtrsub` name a member through a pointer of this type?
fn ptrsub_resolves(ptype: &crate::dtype::Datatype) -> bool {
    use crate::dtype::type_metatype;
    ptype.get_metatype() == type_metatype::TYPE_PTR
        && (ptype.is_formal_pointer_rel()
            || ptype.get_ptr_to().is_some_and(|ct| {
                matches!(
                    ct.get_metatype(),
                    type_metatype::TYPE_STRUCT
                        | type_metatype::TYPE_UNION
                        | type_metatype::TYPE_ARRAY
                        | type_metatype::TYPE_SPACEBASE
                )
            }))
}

/// The pointer type of the variable `vn` belongs to, which C++ `opPtrsub` reads
/// (`getHighTypeReadFacing`): a PTRSUB is inserted against the merged
/// variable's type, and one member of the variable may still carry a
/// narrower pointer (`unsigned int *` for a global also assigned a
/// `struct_N *`), which cannot name the member.
pub(super) fn high_pointer_type(fd: &Funcdata, vn: VarnodeId) -> Option<std::rc::Rc<crate::dtype::Datatype>> {
    let high = fd.vbank().get(vn)?.get_high()?;
    if let Some(t) = fd.high_bank().get(high).and_then(|h| h.kuna_symbol_type()) {
        return Some(std::rc::Rc::clone(t));
    }
    let rep = crate::kuna_declhightype::type_representative(fd, high)?;
    fd.vbank().get(rep).map(|v| std::rc::Rc::clone(v.get_type()))
}

/// (kuna) The declarator a Symbol-keyed collapse imposes on the surviving
/// declaration: the final type text, its post-name declarator suffix, the
/// `(base-type, count)` array adornment (`None` for a scalar), and the datatype
/// they spell.  Same shape as `rendered_local_decl`'s returns less the comment.
type DeclTypeOverride = (String, String, Option<(String, int4)>, Option<std::rc::Rc<crate::dtype::Datatype>>);

/// (kuna) The declaration *representative* Varnode of a local high: the addr-tied
/// (mapped, in-scope) storage member - the C++ symbol's `getFirstWholeMap()`
/// storage - else instance 0.  Shared by the type-name/comment path and the
/// array-declarator fallback (GH-9184) so both anchor on the same Varnode.
pub(crate) fn decl_rep_varnode(
    fd: &Funcdata,
    high: crate::context::HighVariableId,
) -> Option<crate::context::VarnodeId> {
    let h = fd.high_bank().get(high)?;
    (0..h.num_instances())
        .map(|i| h.get_instance(i))
        .find(|&vn| fd.vbank().get(vn).map(|v| v.is_addr_tied()).unwrap_or(false))
        .or_else(|| (0..h.num_instances()).map(|i| h.get_instance(i)).next())
}

/// (kuna) If `ct` is a `TYPE_ARRAY`, the `(base_type_name, count)` pair that
/// declares it `<base> name [count]` (C++ `emitVarDecl`'s array branch, where the
/// declared type is the *element* type and the count adorns the identifier).  The
/// base name is the element's [`type_name_for_decl`] halves, resolved with the
/// realtypes context - so an anonymous `undefined1 [N]` array (e.g. a 32-byte
/// oversize-unknown YMM FMA accumulator, GH-9184) declares its element type, not
/// the whole-array `undefined<N>` scalar.
fn array_decl_parts(
    ct: &std::rc::Rc<crate::dtype::Datatype>,
    rt: RealTypeCtx,
) -> Option<((String, String), int4)> {
    if ct.get_metatype() != crate::dtype::type_metatype::TYPE_ARRAY {
        return None;
    }
    let base = ct.get_array_base()?;
    let elsize = base.get_size().max(1);
    let count = ct.get_size() / elsize;
    Some((type_name_for_decl(&base, rt.clone()), count))
}

/// Build the declarator front/back text bracketing an identifier for `ct`.
///
/// Returns `(front, back)` such that `<front><name><back>` is the full
/// declaration of an object named `name` of type `ct` -- e.g. in C
///   * `int8`              -> `("int8", "")`             -> `int8 a`
///   * `twostruct *`       -> `("twostruct *", "")`      -> `twostruct *ptr`
///   * `int4 (*)[1]`       -> `("int4 (*", ")[1]")`      -> `int4 (*a)[1]`
///
/// The C body -- the transcription of `PrintC::pushTypeStart`/`pushTypeEnd`
/// (printc.cc:265/314) plus `buildTypeStack` (printc.cc:143) -- moved to
/// `CSpeller::declarator` (`p9_emit/kuna_langc.rs`) when the output-language seam
/// landed. A language whose types are pure prefixes returns an empty `back`.
pub(crate) fn declarator_parts(
    ct: &std::rc::Rc<crate::dtype::Datatype>,
    rt: RealTypeCtx,
) -> (String, String) {
    rt.speller().declarator(&rt, ct)
}

/// (kuna) The full type string for `ct` with no identifier, rendered exactly as
/// the decompiler would print it — e.g. `int`, `char *`, `undefined8`, `int [16]`
/// in C; `i32`, `*mut u8`, `u64`, `[i32; 16]` in Rust.
///
/// A public wrapper over [`declarator_parts`] for out-of-crate consumers (the
/// `kuna decompile-all --json` variable extractor → decbench's `type_match`
/// metric).  It resolves the live `realtypes` context off the architecture so the
/// spelling matches `print_c`'s body, and concatenates the declarator
/// `front`/`back` around an empty identifier (`<front><back>`).
///
/// The name is historical: it follows the ACTIVE output language, which is read
/// off the architecture's printer.  Callers reach it while the printer is in
/// place; a caller that reaches it mid-emission (with the printer loaned out by
/// `with_print`) sees the default C language, which is the safe fallback.
pub fn type_to_c_string(
    arch: &Architecture,
    ct: &std::rc::Rc<crate::dtype::Datatype>,
) -> String {
    let (front, back) = declarator_parts(ct, RealTypeCtx::from_arch(arch, arch.print().out_lang()));
    format!("{front}{back}")
}

/// (kuna) One local declaration the printer emitted: the HighVariable it
/// declares, the name the naming pass gave it, the name it was printed under
/// (suffixed when it collided with another identifier), its declarator with
/// the name taken out (`char [16]`, `S *`), and the datatype that declarator
/// spells when it spells one.
#[derive(Clone, Debug)]
pub struct DeclaredLocal {
    pub high: crate::context::HighVariableId,
    pub base: String,
    pub name: String,
    pub decl: String,
    pub ty: Option<std::rc::Rc<crate::dtype::Datatype>>,
}

// ===========================================================================
// (kuna) `doc_type_definitions` rendering helpers — the pure per-type body
// renderers behind the `docTypeDefinitions` port (see
// `PrintC::doc_type_definitions` for the emission shape + divergences).  All
// take an explicit `RealTypeCtx` and hand-built `Datatype`s so they unit-test
// without an `Architecture`.
// ===========================================================================

/// (kuna) Rewrite `name` into a valid C identifier: every character outside
/// `[A-Za-z0-9_]` becomes `_`, and a leading digit gains a `_` prefix.
/// Borrowed unchanged when already valid (the caller emits a
/// `/* renamed from "…" */` comment when it changed).
pub(crate) fn sanitize_type_name(name: &str) -> std::borrow::Cow<'_, str> {
    let ok_char = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let clean = !name.is_empty()
        && name.chars().all(ok_char)
        && !name.starts_with(|c: char| c.is_ascii_digit());
    if clean {
        return std::borrow::Cow::Borrowed(name);
    }
    let mut s = String::with_capacity(name.len() + 1);
    if name.starts_with(|c: char| c.is_ascii_digit()) {
        s.push('_');
    }
    for c in name.chars() {
        s.push(if ok_char(c) { c } else { '_' });
    }
    std::borrow::Cow::Owned(s)
}

/// The name declared in the type-definition block, shared by its uses.
pub(crate) fn c_type_definition_name(ct: &crate::dtype::Datatype) -> Option<std::borrow::Cow<'_, str>> {
    use crate::dtype::DatatypeKind;
    if ct.is_core_type() || ct.get_name().is_empty() || ct.has_stripped() {
        return None;
    }
    (ct.get_typedef().is_some()
        || matches!(&ct.kind, DatatypeKind::Struct { .. } | DatatypeKind::Union { .. })
        || ct.is_enum_type())
        .then(|| sanitize_type_name(ct.get_name()))
}

/// (kuna, GH-340) Make `raw` safe to interpolate into a `/* … */` comment.
///
/// The `/* renamed from "<raw>" */` note prints the type name a binary actually
/// carried, and that string is unvalidated binary data: a `*/` in it closes the
/// comment early and turns the rest of the line into code, and a newline splits
/// the comment across two lines. Both re-open, in a different construct, exactly
/// the hole [`sanitize_type_name`] was written to close — so the note escapes
/// what it quotes. Every ASCII control byte becomes a space and both comment
/// delimiters lose their second character to `_`; nothing else is touched, so a
/// name that could never break a comment prints verbatim.
fn comment_safe(raw: &str) -> std::borrow::Cow<'_, str> {
    let breaks = |w: &[u8]| matches!(w, [b'*', b'/'] | [b'/', b'*']);
    let bytes = raw.as_bytes();
    let clean = !bytes.iter().any(|b| b.is_ascii_control())
        && !bytes.windows(2).any(breaks);
    if clean {
        return std::borrow::Cow::Borrowed(raw);
    }
    let mut out = String::with_capacity(raw.len());
    for (i, c) in raw.char_indices() {
        if c.is_ascii_control() {
            out.push(' ');
        } else if i > 0 && breaks(&bytes[i - 1..i + 1]) {
            out.push('_');
        } else {
            out.push(c);
        }
    }
    std::borrow::Cow::Owned(out)
}

/// (kuna `globalref`) `T name` for a global of type `ct`, via the same
/// declarator builder a structure member uses.
pub fn declaration_text(ct: &std::rc::Rc<crate::dtype::Datatype>, name: &str, rt: RealTypeCtx) -> String {
    field_decl_text(ct, name, rt.clone())
}

/// (kuna `globalref`) The name the printer gives the global at `addr` in the
/// default data space that no symbol covers: the caller's, or its address's.
pub fn global_data_name(arch: &Architecture, addr: u64) -> String {
    match arch.stated_data_names.get(&addr) {
        Some(stated) => stated.name.clone(),
        None => {
            let space = arch.manage().get_default_data_space().map(|space| &**space);
            kuna_address_data_name(arch.kuna_name_style(), space, addr)
        }
    }
}

/// (kuna) The name the printer gives the data at byte `offset` of `space` that
/// no symbol covers. Outside the default data space it carries the space, since
/// another memory has data at the same offset ([`crate::kuna_dataspace`]).
pub fn data_name_in(arch: &Architecture, space: &kuna_base::space::AddrSpace, offset: u64) -> String {
    let manage = arch.manage();
    if manage.get_default_data_space().is_some_and(|data| data.get_index() == space.get_index()) {
        return global_data_name(arch, offset);
    }
    let style = arch.kuna_name_style();
    match crate::kuna_dataspace::qualifier(manage, space) {
        Some(name) if style != crate::database::KunaNameStyle::Ghidra => {
            format!("dat_{name}_{}", crate::kuna_dataspace::spell(space, offset))
        }
        _ => kuna_address_data_name(style, Some(space), offset),
    }
}

/// (kuna) `<type> <name>` as the exported C declares it; an empty `name` gives
/// the type alone, as a cast spells it.
pub fn declaration_of(arch: &Architecture, ct: &std::rc::Rc<crate::dtype::Datatype>, name: &str) -> String {
    declaration_text(ct, name, RealTypeCtx::from_arch(arch, arch.print().out_lang()))
}

/// (kuna) One member declaration `<front><name><back>` via the C-declarator
/// builder [`declarator_parts`] — the same front/name spacing rule the emit
/// loop uses (`a `*` front glues to the identifier with no space).
fn field_decl_text(
    ct: &std::rc::Rc<crate::dtype::Datatype>,
    name: &str,
    rt: RealTypeCtx,
) -> String {
    let (front, back) = declarator_parts(ct, rt.clone());
    let sep = if front.ends_with('*') || name.is_empty() { "" } else { " " };
    format!("{front}{sep}{name}{back}")
}

/// (kuna) The unsigned C integer spelling for a byte size (the empty-enum /
/// fallback scalar spelling; 8 covers any larger size best-effort).
fn unsigned_c_int_of_size(size: int4) -> &'static str {
    match size {
        1 => "unsigned char",
        2 => "unsigned short",
        4 => "unsigned int",
        _ => "unsigned long long",
    }
}

/// (kuna) Render ONE complete composite (struct/union) body definition —
/// `struct <name> { … };` — as a pure function of the data-type.
///
/// Struct field-offset gaps and trailing padding (vs `get_size()`) become
/// explicit `undefined1 _pad<hexoff>[N];` members.  Bitfields render
/// best-effort as `<type> <name> : <bits>;` with padding suppressed (their
/// byte coverage overlaps the gap computation).  Unions carry no padding.
/// Returns `""` for a non-composite kind.
pub(crate) fn compose_type_body(
    ct: &std::rc::Rc<crate::dtype::Datatype>,
    name: &str,
    rt: RealTypeCtx,
) -> String {
    use crate::dtype::DatatypeKind;
    let rt = rt.for_type_definition();
    let mut out = String::new();
    match &ct.kind {
        DatatypeKind::Struct { field, bitfield } => {
            if rt.ccarm {
                if let Some(text) = crate::kuna_wordc::structure(ct, name, &rt) {
                    return text;
                }
            }
            out.push_str(&format!("struct {name} {{\n"));
            let have_bits = !bitfield.is_empty();
            // Both lists are in memory order. A container can start before
            // an ordinary field even though the bits it holds come after it.
            let mut bits = bitfield.iter().enumerate().peekable();
            let mut emit_before = |out: &mut String, limit: i64| {
                while let Some((i, bf)) = bits.next_if(|(_, bf)| bf.bits().memory_range().start < limit) {
                    if i == 0 {
                        out.push_str("    /* bitfields (byte layout approximate; padding omitted) */\n");
                    }
                    let name = sanitize_type_name(&bf.name);
                    out.push_str(&format!(
                        "    {} : {};\n",
                        field_decl_text(&bf.field_type, &name, rt.clone()),
                        bf.num_bits
                    ));
                }
            };
            let mut cur: int4 = 0;
            for f in field {
                emit_before(&mut out, i64::from(f.offset) * 8);
                if !have_bits && f.offset > cur {
                    out.push_str(&format!(
                        "    undefined1 _pad{:x}[{}];\n",
                        cur,
                        f.offset - cur
                    ));
                }
                let fname = sanitize_type_name(&f.name);
                out.push_str(&format!(
                    "    {};\n",
                    field_decl_text(&f.field_type, &fname, rt.clone())
                ));
                cur = cur.max(f.offset + f.field_type.get_size());
            }
            emit_before(&mut out, i64::MAX);
            if !have_bits && ct.get_size() > cur {
                out.push_str(&format!(
                    "    undefined1 _pad{:x}[{}];\n",
                    cur,
                    ct.get_size() - cur
                ));
            }
            out.push_str(&format!("}}{};\n", crate::kuna_stacklayout::suffix(ct)));
        }
        DatatypeKind::Union { field } => {
            out.push_str(&format!("union {name} {{\n"));
            for f in field {
                let fname = sanitize_type_name(&f.name);
                out.push_str(&format!(
                    "    {};\n",
                    field_decl_text(&f.field_type, &fname, rt.clone())
                ));
            }
            out.push_str(&format!("}}{};\n", crate::kuna_stacklayout::suffix(ct)));
        }
        _ => {}
    }
    out
}

/// (kuna) Render ONE enum definition — `typedef enum <name> { A = <v>, … }
/// <name>;` — from the `TypeEnum` namemap.  A `TYPE_INT`-facing enum (the
/// decode-time `TYPE_ENUM_INT` form) prints signed decimal values
/// (sign-extended by the enum's byte size); the `TYPE_UINT` form prints hex.
/// An empty namemap falls back to a plain integer typedef (an empty `enum {}`
/// is not valid C).
pub(crate) fn compose_enum_body(ct: &std::rc::Rc<crate::dtype::Datatype>, name: &str) -> String {
    use crate::dtype::type_metatype;
    let Some(nmap) = ct.as_enum_namemap() else {
        return String::new();
    };
    let size = ct.get_size();
    if nmap.is_empty() {
        return format!(
            "typedef {} {name}; /* empty enum */\n",
            unsigned_c_int_of_size(size)
        );
    }
    let signed = ct.get_metatype() == type_metatype::TYPE_INT;
    let mut out = format!("typedef enum {name} {{\n");
    let n = nmap.len();
    for (i, (val, ename)) in nmap.iter().enumerate() {
        let ename = sanitize_type_name(ename);
        let vtxt = if signed && size > 0 && size <= 8 {
            format!("{}", kuna_base::address::sign_extend(*val as i64, size * 8 - 1))
        } else {
            format!("0x{val:x}")
        };
        let comma = if i + 1 < n { "," } else { "" };
        out.push_str(&format!("    {ename} = {vtxt}{comma}\n"));
    }
    out.push_str(&format!("}} {name};\n"));
    out
}

/// (kuna) Render ONE typedef — `typedef <declarator around name>;` — of the
/// typedef's immediate base type (`get_typedef()`), via the C-declarator
/// builder (so `typedef char *mystr;` and array typedefs lay out correctly).
pub(crate) fn compose_typedef_line(
    base: &std::rc::Rc<crate::dtype::Datatype>,
    name: &str,
    rt: RealTypeCtx,
) -> String {
    format!("typedef {};\n", field_decl_text(base, name, rt.for_type_definition()))
}

/// (kuna) The full `docTypeDefinitions` walk over an already
/// dependency-ordered type list (see
/// [`PrintC::doc_type_definitions`](PrintC::doc_type_definitions) for the
/// shape + divergence notes): pass 1 emits the struct/union forward-declaration
/// block, pass 2 the bodies (struct/union/enum/typedef) in dependency order.
/// Pure over the input slice for unit-testability.
pub(crate) fn render_type_definitions(
    deporder: &[std::rc::Rc<crate::dtype::Datatype>],
    rt: RealTypeCtx,
) -> String {
    use crate::dtype::{Datatype, DatatypeKind};
    use std::collections::HashSet;
    use std::rc::Rc;

    let is_composite = |ct: &Rc<Datatype>| {
        matches!(&ct.kind, DatatypeKind::Struct { .. } | DatatypeKind::Union { .. })
    };
    // Which sanitized composite tag names have a COMPLETE definition somewhere
    // (drives the `/* opaque */` annotation on forward-only names).
    let mut complete_names: HashSet<String> = HashSet::new();
    for ct in deporder {
        if is_composite(ct) && ct.get_typedef().is_none() && !ct.is_incomplete() {
            if let Some(name) = c_type_definition_name(ct) {
                complete_names.insert(name.into_owned());
            }
        }
    }

    let mut out = String::new();

    // -- Pass 1: the forward-declaration block (every struct/union tag). -----
    let mut fwd: HashSet<String> = HashSet::new();
    for ct in deporder {
        if !is_composite(ct) || ct.get_typedef().is_some() {
            continue;
        }
        let Some(name) = c_type_definition_name(ct) else { continue };
        let raw = ct.get_name();
        if !fwd.insert(name.to_string()) {
            continue; // one forward declaration per tag name
        }
        let kw = if matches!(&ct.kind, DatatypeKind::Union { .. }) { "union" } else { "struct" };
        if rt.spells_tag(ct) {
            // (kuna `libctypes`) The tag alone: a typedef of a name a libc
            // function also has would take the function's identifier.
            out.push_str(&format!("{kw} {name};"));
        } else {
            out.push_str(&format!("typedef {kw} {name} {name};"));
        }
        if name != raw {
            out.push_str(&format!(" /* renamed from \"{}\" */", comment_safe(raw)));
        }
        if !complete_names.contains(name.as_ref()) {
            out.push_str(" /* opaque */");
        }
        out.push('\n');
    }
    if !fwd.is_empty() {
        out.push('\n');
    }

    // -- Pass 2: bodies in dependency order. ---------------------------------
    let mut defined: HashSet<String> = HashSet::new();
    for ct in deporder {
        let Some(name) = c_type_definition_name(ct) else { continue };
        let raw = ct.get_name();
        if let Some(base) = ct.get_typedef() {
            // A typedef (of anything, including a composite clone — checked
            // FIRST since the clone carries the base's kind).  The struct-tag
            // forward typedef already claims its own name, so a same-named
            // typedef-of-struct is exactly that declaration — skip as a dup.
            if fwd.contains(name.as_ref()) || !defined.insert(name.to_string()) {
                out.push_str(&format!("/* duplicate type name skipped: {name} */\n"));
                continue;
            }
            if name != raw {
                out.push_str(&format!("/* renamed from \"{}\" */\n", comment_safe(raw)));
            }
            out.push_str(&compose_typedef_line(base, &name, rt.clone()));
            out.push('\n');
        } else if is_composite(ct) {
            if ct.is_incomplete() {
                continue; // forward-declared only (`/* opaque */`)
            }
            if !defined.insert(name.to_string()) {
                out.push_str(&format!("/* duplicate type name skipped: {name} */\n"));
                continue;
            }
            if name != raw {
                out.push_str(&format!("/* renamed from \"{}\" */\n", comment_safe(raw)));
            }
            out.push_str(&compose_type_body(ct, &name, rt.clone()));
            out.push('\n');
        } else if ct.is_enum_type() {
            if fwd.contains(name.as_ref()) || !defined.insert(name.to_string()) {
                out.push_str(&format!("/* duplicate type name skipped: {name} */\n"));
                continue;
            }
            if name != raw {
                out.push_str(&format!("/* renamed from \"{}\" */\n", comment_safe(raw)));
            }
            out.push_str(&compose_enum_body(ct, &name));
            out.push('\n');
        }
    }
    out
}

/// The `(front, back)` type text to render around a declaration's name.
///
/// The C body moved to `CSpeller::type_name` (`p9_emit/kuna_langc.rs`) when the
/// output-language seam landed.
fn type_name_for_decl(
    t: &std::rc::Rc<crate::dtype::Datatype>,
    rt: RealTypeCtx,
) -> (String, String) {
    rt.speller().type_name(&rt, t)
}

/// (kuna) The per-document type-rendering context.
///
/// An alias for [`crate::kuna_langtypes::SpellCtx`], which is where it moved when
/// the output-language seam landed: it now also carries the output language, so
/// the free-function declarator family reaches its speller with no new threading.
pub(crate) type RealTypeCtx = crate::kuna_langtypes::SpellCtx;

impl RealTypeCtx {
    fn for_function(fd: &Funcdata, arch: &Architecture, lang: crate::kuna_lang::OutLang) -> Self {
        let mut context = Self::from_arch(arch, lang);
        if lang == crate::kuna_lang::OutLang::Go && arch.source_lang().is_go() {
            context.go_package = crate::kuna_gopackage::function_package(fd.get_name()).map(std::rc::Rc::from);
        }
        context
    }

    /// Resolve the context from the live architecture: the `realtypes`/`ctypes`
    /// gates and the target's decoded data organization.
    ///
    /// `lang` is passed rather than read off `arch` because the printer is loaned
    /// out of the architecture for the duration of emission (`with_print`), so
    /// the architecture's copy is a placeholder while this runs. The printer owns
    /// the selection.
    pub(crate) fn from_arch(arch: &Architecture, lang: crate::kuna_lang::OutLang) -> RealTypeCtx {
        RealTypeCtx {
            lang,
            enabled: arch.realtypes,
            ctypes: arch.ctypes,
            model: crate::kuna_ctypes::CDataModel::from_types(&*arch.types()),
            ccarm: crate::kuna_wordc::applies(arch),
            c_type_definition: false,
            go_package: None,
            go_pair_types: (lang == crate::kuna_lang::OutLang::Go
                && arch.analysis_godwarfsig).then(|| arch.types_rc()),
            tag_spelled: arch.types().kuna_tag_spelled(),
            go_string_types: (lang == crate::kuna_lang::OutLang::Go).then(|| arch.types_rc()),
        }
    }
}

/// (kuna perf) The named highs of one function grouped by name, each group in
/// the bank's own order and built on the first search, so a declaration's
/// search for a same-named sibling visits only that name's highs instead of
/// every high of the function.
struct SameNamed<'a> {
    fd: &'a Funcdata,
    by_name: std::cell::OnceCell<std::collections::HashMap<&'a str, Vec<crate::context::HighVariableId>>>,
}

impl<'a> SameNamed<'a> {
    fn new(fd: &'a Funcdata) -> Self {
        SameNamed { fd, by_name: std::cell::OnceCell::new() }
    }

    fn get(&self, name: &str) -> &[crate::context::HighVariableId] {
        let by_name = self.by_name.get_or_init(|| {
            let mut by_name: std::collections::HashMap<&'a str, Vec<crate::context::HighVariableId>> =
                std::collections::HashMap::new();
            for (id, h) in self.fd.high_bank().iter() {
                if let Some(name) = h.kuna_name() {
                    by_name.entry(name).or_default().push(id);
                }
            }
            by_name
        });
        by_name.get(name).map(Vec::as_slice).unwrap_or(&[])
    }
}

/// The highs `ids` names, in order (a [`SameNamed`] group).
fn same_named<'a>(
    fd: &'a Funcdata,
    ids: &'a [crate::context::HighVariableId],
) -> impl Iterator<Item = (crate::context::HighVariableId, &'a crate::variable::HighVariable)> + 'a {
    ids.iter().filter_map(move |&id| fd.high_bank().get(id).map(|h| (id, h)))
}

/// STUB A helper — the kuna stand-in for C++ `Symbol::getFirstWholeMap() != entry`
/// (printc.cc:2697): is there a *whole-symbol* sibling high (the proto-partial
/// ROOT) sharing `name` whose `kuna_symbol_offset == -1`?  A register-returned
/// struct's per-field pieces are all bound to the root's shared name; the root
/// keeps the `-1` whole-symbol-match offset and is the one entry that declares.
/// Per-function names are unique (the `vN` allocator), so the only sibling with a
/// shared name is the group's root, never an unrelated scalar.  `except` is the
/// piece itself (excluded so a lone whole high is not its own sibling).
fn high_name_has_whole_sibling(
    fd: &Funcdata,
    siblings: &[crate::context::HighVariableId],
    except: crate::context::HighVariableId,
    name: &str,
) -> bool {
    same_named(fd, siblings).any(|(id, h)| {
        id != except
            && h.kuna_symbol_offset() == -1
            && h.kuna_name() == Some(name)
    })
}

/// A global's high: a `&symbol` reference resolved through the global scope, or
/// one with persistent storage.  Never declared in the body, never an owner.
pub(crate) fn high_is_global(fd: &Funcdata, high: crate::context::HighVariableId) -> bool {
    fd.high_bank().get(high).is_some_and(|h| {
        h.kuna_global()
            || (0..h.num_instances())
                .any(|i| fd.vbank().get(h.get_instance(i)).is_some_and(|v| v.is_persist()))
    })
}

/// The same-named, non-global high in `except`'s VariableGroup that satisfies
/// `whole`: the declaration a skipped piece is printed through.
fn owner_in_group(
    fd: &Funcdata,
    siblings: &[crate::context::HighVariableId],
    except: crate::context::HighVariableId,
    name: &str,
    whole: impl Fn(&Funcdata, &crate::variable::HighVariable) -> bool,
) -> Option<crate::context::HighVariableId> {
    same_named(fd, siblings)
        .find(|(id, h)| {
            *id != except
                && h.kuna_name() == Some(name)
                && whole(fd, h)
                && fd.high_bank().is_same_group(*id, except)
                && !high_is_global(fd, *id)
        })
        .map(|(id, _)| id)
}

/// The non-global storage high that declares the Symbol an `&symbol` reference
/// high points at, among the same-named siblings the declaration walk skipped it
/// for.  A reference with no recorded local Symbol has no owner.
fn reference_owner(
    fd: &Funcdata,
    siblings: &[crate::context::HighVariableId],
    high: crate::context::HighVariableId,
    name: &str,
) -> Option<crate::context::HighVariableId> {
    let sym = fd.high_bank().get(high)?.kuna_ref_symbol()?;
    same_named(fd, siblings)
        .find(|(id, h)| {
            *id != high
                && h.kuna_name() == Some(name)
                && (0..h.num_instances())
                    .any(|i| fd.vbank().get(h.get_instance(i)).is_some_and(|v| !v.is_constant()))
                && !high_is_global(fd, *id)
                && (h.kuna_link_symbol() == Some(sym)
                    || decl_rep_varnode(fd, *id)
                        .and_then(|vn| fd.vbank().get(vn))
                        .and_then(|v| fd.get_scope_local()?.containing_symbol_for_storage(v.get_addr()))
                        .is_some_and(|(s, _)| s == sym))
        })
        .map(|(id, _)| id)
}

/// Does `h` cover a whole scalar Symbol: storage at offset 0 of exactly the
/// mapped type's size (the C++ `getFirstWholeMap()` entry)?
fn is_scalar_whole(fd: &Funcdata, h: &crate::variable::HighVariable) -> bool {
    let Some(sym_size) = h.kuna_symbol_type().map(|t| t.get_size()) else {
        return false;
    };
    h.kuna_symbol_offset() == 0
        && h.num_instances() > 0
        && fd
            .vbank()
            .get(h.get_instance(0))
            .is_some_and(|v| !v.is_constant() && v.get_size() == sym_size)
}

/// Does another HighVariable share `name` and represent the WHOLE scalar Symbol —
/// a non-constant storage rep at offset 0 whose size equals the mapped scalar symbol type's size
/// (the C++ `getFirstWholeMap()` entry that emits the single declaration)?  Used by
/// the decl walk to suppress the per-partial declarations of a tied scalar local
/// (LOSS-245: `int8 local` accessed as int4/int2 sub-fields) without affecting a
/// lone partial that has no whole cover.
fn high_name_has_scalar_whole_sibling(
    fd: &Funcdata,
    siblings: &[crate::context::HighVariableId],
    except: crate::context::HighVariableId,
    name: &str,
) -> bool {
    same_named(fd, siblings).any(|(id, h)| id != except && h.kuna_name() == Some(name) && is_scalar_whole(fd, h))
}

/// Whether `spc` should use the kuna angr-style `dat_<addr>` global naming (a
/// RAM/data space, not the stack).  (kuna) `kunaAngrNaming` gate, printc.cc:1961.
/// Where C declares each such name, it stands for a DATA address alone: the same
/// offset in another space is other storage.
fn kuna_global_naming(arch: &Architecture, spc: &std::rc::Rc<kuna_base::space::AddrSpace>) -> bool {
    use kuna_base::space::spacetype;
    matches!(spc.get_type(), spacetype::IPTR_PROCESSOR)
        && (!crate::kuna_wordc::applies(arch)
            || arch.manage().get_default_data_space().is_some_and(|data| data.get_index() == spc.get_index()))
}

/// (kuna) `kunaGlobalDataName(Address)` — `dat_<hex address>` in the units of `space`; ghidra-mode
/// (`name_style_ghidra`) prints the Ghidra GUI convention `DAT_%08x` instead
/// (what Java's `isDynamicSymbolName` recognizes as dynamic).
fn kuna_address_data_name(
    style: crate::database::KunaNameStyle,
    space: Option<&kuna_base::space::AddrSpace>,
    off: u64,
) -> String {
    if style == crate::database::KunaNameStyle::Ghidra {
        return format!("DAT_{off:08x}");
    }
    match space {
        Some(space) => format!("dat_{}", crate::kuna_dataspace::spell(space, off)),
        None => format!("dat_{off:x}"),
    }
}

/// The name of data no symbol covers at `loc`, in any processor space: a caller
/// states names in the default data space alone.
fn kuna_global_data_name(fd: &Funcdata, arch: &Architecture, loc: &kuna_base::address::Address) -> String {
    let index = |space: &std::rc::Rc<kuna_base::space::AddrSpace>| space.get_index();
    match loc.get_space() {
        Some(space) if Some(index(space)) != arch.manage().get_default_data_space().map(index) => {
            data_name_in(arch, space, loc.get_offset())
        }
        _ => body_data_name(fd, arch, loc.get_offset()),
    }
}

/// [`global_data_name`] as the body of `fd` spells it: a caller's name that a
/// parameter or a local of `fd` has too is qualified (`::name`), as a symbol's is.
fn body_data_name(fd: &Funcdata, arch: &Architecture, addr: u64) -> String {
    let name = global_data_name(arch, addr);
    let hidden = arch.stated_data_names.contains_key(&addr)
        && fd.get_scope_local().is_some_and(|scope| scope.local_name_used(&name));
    if hidden { format!("::{name}") } else { name }
}

/// The varnode a dereferenced `PTRSUB` reads (the `LOAD` output) or writes
/// (the `STORE` input), and whether it is written.
fn ptrsub_value_access(fd: &Funcdata, op: OpId, value: bool) -> Option<(VarnodeId, bool)> {
    let out = fd.obank().get(op)?.get_out().filter(|_| value)?;
    fd.vbank().get(out)?.descend_iter().find_map(|user| {
        let u = fd.obank().get(user)?;
        match u.code() {
            OpCode::CPUI_LOAD if u.get_in(1) == Some(out) => Some((u.get_out()?, false)),
            OpCode::CPUI_STORE if u.get_in(1) == Some(out) => Some((u.get_in(2)?, true)),
            _ => None,
        }
    })
}

/// (kuna `cfstrings`) The character type a `__cfstring` entry's seeded string is
/// read with, when `val` is the address of one.
fn cfstring_char(arch: &Architecture, val: uintb) -> Option<std::rc::Rc<crate::dtype::Datatype>> {
    if !arch.cfstring_entries.contains(&val) {
        return None;
    }
    arch.types().get_type_char(1).ok()
}

/// C++ `TypeSpacebase::getAddress` (type.cc:3542): the storage a
/// `PTRSUB(spacebase, in1const)` names.  A global spacebase (invalid localframe)
/// must be a full pointer encoding, which the C++ signals by suppressing the
/// size.
fn spacebase_unnamed_address(
    arch: &Architecture,
    fd: &Funcdata,
    op: OpId,
    sb_type: &std::rc::Rc<crate::dtype::Datatype>,
    in1const: uintb,
    ptr_size: int4,
) -> Option<kuna_base::address::Address> {
    let (spaceid, localframe) = sb_type.spacebase_parts()?;
    let spc = spaceid?;
    let sz = if localframe.is_invalid() { -1 } else { ptr_size };
    let point = fd.obank().get(op).map(|o| o.get_addr().clone()).unwrap_or_default();
    let mut full_encoding: uintb = 0;
    arch.resolve_constant(&spc, in1const, sz, &point, &mut full_encoding).ok()
}

/// C++ `PrintC::pushUnnamedLocation` (printc.cc:1957-1974) reduced to its name:
/// the register name covering `(loc, size)`, else the kuna angr-style
/// `dat_<addr>` for a data space, else the capitalized `Space<hex>` leaf.
///
/// Shared by the Varnode leaf (`push_symbol_detail_ir`'s tail) and the
/// symbol-less SPACEBASE arm of [`PrintC::op_ptrsub_ir`], which both need the
/// same "no Symbol covers this storage" identifier.  `None` only for an
/// address with no space.
fn kuna_unnamed_location_name(
    fd: &Funcdata,
    arch: &Architecture,
    loc: &kuna_base::address::Address,
    size: int4,
) -> Option<String> {
    let spc = loc.get_space()?;
    let regname = arch.translate().get_register_name(spc, loc.get_offset(), size);
    if !regname.is_empty() {
        return Some(regname);
    }
    if kuna_global_naming(arch, spc) {
        return Some(kuna_global_data_name(fd, arch, loc));
    }
    let mut s = String::new();
    let sn = spc.get_name();
    let mut chars = sn.chars();
    if let Some(c0) = chars.next() {
        s.extend(c0.to_uppercase());
        s.push_str(chars.as_str());
    }
    use std::fmt::Write;
    let _ = write!(s, "{:0width$x}", loc.get_offset(), width = (2 * spc.get_addr_size()) as usize);
    Some(s)
}

/// Spell an address as storage, without treating a covering register name as a
/// source-level identifier.
fn kuna_storage_location_name(loc: &kuna_base::address::Address) -> Option<String> {
    let spc = loc.get_space()?;
    let mut s = String::new();
    let sn = spc.get_name();
    let mut chars = sn.chars();
    if let Some(c0) = chars.next() {
        s.extend(c0.to_uppercase());
        s.push_str(chars.as_str());
    }
    use std::fmt::Write;
    let _ = write!(s, "{:0width$x}", loc.get_offset(), width = (2 * spc.get_addr_size()) as usize);
    Some(s)
}

/// A stable per-op key for the `Atom.op` / `ReversePolish.op` slot (the C++
/// `PcodeOp *`).  The driver only needs a non-null marker here; use the op's
/// slotmap index bits.  (Round-trips through `usize`; only identity matters.)
pub(crate) fn op_key(op: OpId) -> crate::printlanguage::IrKey {
    use slotmap::Key;
    op.data().as_ffi()
}

/// A stable per-varnode key for the `Atom` varnode slot (the C++ `Varnode *`).
pub(crate) fn vn_key(vn: VarnodeId) -> crate::printlanguage::IrKey {
    use slotmap::Key;
    vn.data().as_ffi()
}

/// (kuna) Invert [`op_key`]: reconstruct the `OpId` from the arena key an
/// [`Atom`]/[`ReversePolish`] carries and return the op's `get_time()` — the
/// markup `opref` (C++ `EmitMarkup` derefs the `PcodeOp *` for `getTime()`),
/// identical to the `<seqnum uniq>` `PcodeOp::encode` writes into the `<ast>`
/// (op.rs:589; `funcdata_encode.rs`).  `None` when the key is null or the op is
/// no longer live (defensive — the emitted `opref` set stays a subset of the
/// AST's op times).
fn resolve_op_ref(fd: &Funcdata, op_key: Option<crate::printlanguage::IrKey>) -> Option<uintb> {
    let key = op_key?;
    let op = OpId::from(slotmap::KeyData::from_ffi(key));
    Some(fd.obank().get(op)?.get_time() as uintb)
}

/// (kuna) Invert [`vn_key`]: reconstruct the `VarnodeId` and return its
/// `get_create_index()` — the markup `varref` (C++ `EmitMarkup` derefs the
/// `Varnode *` for `getCreateIndex()`), identical to the `<addr ref>`
/// `Varnode::encode` writes into the `<ast>` `<varnodes>` (varnode.rs:629;
/// `funcdata_encode.rs`).  `IPTR_IOP` annotation Varnodes are excluded exactly as
/// `encode_tree` filters them out of `<varnodes>` — a `varref` to one would
/// dangle.  `None` when null / not live / iop-space.
fn resolve_var_ref(fd: &Funcdata, vn_key: crate::printlanguage::IrKey) -> Option<uintb> {
    let vn = VarnodeId::from(slotmap::KeyData::from_ffi(vn_key));
    let v = fd.vbank().get(vn)?;
    if v.get_space().get_type() == kuna_base::space::spacetype::IPTR_IOP {
        return None;
    }
    Some(v.get_create_index() as uintb)
}

/// C++ `TypeOpFloatInt2Float::absorbZext` (typeop.cc:1874): if the
/// `FLOAT_INT2FLOAT` op's in0 is an implied, written Varnode whose defining op
/// is an `INT_ZEXT`, return that ZEXT op (its source is the real conversion
/// input — the cast's `(floatN)` absorbs the zero-extension).  Otherwise
/// `None`.
fn absorb_zext(fd: &Funcdata, op: OpId) -> Option<OpId> {
    let vn0 = fd.obank().get(op).and_then(|o| o.get_in(0))?;
    let v = fd.vbank().get(vn0)?;
    if v.is_written() && v.is_implied() {
        let zext = v.get_def()?;
        if fd.obank().get(zext).map(|o| o.code()) == Some(OpCode::CPUI_INT_ZEXT) {
            return Some(zext);
        }
    }
    None
}

/// How the integer path of `push_vn_explicit_ir` prints one constant.
struct IntegerLiteral {
    display_fmt: u32,
    sign: bool,
    force_unsigned: bool,
    force_sized: bool,
    size_suffix: &'static str,
}

impl IntegerLiteral {
    /// (kuna `castwiden`) Print the literal with the size suffix of an 8-byte
    /// integer, `UL` when `unsigned`: `-4UL` is the unsigned value of the bits
    /// `-4` spells, as `(unsigned long)-4` is.
    fn suffix_as_long(&mut self, arch: &Architecture, unsigned: bool) {
        let ll = arch.types().get_size_of_long() == arch.types().get_size_of_int();
        self.force_sized = true;
        self.size_suffix = match (unsigned, ll) {
            (false, false) => "L",
            (false, true) => "LL",
            (true, false) => "UL",
            (true, true) => "ULL",
        };
        if unsigned {
            self.force_unsigned = false;
        }
    }
}

/// C++ `castStrategy = data.getArch()->print->getCastStrategy()` (the
/// `CastStrategyC` the C printer holds).  Rebuilt here from the bound type
/// factory each time it is needed (the strategy is stateless apart from the
/// factory + `promoteSize = tlst->getSizeOfInt()`, so the rebuild is exact).
fn cast_strategy_for(arch: &Architecture) -> Option<CastStrategyC> {
    let tlst = arch.types_rc() as std::rc::Rc<dyn crate::dtype::TypeFactory>;
    let c = arch.call_target_type && arch.ctypes && arch.print().out_lang() == crate::kuna_lang::OutLang::C;
    Some(CastStrategyC::new(tlst).with_record_identity(c))
}

struct PointerView<'a> {
    pc: &'a PrintC,
    fd: &'a Funcdata,
}

impl crate::kuna_pointerargs::PrintedPointers for PointerView<'_> {
    fn spell(&self, ty: &std::rc::Rc<crate::dtype::Datatype>) -> String {
        let (front, back) = declarator_parts(ty, self.pc.rt_ctx.clone());
        front + &back
    }

    fn address(&self, high: crate::context::HighVariableId) -> Option<(String, String)> {
        use crate::dtype::type_metatype::{TYPE_ARRAY, TYPE_STRUCT, TYPE_UNION};
        let h = self.fd.high_bank().get(high)?;
        if h
            .kuna_symbol_type()
            .is_some_and(|t| matches!(t.get_metatype(), TYPE_ARRAY | TYPE_STRUCT)
                || t.get_metatype() == TYPE_UNION && !(self.fd.get_arch().tasking_c && t.get_name().starts_with("stack_views_")))
        {
            return None;
        }
        let (name, offset, _) = self.pc.emitted_high_symbol(self.fd, high)?;
        if offset > 0 {
            return None;
        }
        self.pc.pointer_decls.address(&name).map(|ty| (name, ty))
    }

    /// A local this function declares, at the type its declaration spells, or
    /// a whole symbol at its own type; never a part of a symbol. The caller
    /// keeps globals out of value sites.
    fn value(&self, vn: crate::context::VarnodeId) -> Option<(String, std::rc::Rc<crate::dtype::Datatype>)> {
        let v = self.fd.vbank().get(vn)?;
        let high = v.get_high()?;
        let (name, offset, symbol_type) = self.pc.emitted_high_symbol(self.fd, high)?;
        let declared = self.pc.declared_local_index.get(&high).and_then(|&i| self.pc.declared_locals.get(i));
        if let Some(local) = declared.filter(|local| local.name == name) {
            return Some((name, local.ty.clone().unwrap_or_else(|| v.get_type().clone())));
        }
        (offset == 0).then(|| (name, symbol_type.unwrap_or_else(|| v.get_type().clone())))
    }
}

/// (kuna `castimplied`) The printer's answers to what
/// [`crate::kuna_castimplied`] asks about how an op prints.
struct ImpliedView<'a> {
    pc: &'a PrintC,
    fd: &'a Funcdata,
    arch: &'a Architecture,
    strat: CastStrategyC,
}

impl crate::kuna_castimplied::PrintedForms for ImpliedView<'_> {
    fn spell(&self, ty: &std::rc::Rc<crate::dtype::Datatype>) -> String {
        let (front, back) = declarator_parts(ty, self.pc.rt_ctx.clone());
        front + &back
    }

    fn extension_is_cast(&self, op: OpId) -> bool {
        let Some((out, inn)) = self.pc.sext_zext_facing_types(self.fd, op) else {
            return false;
        };
        match self.fd.obank().get(op).map(|o| o.code()) {
            Some(OpCode::CPUI_INT_SEXT) => self.strat.is_sext_cast(&out, &inn),
            Some(OpCode::CPUI_INT_ZEXT) => self.strat.is_zext_cast(&out, &inn),
            _ => false,
        }
    }

    fn extension_hidden(&self, op: OpId, read_op: Option<OpId>) -> bool {
        self.pc.options.hide_exts
            && self.pc.is_extension_cast_implied(self.fd, &self.strat, op, read_op)
    }

    fn sign_dropped(&self, op: OpId) -> bool {
        self.pc.sign_plan.drop_cast(self.fd, op)
    }

    fn truncation_is_cast(&self, op: OpId) -> bool {
        !self.fd.obank().get(op).is_some_and(|o| o.does_special_printing())
            && self.pc.subpiece_cast_form(self.fd, self.arch, op).is_some()
    }

    fn high_name(&self, high: crate::context::HighVariableId) -> Option<String> {
        self.pc.emitted_high_name(self.fd, high)
    }

    fn planned_decl_type(
        &self,
        high: crate::context::HighVariableId,
    ) -> Option<std::rc::Rc<crate::dtype::Datatype>> {
        self.pc.sign_plan.decl_type(high).cloned()
    }

    fn is_statement(&self, op: OpId) -> bool {
        self.pc.stmt_op == Some(op)
    }

    fn literal_token(&self, vn: VarnodeId, op: OpId) -> Option<String> {
        self.pc.integer_constant_token(self.fd, self.arch, vn, op)
    }

    fn long_size(&self) -> i32 {
        self.arch.types().get_size_of_long()
    }

    fn integer_token(&self, vn: VarnodeId, op: OpId, suffix: Option<bool>) -> Option<String> {
        use crate::dtype::type_metatype::{TYPE_INT, TYPE_UINT, TYPE_UNKNOWN};
        let v = self.fd.vbank().get(vn)?;
        if !v.is_constant() || v.is_annotation() {
            return None;
        }
        let ct = self.fd.vn_type_read_facing(vn, op);
        if ct.is_enum_type()
            || ct.is_char_print()
            || !matches!(ct.get_metatype(), TYPE_INT | TYPE_UINT | TYPE_UNKNOWN)
        {
            return None;
        }
        let mut lit = self.pc.integer_literal(self.fd, self.arch, vn, &ct);
        if let Some(unsigned) = suffix {
            lit.suffix_as_long(self.arch, unsigned);
        }
        Some(self.pc.integer_token(
            v.get_offset(),
            v.get_size(),
            lit.display_fmt,
            lit.sign,
            lit.force_unsigned,
            lit.force_sized,
            lit.size_suffix,
        ))
    }

    fn global_declared_type(&self, addr: u64) -> Option<std::rc::Rc<crate::dtype::Datatype>> {
        self.pc.globalref.declared_type(addr)
    }
}

/// An immutable [`CastContext`] over `&Funcdata` for the print-time
/// `isExtensionCastImplied` query (C++ the `Varnode *`/`PcodeOp *` the const
/// `CastStrategyC::isExtensionCastImplied` dereferences).
///
/// `isExtensionCastImplied` makes only read-only IR queries, so unlike the
/// cast-insertion-phase [`crate::coreaction_casts::FuncdataCastContext`] (which
/// needs `&mut Funcdata` for the lazy HighVariable recompute and the constant
/// print-flag mutators) this bridge borrows `&Funcdata` and never mutates.  It
/// interns `VarnodeId`/`OpId` behind the opaque [`VnRef`]/[`OpRef`] handles via a
/// `RefCell<Vec<_>>` (index == handle), exactly as `FuncdataCastContext` does, so
/// the handles reproduce C++ pointer identity without a HashMap (clippy-banned).
///
/// Read-facing types resolve through the bare-Varnode accessor (the W10 print
/// convention; by print-time the merged HighVariable type is pinned onto the
/// Varnode). // STUB(W8 union findResolve)
struct PrintCastContext<'a> {
    fd: &'a Funcdata,
    vn_intern: std::cell::RefCell<Vec<VarnodeId>>,
    op_intern: std::cell::RefCell<Vec<OpId>>,
}

impl<'a> PrintCastContext<'a> {
    fn new(fd: &'a Funcdata) -> PrintCastContext<'a> {
        PrintCastContext {
            fd,
            vn_intern: std::cell::RefCell::new(Vec::new()),
            op_intern: std::cell::RefCell::new(Vec::new()),
        }
    }

    fn vn_ref(&self, vn: VarnodeId) -> VnRef {
        let mut tab = self.vn_intern.borrow_mut();
        if let Some(i) = tab.iter().position(|&k| k == vn) {
            return VnRef(i);
        }
        tab.push(vn);
        VnRef(tab.len() - 1)
    }

    fn op_ref(&self, op: OpId) -> OpRef {
        let mut tab = self.op_intern.borrow_mut();
        if let Some(i) = tab.iter().position(|&k| k == op) {
            return OpRef(i);
        }
        tab.push(op);
        OpRef(tab.len() - 1)
    }

    fn vn_key(&self, vn: VnRef) -> VarnodeId {
        self.vn_intern.borrow()[vn.0]
    }

    fn op_key(&self, op: OpRef) -> OpId {
        self.op_intern.borrow()[op.0]
    }
}

impl CastContext for PrintCastContext<'_> {
    fn op_code(&self, op: OpRef) -> OpCode {
        let op = self.op_key(op);
        self.fd.obank().get(op).expect("print cast ctx: stale op").code()
    }

    fn op_num_input(&self, op: OpRef) -> int4 {
        let op = self.op_key(op);
        self.fd.obank().get(op).expect("print cast ctx: stale op").num_input()
    }

    fn op_in(&self, op: OpRef, slot: int4) -> VnRef {
        let opk = self.op_key(op);
        let vn = self
            .fd
            .obank()
            .get(opk)
            .expect("print cast ctx: stale op")
            .get_in(slot)
            .expect("print cast ctx: missing input slot");
        self.vn_ref(vn)
    }

    fn op_out(&self, op: OpRef) -> Option<VnRef> {
        let opk = self.op_key(op);
        let out = self.fd.obank().get(opk).expect("print cast ctx: stale op").get_out();
        out.map(|vn| self.vn_ref(vn))
    }

    fn op_slot(&self, op: OpRef, vn: VnRef) -> int4 {
        let opk = self.op_key(op);
        let vnk = self.vn_key(vn);
        self.fd.obank().get(opk).expect("print cast ctx: stale op").get_slot(vnk)
    }

    fn vn_is_constant(&self, vn: VnRef) -> bool {
        let vn = self.vn_key(vn);
        self.fd.vbank().get(vn).expect("print cast ctx: stale vn").is_constant()
    }

    fn vn_is_explicit(&self, vn: VnRef) -> bool {
        let vn = self.vn_key(vn);
        self.fd.vbank().get(vn).expect("print cast ctx: stale vn").is_explicit()
    }

    fn vn_is_written(&self, vn: VnRef) -> bool {
        let vn = self.vn_key(vn);
        self.fd.vbank().get(vn).expect("print cast ctx: stale vn").is_written()
    }

    fn vn_size(&self, vn: VnRef) -> int4 {
        let vn = self.vn_key(vn);
        self.fd.vbank().get(vn).expect("print cast ctx: stale vn").get_size()
    }

    fn vn_offset(&self, vn: VnRef) -> uintb {
        let vn = self.vn_key(vn);
        self.fd.vbank().get(vn).expect("print cast ctx: stale vn").get_offset()
    }

    fn vn_def(&self, vn: VnRef) -> Option<OpRef> {
        let vn = self.vn_key(vn);
        let def = self.fd.vbank().get(vn).expect("print cast ctx: stale vn").get_def();
        def.map(|op| self.op_ref(op))
    }

    fn vn_lone_descend(&self, vn: VnRef) -> Option<OpRef> {
        let vnk = self.vn_key(vn);
        self.fd.lone_descend(vnk).map(|op| self.op_ref(op))
    }

    fn vn_high_type(&self, vn: VnRef) -> std::rc::Rc<crate::dtype::Datatype> {
        let vnk = self.vn_key(vn);
        // Bare-Varnode type (the W10 print convention; high type pinned by
        // print-time). // STUB(W8 union findResolve)
        self.fd.vbank().get(vnk).expect("print cast ctx: stale vn").get_type().clone()
    }

    fn vn_high_type_read_facing(&self, vn: VnRef, op: OpRef) -> std::rc::Rc<crate::dtype::Datatype> {
        let vnk = self.vn_key(vn);
        let opk = self.op_key(op);
        self.fd.vn_type_read_facing(vnk, opk)
    }

    fn op_inherits_sign(&self, op: OpRef) -> bool {
        crate::typeop::type_op_info(self.op_code(op)).inherits_sign()
    }

    fn op_inherits_sign_first_param_only(&self, op: OpRef) -> bool {
        crate::typeop::type_op_info(self.op_code(op)).inherits_sign_first_param_only()
    }

    fn op_is_shift_op(&self, op: OpRef) -> bool {
        crate::typeop::type_op_info(self.op_code(op)).is_shift_op()
    }

    fn op_is_bool_output(&self, op: OpRef) -> bool {
        let opk = self.op_key(op);
        self.fd.obank().get(opk).expect("print cast ctx: stale op").is_bool_output()
    }

    fn op_is_call(&self, op: OpRef) -> bool {
        let opk = self.op_key(op);
        self.fd.obank().get(opk).expect("print cast ctx: stale op").is_call()
    }

    fn vn_set_unsigned_print(&mut self, _vn: VnRef) {
        // Only reached by `mark_explicit_unsigned`/`mark_explicit_long_size`, which
        // the print-time `isExtensionCastImplied` query never calls.  The immutable
        // print path holds no `&mut Funcdata`, so this is unreachable here.
        unreachable!("PrintCastContext is read-only: vn_set_unsigned_print not used by isExtensionCastImplied");
    }

    fn vn_set_long_print(&mut self, _vn: VnRef) {
        unreachable!("PrintCastContext is read-only: vn_set_long_print not used by isExtensionCastImplied");
    }
}

/// C++ `op->getOpcode()->getOperatorName(op)` for the op-codes rendered through
/// `PrintC::opFunc` (printc.cc:449).  Most opcodes return the bare static name
/// ([`opcode_print_name`]), but several `TypeOp*` overrides append the operand
/// sizes to disambiguate the functional form: ZEXT/SEXT/SUBPIECE append
/// `in0.size`+`out.size` (typeop.cc:1124/1150/2129), CONCAT appends
/// `in0.size`+`in1.size` (typeop.cc:2050), and CARRY/SCARRY/SBORROW append
/// `in0.size` (typeop.cc:1342/1358/1374).  Matches the raw-printer's
/// `operator_name` (funcdata_printraw.rs). LZCOUNT appends `in0.size` only for
/// `ccarm`, whose header defines the helper ([`crate::kuna_wordhelpers`]).
fn func_operator_name(fd: &Funcdata, op: OpId, opc: OpCode, ccarm: bool) -> String {
    use OpCode::*;
    let base = opcode_print_name(opc);
    let in_size = |i: int4| -> Option<int4> {
        fd.obank()
            .get(op)
            .and_then(|o| o.get_in(i))
            .and_then(|v| fd.vbank().get(v))
            .map(|vn| vn.get_size())
    };
    let out_size = || -> Option<int4> {
        fd.obank()
            .get(op)
            .and_then(|o| o.get_out())
            .and_then(|v| fd.vbank().get(v))
            .map(|vn| vn.get_size())
    };
    match opc {
        CPUI_INT_ZEXT | CPUI_INT_SEXT | CPUI_SUBPIECE => {
            match (in_size(0), out_size()) {
                (Some(a), Some(b)) => format!("{base}{a}{b}"),
                _ => base,
            }
        }
        CPUI_PIECE => match (in_size(0), in_size(1)) {
            (Some(a), Some(b)) => format!("{base}{a}{b}"),
            _ => base,
        },
        CPUI_LZCOUNT if !ccarm => base,
        CPUI_INT_CARRY | CPUI_INT_SCARRY | CPUI_INT_SBORROW | CPUI_LZCOUNT => match in_size(0) {
            Some(a) => format!("{base}{a}"),
            None => base,
        },
        _ => base,
    }
}

/// The functional print name for an opcode (C++ the `TypeOp::getOperatorName`
/// uppercase form used by `opFunc`).  Faithful for the common functional ops;
/// falls back to the raw opcode name otherwise.
fn opcode_print_name(opc: OpCode) -> String {
    use OpCode::*;
    match opc {
        CPUI_INT_ZEXT => "ZEXT".to_string(),
        CPUI_INT_SEXT => "SEXT".to_string(),
        CPUI_PIECE => "CONCAT".to_string(),
        CPUI_SUBPIECE => "SUB".to_string(),
        CPUI_INT_CARRY => "CARRY".to_string(),
        CPUI_INT_SCARRY => "SCARRY".to_string(),
        CPUI_INT_SBORROW => "SBORROW".to_string(),
        CPUI_POPCOUNT => "POPCOUNT".to_string(),
        CPUI_LZCOUNT => "LZCOUNT".to_string(),
        CPUI_FLOAT_NAN => "NAN".to_string(),
        CPUI_FLOAT_ABS => "ABS".to_string(),
        CPUI_FLOAT_SQRT => "SQRT".to_string(),
        other => format!("{other:?}").trim_start_matches("CPUI_").to_string(),
    }
}

/// Convert a [`crate::printlanguage::SyntaxHighlight`] (the [`Atom`] field, the
/// forward placeholder) to the [`prettyprint`](crate::prettyprint) enum the
/// [`Emit`] driver consumes.  Both carry the same 11 discriminants in the same
/// order (printlanguage.hh / prettyprint.hh "must match ClangToken").
fn to_emit_hl(hl: crate::printlanguage::SyntaxHighlight) -> SyntaxHighlight {
    use crate::printlanguage::SyntaxHighlight as Pl;
    match hl {
        Pl::keyword_color => SyntaxHighlight::KeywordColor,
        Pl::comment_color => SyntaxHighlight::CommentColor,
        Pl::type_color => SyntaxHighlight::TypeColor,
        Pl::funcname_color => SyntaxHighlight::FuncnameColor,
        Pl::var_color => SyntaxHighlight::VarColor,
        Pl::const_color => SyntaxHighlight::ConstColor,
        Pl::param_color => SyntaxHighlight::ParamColor,
        Pl::global_color => SyntaxHighlight::GlobalColor,
        Pl::no_color => SyntaxHighlight::NoColor,
        Pl::error_color => SyntaxHighlight::ErrorColor,
        Pl::special_color => SyntaxHighlight::SpecialColor,
    }
}

#[path = "kuna_rustarrayinit.rs"]
mod kuna_rustarrayinit;

#[path = "kuna_rustoption_niche.rs"]
mod kuna_rustoption_niche;

#[path = "kuna_androidcallnotes.rs"]
mod kuna_androidcallnotes;

#[cfg(test)]
mod tests;

/// How the case labels of a re-rolled lowered switch print: their signedness,
/// and the cast its selector needs for them to name the values it routes.
///
/// (kuna `loweredswitchexact`) Over a one- or two-byte selector a label with the
/// sign bit set names different values signed and unsigned once C promotes the
/// selector (`case -0x7f:` never matches an `unsigned char`). The install records
/// a signedness from the compare tree before any type is inferred, so a selector
/// variable declared as an integer of the switch size gives the labels its own
/// signedness, and any other selector is cast to the recorded one. `None` leaves
/// the recorded signedness and no cast.
fn lowered_switch_label_form(
    fd: &Funcdata,
    arch: &Architecture,
    op: OpId,
    signed_text_byte: bool,
) -> Option<(bool, Option<std::rc::Rc<crate::dtype::Datatype>>)> {
    use crate::dtype::type_metatype::{TYPE_INT, TYPE_UINT};
    let jt = (0..fd.num_jump_tables()).map(|i| fd.get_jump_table(i)).find(|jt| jt.get_indirect_op() == Some(op))?;
    jt.kuna_lowered_var()?;
    let sz = fd.vbank().get(fd.obank().get(op)?.get_in(0)?)?.get_size();
    if sz != 1 && sz != 2 {
        return None;
    }
    let sign_bit: uintb = 1 << (8 * sz - 1);
    if !(0..jt.num_entries()).any(|i| jt.get_label_by_index(i) & sign_bit != 0) {
        return None;
    }
    if let Some(ct) = switch_variable_type(fd, arch, op) {
        if ct.get_size() == sz && matches!(ct.get_metatype(), TYPE_INT | TYPE_UINT) {
            return Some((printed_integer_signedness(&ct, signed_text_byte) == Some(true), None));
        }
    }
    let signed = jt.kuna_has_signed_labels();
    let cast = arch.types().get_base_no_char(sz, if signed { TYPE_INT } else { TYPE_UINT }).ok();
    Some((signed, cast))
}

/// The member Varnode whose data-type `local_decl_type_and_comment` writes as a
/// local high's declaration: the `kuna_declhightype` type representative when
/// the high has no Symbol of its own, else the declaration (storage)
/// representative.
pub(crate) fn decl_type_representative(
    fd: &Funcdata,
    _arch: &Architecture,
    high: crate::context::HighVariableId,
) -> Option<crate::context::VarnodeId> {
    let rep = decl_rep_varnode(fd, high)?;
    fd.vbank().get(rep)?;
    let type_rep = crate::kuna_declhightype::type_representative(fd, high)
        .filter(|_| crate::kuna_declhightype::declares_from_high(fd, high));
    Some(
        type_rep
            .filter(|vn| fd.vbank().get(*vn).is_some())
            .unwrap_or(rep),
    )
}

/// The declared type of the variable a `BRANCHIND` reads: a parameter's prototype
/// type, or a local's declaration type. `None` for an expression.
fn switch_variable_type(fd: &Funcdata, _arch: &Architecture, op: OpId) -> Option<std::rc::Rc<crate::dtype::Datatype>> {
    let vid = fd.obank().get(op)?.get_in(0)?;
    declared_variable_type(fd, vid)
}

/// Native labels follow the selector's declared type, or its expression type.
fn native_switch_label_signedness(
    fd: &Funcdata,
    arch: &Architecture,
    op: OpId,
    signed_text_byte: bool,
) -> Option<bool> {
    let vn = fd.vbank().get(fd.obank().get(op)?.get_in(0)?)?;
    let ct = switch_variable_type(fd, arch, op)
        .filter(|ct| ct.get_size() == vn.get_size())
        .unwrap_or_else(|| vn.get_type_read_facing(op).clone());
    printed_integer_signedness(&ct, signed_text_byte)
}

/// Whether the output language spells the integer type `ct` signed; `None` for
/// a non-integer. A text byte is signed exactly when `signed_text_byte` says so
/// (C's `char`, Rust's `u8`).
fn printed_integer_signedness(ct: &crate::dtype::Datatype, signed_text_byte: bool) -> Option<bool> {
    use crate::dtype::type_metatype::{TYPE_ENUM_INT, TYPE_ENUM_UINT, TYPE_INT, TYPE_UINT};
    match ct.get_metatype() {
        TYPE_INT if ct.is_char_print() && ct.is_core_type() => Some(signed_text_byte),
        TYPE_INT | TYPE_ENUM_INT => Some(true),
        TYPE_UINT | TYPE_ENUM_UINT => Some(false),
        _ => None,
    }
}

/// A locked scalar local is declared at its Symbol's type even when a merged
/// storage representative retained a weaker type. Member and parameter views
/// have their own declaration rules; only a whole, same-width local qualifies.
/// A high that coalescing left without its Symbol binding qualifies only when
/// a member is type-locked to the carried type; input, global and reference
/// views never do.
pub(crate) fn locked_scalar_local_type(
    fd: &Funcdata,
    high: crate::context::HighVariableId,
) -> Option<std::rc::Rc<crate::dtype::Datatype>> {
    use crate::dtype::type_metatype;
    let h = fd.high_bank().get(high)?;
    if h.kuna_symbol_offset() > 0 {
        return None;
    }
    let ty = if let Some(symbol) = h.kuna_link_symbol() {
        let scope = fd.get_scope_local()?;
        let record = scope.database().symbol(symbol);
        if record.scope != scope.scope_id() || !record.is_type_locked()
            || scope.symbol_category(symbol) == crate::database::symbol_category::FUNCTION_PARAMETER
        {
            return None;
        }
        std::rc::Rc::clone(record.dtype.as_ref()?)
    } else {
        if h.kuna_global() || h.kuna_ref_symbol().is_some() {
            return None;
        }
        let ty = h.kuna_symbol_type()?;
        let mut locked = false;
        for index in 0..h.num_instances() {
            let member = fd.vbank().get(h.get_instance(index))?;
            if member.is_input() || member.is_persist() {
                return None;
            }
            locked |= member.is_type_lock() && std::rc::Rc::ptr_eq(member.get_type(), ty);
        }
        if !locked {
            return None;
        }
        std::rc::Rc::clone(ty)
    };
    if !matches!(ty.get_metatype(), type_metatype::TYPE_BOOL | type_metatype::TYPE_INT
        | type_metatype::TYPE_UINT | type_metatype::TYPE_FLOAT | type_metatype::TYPE_PTR)
    {
        return None;
    }
    let representative = fd.vbank().get(decl_rep_varnode(fd, high)?)?;
    (representative.get_size() == ty.get_size()).then_some(ty)
}

/// The type the printed C declares the variable `vid` belongs to: a parameter's
/// prototype type, or a local's declaration type. `None` for an expression.
pub(crate) fn declared_variable_type(
    fd: &Funcdata,
    vid: crate::context::VarnodeId,
) -> Option<std::rc::Rc<crate::dtype::Datatype>> {
    let vn = fd.vbank().get(vid)?;
    if vn.is_implied() {
        return None;
    }
    let hid = vn.get_high()?;
    let h = fd.high_bank().get(hid)?;
    let proto = fd.get_func_proto();
    for i in 0..h.num_instances() {
        let m = match fd.vbank().get(h.get_instance(i)) {
            Some(m) if m.is_input() => m,
            _ => continue,
        };
        for p in 0..proto.num_params() {
            if let Some(param) = proto.get_param(p) {
                if param.get_address() == *m.get_addr() && param.get_size() == m.get_size() {
                    return param.get_type().cloned();
                }
            }
        }
    }
    if let Some(locked) = locked_scalar_local_type(fd, hid) {
        return Some(locked);
    }
    let type_rep = crate::kuna_declhightype::type_representative(fd, hid)
        .filter(|_| crate::kuna_declhightype::declares_from_high(fd, hid));
    let rep = type_rep.or_else(|| decl_rep_varnode(fd, hid))?;
    Some(fd.vbank().get(rep)?.get_type().clone())
}

/// Whether `vn` is an index the binary scaled, widened or masked (a multiply or
/// left shift by a constant, an extension, an AND with a mask below 0x10000, or
/// a sum of those), so it cannot be the base pointer of an addition whose other
/// operand is a constant address.
fn scaled_index(fd: &Funcdata, vn: VarnodeId, depth: u32) -> bool {
    let Some(def) = fd.vbank().get(vn).and_then(|v| v.get_def()).and_then(|d| fd.obank().get(d)) else {
        return false;
    };
    let constant = |slot: i32| def.get_in(slot).and_then(|i| fd.vbank().get(i)).is_some_and(|v| v.is_constant());
    match def.code() {
        OpCode::CPUI_INT_MULT => constant(0) || constant(1),
        OpCode::CPUI_INT_LEFT => constant(1),
        OpCode::CPUI_INT_SEXT | OpCode::CPUI_INT_ZEXT => true,
        OpCode::CPUI_INT_AND => (0..2).any(|slot| {
            def.get_in(slot).and_then(|i| fd.vbank().get(i)).is_some_and(|v| v.is_constant() && v.get_offset() <= 0xffff)
        }),
        OpCode::CPUI_CAST | OpCode::CPUI_COPY if depth > 0 => def.get_in(0).is_some_and(|input| {
            fd.vn_type_def_facing(input).get_metatype() != crate::dtype::type_metatype::TYPE_PTR
                && scaled_index(fd, input, depth - 1)
        }),
        OpCode::CPUI_INT_ADD if depth > 0 => (0..2).all(|slot| {
            constant(slot) || def.get_in(slot).is_some_and(|input| scaled_index(fd, input, depth - 1))
        }) && !(constant(0) && constant(1)),
        _ => false,
    }
}

//! What a single-function study view needs beyond the batch record: the token
//! source map of the rendered C ([`FuncDetail`]), the function's instruction
//! listing ([`function_rows`]), its references ([`function_xrefs`]), the uses
//! of the image's string literals ([`string_uses`]), its pointer-aligned data
//! slots ([`pointer_slots`]) and the image's section table with file offsets
//! ([`section_rows`]).

use std::collections::{BTreeMap, BTreeSet};

use kuna_decomp::decompile_drive::VarInfo;
use kuna_decomp::funcdata::Funcdata;
use kuna_decomp::kuna_reglocals::DeclarationHighs;
use kuna_decomp::kuna_srcmap::{self, CodeToken};
use kuna_decomp::prettyprint::EmitToken;
use kuna_sleigh::loadimage::section_flags;

use crate::disasm::{self, mapped_run_end, Row, Window};
use crate::engine::ConsoleProgram;
use kuna_analysis::kuna_imageview::{pointer_width, ImageView, ObjectView};

/// How many rows [`function_rows`] lists before it reports a truncated listing.
pub const FUNCTION_ROW_CAP: usize = 4096;

/// The token source map of one rendered function: the tokens when they rebuild
/// the code exactly, else none and the reason; and the global data each
/// variable token names.
#[derive(Debug, Clone, Default)]
pub struct FuncDetail {
    pub tokens: Vec<CodeToken>,
    pub tokens_error: Option<String>,
    /// The global data symbols the code names, in order of first use.
    pub globals: Vec<GlobalRef>,
    /// Per token, the index in `globals` of the global it names.
    pub token_globals: Vec<Option<usize>>,
    /// Each declared local that has been on the stack and the frame offsets it
    /// was at ([`DeclarationHighs::stack_homes`]).
    pub stack_homes: Vec<(String, Vec<i64>)>,
}

/// A global data symbol the code names: its name, address, size and type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalRef {
    pub name: String,
    pub address: u64,
    pub size: u64,
    pub type_name: String,
}

impl FuncDetail {
    /// Resolve and verify the captured tokens of `code`, reporting addresses in
    /// the program's output units.
    pub fn resolve(
        prog: &ConsoleProgram,
        fd: &Funcdata,
        var_refs: &[BTreeSet<u64>],
        raw: &[EmitToken],
        untrimmed: &str,
        code: &str,
        variables: &[VarInfo],
    ) -> Self {
        let stack_homes = DeclarationHighs::of(prog.arch().print(), fd).stack_homes(fd, prog.arch());
        let mut tokens = kuna_srcmap::resolve(fd, var_refs, raw, untrimmed, variables);
        if let Err(error) = kuna_srcmap::verify(&tokens, code) {
            return FuncDetail { tokens_error: Some(error), stack_homes, ..FuncDetail::default() };
        }
        for t in &mut tokens {
            t.address = t.address.map(|a| prog.output_code_offset(a));
            t.callee = t.callee.map(|a| prog.output_code_offset(a));
        }
        let (globals, token_globals) = global_refs(prog, fd, &tokens);
        FuncDetail { tokens, tokens_error: None, globals, token_globals, stack_homes }
    }

    /// Report no token map, for the reason `error` gives. The frame locations do
    /// not depend on it.
    fn withdraw_tokens(&mut self, error: String) {
        let stack_homes = std::mem::take(&mut self.stack_homes);
        *self = FuncDetail { tokens_error: Some(error), stack_homes, ..FuncDetail::default() };
    }

    /// Follow the `(T)` casts written into `before` at the byte offsets
    /// `inserted` names, in ascending order, giving `after`: each becomes a
    /// `(`, type, `)` run, as the printer's own casts are, and the tokens
    /// behind it on its line move right. A map that then fails to rebuild
    /// `after` is withdrawn with the reason.
    pub fn follow_casts(&mut self, before: &str, inserted: &[(usize, String)], after: &str) {
        use kuna_decomp::prettyprint::{SyntaxHighlight, TokenKind};
        if self.tokens_error.is_some() {
            return;
        }
        let mut tokens: Vec<(CodeToken, Option<usize>)> =
            std::mem::take(&mut self.tokens).into_iter().zip(std::mem::take(&mut self.token_globals)).collect();
        for (at, cast) in inserted.iter().rev() {
            let Some(spelling) = cast.strip_prefix('(').and_then(|c| c.strip_suffix(')')).filter(|_| before.is_char_boundary(*at)) else {
                self.tokens_error = Some(format!("pointer-argument cast {cast:?} is not a cast"));
                return;
            };
            let head = &before[..*at];
            let line = head.matches('\n').count() + 1;
            let col = head[head.rfind('\n').map_or(0, |i| i + 1)..].encode_utf16().count();
            let width = spelling.encode_utf16().count();
            let first = tokens.partition_point(|(t, _)| (t.line, t.col) < (line, col));
            for (t, _) in tokens[first..].iter_mut().take_while(|(t, _)| t.line == line) {
                t.col += width + 2;
            }
            let token = |col: usize, kind: TokenKind, color: SyntaxHighlight, text: &str| CodeToken {
                line,
                col,
                len: text.encode_utf16().count(),
                kind,
                color,
                text: text.to_string(),
                address: None,
                callee: None,
                var: None,
                decl: None,
                type_text: (kind == TokenKind::Type).then(|| text.to_string()),
            };
            let run = [
                token(col, TokenKind::Syntax, SyntaxHighlight::NoColor, "("),
                token(col + 1, TokenKind::Type, SyntaxHighlight::TypeColor, spelling),
                token(col + 1 + width, TokenKind::Syntax, SyntaxHighlight::NoColor, ")"),
            ];
            tokens.splice(first..first, run.into_iter().map(|t| (t, None)));
        }
        (self.tokens, self.token_globals) = tokens.into_iter().unzip();
        if let Err(error) = kuna_srcmap::verify(&self.tokens, after) {
            self.withdraw_tokens(format!("after the pointer-argument casts: {error}"));
        }
    }

    /// Follow the names a `--jobs` parent respelled in `before`, giving
    /// `after`: `edits` are `(start, end, new name)` byte spans of `before`.
    /// Each name changes inside the token that holds it and the tokens behind
    /// it on its line move by the change in width; `respell` renames the
    /// types the tokens and globals carry. A span no single token holds, a
    /// type `respell` refuses, or a map that then fails to rebuild `after`
    /// withdraws the map with the reason.
    pub fn follow_renames(
        &mut self,
        before: &str,
        edits: &[(usize, usize, String)],
        after: &str,
        respell: &dyn Fn(&str) -> Option<String>,
    ) {
        if self.tokens_error.is_some() {
            return;
        }
        if let Err(error) = self.try_follow_renames(before, edits, after, respell) {
            self.withdraw_tokens(format!("after the structure renaming: {error}"));
        }
    }

    /// Follow the casts dropped and the record fields declared where a batch's
    /// calls through them agree (`kuna_calledfields`): in `edits`, byte spans of
    /// `before` with the text each reads in `after`, an empty text is a cast
    /// taken out, whose tokens go with it, and any other is a member of a
    /// record's definition, a whole line of which is one token. A map that then
    /// fails to rebuild `after` is withdrawn with the reason.
    pub fn follow_called_fields(&mut self, before: &str, edits: &[(usize, usize, String)], after: &str) {
        if self.tokens_error.is_some() {
            return;
        }
        if let Err(error) = self.try_follow_renames(before, edits, after, &|spelled: &str| Some(spelled.to_owned())) {
            self.withdraw_tokens(format!("after the called fields' declarations: {error}"));
        }
    }

    /// Follow a jump stub's parameter list respelled as `(KUNA_ANY_ARGS)`
    /// ([`kuna_decomp::kuna_unitcalls::unknown_stub_params`]): `void`, at
    /// `void` in `before`, reads `KUNA_ANY_ARGS` in `after`, and the tokens
    /// behind it on its line move right. The macro names no type, so its token
    /// is syntax and carries none. A map that then fails to rebuild `after` is
    /// withdrawn with the reason.
    pub fn follow_stub_params(&mut self, before: &str, void: std::ops::Range<usize>, after: &str) {
        use kuna_decomp::prettyprint::{SyntaxHighlight, TokenKind};
        if self.tokens_error.is_some() {
            return;
        }
        let edit = [(void.start, void.end, "KUNA_ANY_ARGS".to_owned())];
        if let Err(error) = self.try_follow_renames(before, &edit, after, &|spelled: &str| Some(spelled.to_owned())) {
            *self = FuncDetail { tokens_error: Some(format!("after the stub's parameter list: {error}")), ..FuncDetail::default() };
            return;
        }
        let head = &before[..void.start];
        let line = head.matches('\n').count() + 1;
        let col = head[head.rfind('\n').map_or(0, |i| i + 1)..].encode_utf16().count();
        if let Some(t) = self.tokens.iter_mut().find(|t| (t.line, t.col) == (line, col) && t.text == "KUNA_ANY_ARGS") {
            t.kind = TokenKind::Syntax;
            t.color = SyntaxHighlight::NoColor;
            t.type_text = None;
            t.decl = None;
        }
    }

    fn try_follow_renames(
        &mut self,
        before: &str,
        edits: &[(usize, usize, String)],
        after: &str,
        respell: &dyn Fn(&str) -> Option<String>,
    ) -> Result<(), String> {
        let mut edits: Vec<&(usize, usize, String)> = edits.iter().collect();
        edits.sort_unstable_by_key(|(start, ..)| *start);
        // Back to front, so an edit never moves the text in front of the next.
        for &&(start, end, ref to) in edits.iter().rev() {
            let old = before.get(start..end).ok_or_else(|| format!("rename span {start}..{end} is not in the code"))?;
            let head = &before[..start];
            let line = head.matches('\n').count() + 1;
            let col = head[head.rfind('\n').map_or(0, |i| i + 1)..].encode_utf16().count();
            let (old_width, new_width) = (old.encode_utf16().count(), to.encode_utf16().count());
            if to.is_empty() {
                let first = self.tokens.partition_point(|t| (t.line, t.col) < (line, col));
                let held = self.tokens[first..].iter().take_while(|t| t.line == line && t.col + t.len <= col + old_width);
                let last = first + held.count();
                self.tokens.drain(first..last);
                self.token_globals.drain(first..last);
                for t in self.tokens[first..].iter_mut().take_while(|t| t.line == line) {
                    t.col = t.col.checked_sub(old_width).ok_or("a dropped cast moved a token before its line")?;
                }
                continue;
            }
            let held = self
                .tokens
                .iter()
                .position(|t| t.line == line && t.col <= col && col + old_width <= t.col + t.len)
                .ok_or_else(|| format!("no token holds {old:?} at {line}:{col}"))?;
            let t = &mut self.tokens[held];
            let mut units = 0;
            let at = t
                .text
                .char_indices()
                .find(|&(_, c)| {
                    let here = units;
                    units += c.len_utf16();
                    here == col - t.col
                })
                .map(|(i, _)| i)
                .filter(|&i| t.text[i..].starts_with(old))
                .ok_or_else(|| format!("token {:?} at {line}:{} does not hold {old:?}", t.text, t.col))?;
            t.text.replace_range(at..at + old.len(), to);
            t.len = t.text.encode_utf16().count();
            for t in self.tokens[held + 1..].iter_mut().take_while(|t| t.line == line) {
                t.col = (t.col + new_width).checked_sub(old_width).ok_or("a rename moved a token before its line")?;
            }
        }
        for t in &mut self.tokens {
            if let Some(type_text) = &mut t.type_text {
                *type_text = respell(type_text).ok_or_else(|| format!("cannot rename the type {type_text:?}"))?;
            }
        }
        for g in &mut self.globals {
            g.type_name = respell(&g.type_name).ok_or_else(|| format!("cannot rename the type {:?}", g.type_name))?;
        }
        kuna_srcmap::verify(&self.tokens, after)
    }
}

/// The global data symbol each variable token names: a name the function's own
/// scope does not hold that the global scope maps, whole, in the default data
/// space, with a type that is not code. A local with the same name shadows the
/// global, as it does in the C.
fn global_refs(prog: &ConsoleProgram, fd: &Funcdata, tokens: &[CodeToken]) -> (Vec<GlobalRef>, Vec<Option<usize>>) {
    use kuna_decomp::dtype::type_metatype::TYPE_CODE;
    use kuna_decomp::prettyprint::TokenKind;
    let arch = prog.arch();
    let db = &arch.symboltab;
    let (Some(scope), Some(data_space)) = (db.get_global_scope(), arch.manage().get_default_data_space()) else {
        return (Vec::new(), vec![None; tokens.len()]);
    };
    let mut globals: Vec<GlobalRef> = Vec::new();
    let mut by_name: BTreeMap<&str, Option<usize>> = BTreeMap::new();
    let lookup = |name: &str| -> Option<GlobalRef> {
        if fd.get_scope_local().is_some_and(|local| !local.query_by_name(name).is_empty()) {
            return None;
        }
        db.find_by_name(scope, name).into_iter().find_map(|sid| {
            let symbol = db.symbol(sid);
            let ct = symbol.dtype.as_ref()?;
            if ct.get_metatype() == TYPE_CODE {
                return None;
            }
            symbol.mapentry.iter().find_map(|&eref| {
                let entry = db.entry(scope, eref);
                let space = entry.get_addr().get_space()?;
                (entry.get_offset() == 0 && space.get_index() == data_space.get_index()).then(|| GlobalRef {
                    name: name.to_string(),
                    address: entry.get_addr().get_offset(),
                    size: u64::try_from(ct.get_size()).unwrap_or(0),
                    type_name: kuna_decomp::printc::type_to_c_string(arch, ct),
                })
            })
        })
    };
    let token_globals = tokens
        .iter()
        .map(|t| {
            if t.kind != TokenKind::Variable || t.var.is_some() || t.decl.is_some() {
                return None;
            }
            *by_name.entry(t.text.as_str()).or_insert_with(|| {
                let found = lookup(&t.text)?;
                Some(globals.iter().position(|g| g.address == found.address).unwrap_or_else(|| {
                    globals.push(found);
                    globals.len() - 1
                }))
            })
        })
        .collect();
    (globals, token_globals)
}

/// One loaded section, for mapping an address back to the input file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SectionRow {
    pub name: String,
    pub address: u64,
    pub size: u64,
    /// Where the section's bytes start in the input file, when they come from it.
    pub file_offset: Option<u64>,
    /// How many bytes from `file_offset` the file holds.
    pub file_size: Option<u64>,
    pub executable: bool,
    pub writable: bool,
}

/// The program's loaded sections in address order: the loader's named table
/// where it names any allocated section, else its unnamed section spans. A section is
/// writable when the segment mapping it is (the loader leaves the READONLY bit
/// off the loader-owned tables on purpose), else when its own flags say so.
pub fn section_rows(prog: &ConsoleProgram) -> Vec<SectionRow> {
    let segments = prog.segments();
    let row = |name: String, address: u64, size: u64, file: (Option<u64>, Option<u64>), flags: u32| {
        let mapping = segments
            .iter()
            .find(|&&(start, len, _)| address >= start && address - start < len)
            .map(|&(_, _, seg)| seg);
        SectionRow {
            name,
            address,
            size,
            file_offset: file.0,
            file_size: file.1,
            executable: flags & section_flags::CODE != 0,
            writable: mapping.unwrap_or(flags) & section_flags::READONLY == 0,
        }
    };
    let mut rows: Vec<SectionRow> = prog
        .image_metadata()
        .map(|meta| {
            meta.sections
                .iter()
                .filter(|s| s.flags & section_flags::UNALLOC == 0)
                .map(|s| row(s.name.clone(), s.vma, s.size, (s.file_offset, s.file_size), s.flags))
                .collect()
        })
        .unwrap_or_default();
    if rows.is_empty() {
        rows = prog
            .sections()
            .into_iter()
            .filter(|&(_, _, flags)| flags & section_flags::UNALLOC == 0)
            .map(|(vma, size, flags)| row(String::new(), vma, size, (None, None), flags))
            .collect();
    }
    rows.sort_by(|a, b| a.address.cmp(&b.address).then_with(|| a.name.cmp(&b.name)));
    rows
}

/// The instruction listing of the function at `entry` spanning `size` bytes:
/// the CLI's `disassemble --follow` walk (branch targets start rows, literal
/// pools fold, undecodable bytes are `.byte` rows), at most `cap` rows. A
/// `size` of 0 (no known extent) lists forward to the end of the mapped run.
/// Returns the rows and whether the listing stopped short of the extent.
pub fn function_rows(prog: &ConsoleProgram, entry: u64, size: u64, cap: usize) -> (Vec<Row>, bool) {
    if !prog.vma_bytes_mapped(entry) {
        return (Vec::new(), false);
    }
    let window = Window {
        start: entry,
        end: (size > 0).then(|| entry.saturating_add(size)),
        derived: false,
        mapped_end: mapped_run_end(prog, entry).map(|(end, _)| end),
    };
    let walk = disasm::walk(prog, &window, Some(cap), true);
    let listed_to = disasm::listed_end(&walk.rows).unwrap_or(entry);
    let short = window.stop().is_none_or(|stop| listed_to < stop) && walk.rows.len() >= cap;
    (walk.rows, walk.truncated || short)
}

/// One reference row: the other end's name and address, the instruction that
/// makes the reference, its kind (`call`, `jump`, `data`, `read`, `write`), and
/// that instruction's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XrefRow {
    /// Secondary memory, or None for the primary image.
    pub space: Option<String>,
    /// The caller for a caller row, the target for a callee or data row.
    pub name: Option<String>,
    pub address: u64,
    /// The referencing instruction.
    pub site: u64,
    pub kind: &'static str,
    pub instruction: String,
}

/// Who calls or jumps to a function, what it calls or jumps to, and the data it
/// reads, writes or takes the address of.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FunctionXrefs {
    pub callers: Vec<XrefRow>,
    pub callees: Vec<XrefRow>,
    pub data_refs: Vec<XrefRow>,
}

/// The references of the function at `entry`, from the `kuna xrefs` walk
/// (`kuna_analysis::listing::xrefs`) seeded with the program's inventory and
/// focused on `entry`. Callers are named by the function holding the call
/// site; targets by the function or global data symbol at them (a jump that
/// stays inside the function is control flow, and
/// `XrefIndex::refs_from_function` leaves it out). Every list is in
/// instruction order. Addresses are the program's byte addresses.
pub fn function_xrefs(prog: &ConsoleProgram, file: &object::File, entry: u64) -> FunctionXrefs {
    function_xrefs_in(prog, &ObjectView::new(file), entry)
}

/// [`function_xrefs`] over any image ([`ImageView`]), such as a memory map's
/// [`ConsoleProgram::image_view`].
pub fn function_xrefs_in(prog: &ConsoleProgram, view: &dyn ImageView, entry: u64) -> FunctionXrefs {
    use kuna_analysis::listing::xrefs::{self as xr, XrefKind};
    let entries = prog.function_entries_canonical();
    let names: BTreeMap<u64, String> =
        entries.iter().map(|e| (e.addr.get_offset(), e.name.clone())).collect();
    let data: BTreeMap<u64, String> =
        prog.global_data_symbols().into_iter().map(|(name, vma, _)| (vma, name)).collect();
    let mut inventory: Vec<u64> = names.keys().copied().collect();
    // In a memory map a function only a jump reaches need not be listed; its
    // references would otherwise all be the jumping function's.
    if view.object().is_none() && !names.contains_key(&entry) {
        inventory.push(entry);
    }
    let seeds = xr::discovery_seeds_in(view, &inventory, prog.arch().analysis_funcstart_patterns);
    let index = xr::build_with_focus_in(view, prog.arch(), prog.arch().translate(), &seeds, &[entry]);
    let name_of = |vma: u64| names.get(&vma).or_else(|| data.get(&vma)).cloned();
    let mut out = FunctionXrefs::default();
    for r in index.refs_to_unified(entry) {
        let caller = index.function_containing(r.from);
        out.callers.push(XrefRow {
            space: None,
            name: caller.and_then(name_of),
            address: caller.unwrap_or(r.from),
            site: r.from,
            kind: r.kind.as_str(),
            instruction: r.instruction.to_string(),
        });
    }
    let mut secondary_names = BTreeMap::new();
    for r in index.refs_from_function(entry) {
        let (space, name) = if let Some(id) = r.secondary {
            let Some(space) = prog.arch().manage().get_space(id) else { continue };
            let labels = secondary_names.entry(id).or_insert_with(|| {
                prog.data_symbol_specs_in(id as usize).into_iter()
                    .map(|(name, _, address)| (address.get_offset(), name)).collect::<BTreeMap<_, _>>()
            });
            (Some(space.get_name().to_string()), labels.get(&r.to).cloned())
        } else {
            (None, name_of(r.to))
        };
        let row = XrefRow {
            space,
            name,
            address: r.to,
            site: r.from,
            kind: r.kind.as_str(),
            instruction: r.instruction.to_string(),
        };
        match r.kind {
            XrefKind::Call | XrefKind::Jump => out.callees.push(row),
            XrefKind::Data | XrefKind::Read | XrefKind::Write => out.data_refs.push(row),
        }
    }
    out.callers.sort_by_key(|r| (r.site, r.address));
    out.callees.sort_by_key(|r| (r.site, r.address));
    out.data_refs.sort_by_key(|r| (r.site, r.address));
    out
}

/// One instruction that uses a string literal. `row` names the function the
/// instruction sits in, as a caller row does; `via` is the data word holding
/// the string's address, with its symbol name, when the instruction reads that
/// word instead of naming the string (`static const char *secret = "…"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StringUse {
    pub row: XrefRow,
    pub via: Option<(u64, Option<String>)>,
}

/// The uses of each string extent `(address, byte length)` in `strings`, in the
/// order given: every data reference landing anywhere in the extent, plus every
/// data reference to a pointer-aligned data word whose value is the start of a
/// string outside executable sections ([`pointer_slots`]). A branch into an
/// extent, or a reference to a function's entry or its Thumb address, is code
/// that happens to read as text, and a word pointing into code is a jump table
/// or a function pointer, so none of them is a use. In a unified space a
/// load or store into text is treated as a literal-pool access. In a separate
/// code space, explicit data accesses to undecoded bytes count. The walk is the
/// one behind [`function_xrefs`], built once for the whole set. Each list is in
/// instruction order.
pub fn string_uses(prog: &ConsoleProgram, file: &object::File, strings: &[(u64, u64)]) -> Vec<Vec<StringUse>> {
    string_uses_in(prog, &ObjectView::new(file), strings)
}

/// [`string_uses`] over any image ([`ImageView`]), such as a memory map's
/// ([`ConsoleProgram::image_view`]). A view with no object file reads its code
/// from the code regions and its pointer slots from the other regions that
/// hold bytes.
pub fn string_uses_in(prog: &ConsoleProgram, view: &dyn ImageView, strings: &[(u64, u64)]) -> Vec<Vec<StringUse>> {
    if strings.is_empty() {
        return Vec::new();
    }
    let walk = UseWalk::build(prog, view);
    let pointed = strings.iter().map(|&(addr, _)| addr).filter(|&addr| addr != 0 && !walk.in_code(addr)).collect();
    let slots = if walk.split { BTreeMap::new() } else { pointer_slots(view, pointer_width(view, prog.arch()), &pointed) };
    strings
        .iter()
        .map(|&(addr, len)| {
            let code_text = walk.in_code(addr);
            let mut uses: Vec<StringUse> = (addr..addr.saturating_add(len.max(1)))
                .filter(|&vma| !walk.is_entry(vma))
                .flat_map(|vma| walk.index.refs_to(vma))
                .filter(|r| walk.data_use(r, code_text))
                .map(|r| walk.use_of(r, None))
                .collect();
            if !walk.is_entry(addr) {
                for &slot in slots.get(&addr).into_iter().flatten() {
                    uses.extend(walk.index.refs_to(slot).iter().filter(|r| is_data(r)).map(|r| walk.use_of(r, Some(slot))));
                }
            }
            uses.sort_by_key(|u| (u.row.site, u.via.as_ref().map(|v| v.0)));
            uses.dedup_by_key(|u| (u.row.site, u.via.as_ref().map(|v| v.0)));
            uses
        })
        .collect()
}

/// The uses of the data in `[start, end)`, each with the address it names:
/// every data reference landing inside the range, at the byte it names, and
/// every data reference to a pointer-aligned data word ([`pointer_slots`])
/// whose value is one of `starts` (the items of the range) or a byte the code
/// names directly, at that item. As for [`string_uses`], a branch, a reference
/// to a function's entry and a word pointing into code are not uses. In
/// address, then instruction order.
pub fn data_uses(
    prog: &ConsoleProgram,
    file: &object::File,
    start: u64,
    end: u64,
    starts: &[u64],
) -> Vec<(u64, StringUse)> {
    data_uses_in(prog, &ObjectView::new(file), start, end, starts)
}

/// [`data_uses`] over any image ([`ImageView`]), such as a memory map's
/// [`ConsoleProgram::image_view`].
pub fn data_uses_in(
    prog: &ConsoleProgram,
    view: &dyn ImageView,
    start: u64,
    end: u64,
    starts: &[u64],
) -> Vec<(u64, StringUse)> {
    if start >= end {
        return Vec::new();
    }
    let walk = UseWalk::build(prog, view);
    let mut uses: Vec<(u64, StringUse)> = Vec::new();
    for vma in (start..end).filter(|&vma| !walk.is_entry(vma)) {
        let code_data = walk.in_code(vma);
        for r in walk.index.refs_to(vma) {
            if walk.data_use(r, code_data) {
                uses.push((vma, walk.use_of(r, None)));
            }
        }
    }
    if !walk.split {
        let pointed: BTreeSet<u64> = starts
            .iter()
            .copied()
            .chain(uses.iter().map(|(to, _)| *to))
            .filter(|&addr| addr != 0 && addr >= start && addr < end && !walk.in_code(addr) && !walk.is_entry(addr))
            .collect();
        for (&target, list) in &pointer_slots(view, pointer_width(view, prog.arch()), &pointed) {
            for &slot in list.iter().filter(|&&slot| slot != target) {
                uses.extend(walk.index.refs_to(slot).iter().filter(|r| is_data(r)).map(|r| (target, walk.use_of(r, Some(slot)))));
            }
        }
    }
    uses.sort_by_key(|(to, u)| (*to, u.row.site, u.via.as_ref().map(|v| v.0)));
    uses.dedup_by_key(|(to, u)| (*to, u.row.site, u.via.as_ref().map(|v| v.0)));
    uses
}

/// The uses of the bytes `[at, end)` of a memory other than the image's
/// primary one, each with the byte offset it names there. Only an instruction
/// that names the memory counts: no pointer word is followed, since the image
/// does not say which memory a word points into. In address, then instruction
/// order.
pub fn secondary_uses_in(
    prog: &ConsoleProgram,
    view: &dyn ImageView,
    at: &kuna_base::address::Address,
    end: u64,
) -> Vec<(u64, StringUse)> {
    let Some(space) = at.get_space().map(|space| space.get_index()) else { return Vec::new() };
    let walk = UseWalk::build(prog, view);
    let refs = walk.index.refs_into_secondary(space, at.get_offset()..end);
    refs.iter().filter(|r| is_data(r)).map(|r| (r.to, walk.use_of(r, None))).collect()
}

fn is_data(r: &kuna_analysis::listing::xrefs::Xref) -> bool {
    use kuna_analysis::listing::xrefs::XrefKind;
    !matches!(r.kind, XrefKind::Call | XrefKind::Jump)
}

/// The whole-image reference walk behind [`string_uses`] and [`data_uses`],
/// with the names of the functions and global data it reports.
struct UseWalk {
    names: BTreeMap<u64, String>,
    data: BTreeMap<u64, String>,
    index: kuna_analysis::listing::xrefs::XrefIndex,
    code: Vec<(u64, u64)>,
    split: bool,
}

impl UseWalk {
    fn build(prog: &ConsoleProgram, view: &dyn ImageView) -> Self {
        use kuna_analysis::listing::xrefs as xr;
        use object::{Object, ObjectSection, SectionKind};
        let names: BTreeMap<u64, String> = prog
            .function_entries_canonical()
            .into_iter()
            .map(|e| (e.addr.get_offset(), e.name))
            .collect();
        let data: BTreeMap<u64, String> =
            prog.global_data_symbols().into_iter().map(|(name, vma, _)| (vma, name)).collect();
        let inventory: Vec<u64> = names.keys().copied().collect();
        let seeds = xr::discovery_seeds_in(view, &inventory, prog.arch().analysis_funcstart_patterns);
        let index = xr::build_in(view, prog.arch(), prog.arch().translate(), &seeds);
        let code = match view.object() {
            Some(file) => file
                .sections()
                .filter(|s| s.kind() == SectionKind::Text)
                .map(|s| (s.address(), s.address().saturating_add(s.size())))
                .collect(),
            None => view.regions().iter().filter(|r| r.code).map(|r| (r.address, r.end())).collect(),
        };
        let spaces = prog.arch().manage();
        let split = spaces.get_default_data_space().zip(spaces.get_default_code_space())
            .is_some_and(|(data, code)| data.get_index() != code.get_index());
        UseWalk { names, data, index, code, split }
    }

    fn data_use(&self, r: &kuna_analysis::listing::xrefs::Xref, in_code: bool) -> bool {
        use kuna_analysis::listing::xrefs::XrefKind;
        r.kind == XrefKind::Data || (is_data(r) && (!in_code || (self.split && !self.index.is_decoded(r.to))))
    }

    fn in_code(&self, addr: u64) -> bool {
        self.code.iter().any(|&(lo, hi)| addr >= lo && addr < hi)
    }

    /// A function's entry, or its Thumb address.
    fn is_entry(&self, vma: u64) -> bool {
        self.names.contains_key(&vma) || (vma & 1 == 1 && self.names.contains_key(&(vma & !1)))
    }

    fn use_of(&self, r: &kuna_analysis::listing::xrefs::Xref, via: Option<u64>) -> StringUse {
        let function = self.index.function_containing(r.from);
        StringUse {
            row: XrefRow {
                space: None,
                name: function.and_then(|f| self.names.get(&f).cloned()),
                address: function.unwrap_or(r.from),
                site: r.from,
                kind: r.kind.as_str(),
                instruction: r.instruction.to_string(),
            },
            via: via.map(|slot| (slot, self.data.get(&slot).cloned())),
        }
    }
}

/// The `width`-byte-aligned words (`address % width == 0`) of the image's
/// initialized data whose value is one of `targets`, keyed by that value
/// (unmatched targets are omitted).
///
/// Over an object file ([`ObjectView`], where [`ImageView::object`] returns
/// `Some`), this scans `file.sections()` matching `SectionKind::Data`,
/// `ReadOnlyData`, or `ReadOnlyDataWithRel`, plus allocated non-executable,
/// non-TLS, non-compressed ELF array sections by section type
/// (`SHT_PREINIT_ARRAY`, `SHT_INIT_ARRAY`, `SHT_FINI_ARRAY`). Executable
/// sections (including embedded literal pools), sectionless object files, and
/// Mach-O sections reported as `SectionKind::Unknown` (such as
/// `__DATA_CONST,__const` or `__mod_init_func`) are not scanned, and
/// relocatable objects with `sh_addr == 0` overlay their sections at `0`. Over
/// any other [`ImageView`] (such as
/// [`MappedView`](kuna_analysis::kuna_imageview::MappedView) or
/// [`ConsoleProgram::image_view`]), this scans non-code regions holding backing
/// bytes, clamped to [`ImageRegion::size`](kuna_analysis::kuna_imageview::ImageRegion::size).
///
/// Returned slot addresses use the view's section or region address
/// coordinates (byte offsets of the default code space on `MappedView`, already
/// scaled by `word_size` on word-addressed targets; Harvard spaces are not
/// disambiguated). Words are decoded in [`ImageView::is_little_endian`] byte
/// order from the raw bytes the image stores, zero-extended to `u64`, and
/// matched verbatim against `targets` without applying load-time relocations,
/// scaling by `word_size`, or stripping architecture-specific mode bits.
///
/// Valid widths are `1..=8` (callers may derive standard widths with
/// [`pointer_width`], or pass an explicit width for 16-bit, 24-bit, Harvard, or
/// COFF64 targets). Empty `targets` or widths outside `1..=8` return an empty
/// map, slots whose byte addresses (`base + skip` or `slot + width - 1`) would
/// overflow `u64` are skipped, and matched slot addresses per target are
/// returned in ascending, deduplicated order.
pub fn pointer_slots(view: &dyn ImageView, width: u32, targets: &BTreeSet<u64>) -> BTreeMap<u64, Vec<u64>> {
    use object::{elf, Object, ObjectSection, SectionFlags, SectionKind};
    let width = u64::from(width);
    if targets.is_empty() || width == 0 || width > 8 {
        return BTreeMap::new();
    }
    let data: Vec<(u64, &[u8])> = match view.object() {
        Some(file) => file
            .sections()
            .filter(|section| match section.kind() {
                SectionKind::Data | SectionKind::ReadOnlyData | SectionKind::ReadOnlyDataWithRel => true,
                SectionKind::Elf(
                    elf::SHT_PREINIT_ARRAY | elf::SHT_INIT_ARRAY | elf::SHT_FINI_ARRAY,
                ) => matches!(
                    section.flags(),
                    SectionFlags::Elf { sh_flags }
                        if sh_flags & u64::from(elf::SHF_ALLOC) != 0
                            && sh_flags & u64::from(elf::SHF_EXECINSTR | elf::SHF_TLS | elf::SHF_COMPRESSED) == 0
                ),
                _ => false,
            })
            .filter_map(|section| Some((section.address(), section.data().ok()?)))
            .collect(),
        None => view
            .regions()
            .into_iter()
            .filter(|r| !r.code)
            .filter_map(|r| {
                let data = r.byte_slice();
                (!data.is_empty()).then_some((r.address, data))
            })
            .collect(),
    };
    let little = view.is_little_endian();
    let mut out: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    for (base, bytes) in data {
        let skip = (width - base % width) % width;
        let Some(aligned_base) = base.checked_add(skip) else { continue };
        let Some(aligned) = bytes.get(skip as usize..) else { continue };
        for (i, word) in aligned.chunks_exact(width as usize).enumerate() {
            let Some(slot) = (i as u64)
                .checked_mul(width)
                .and_then(|off| aligned_base.checked_add(off))
                .filter(|s| s.checked_add(width - 1).is_some())
            else {
                break;
            };
            let mut buf = [0u8; 8];
            let value = if little {
                buf[..word.len()].copy_from_slice(word);
                u64::from_le_bytes(buf)
            } else {
                buf[8 - word.len()..].copy_from_slice(word);
                u64::from_be_bytes(buf)
            };
            if targets.contains(&value) {
                out.entry(value).or_default().push(slot);
            }
        }
    }
    for slots in out.values_mut() {
        slots.sort_unstable();
        slots.dedup();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuna_analysis::kuna_imageview::{ImageRegion, MappedView};
    use kuna_sleigh::kuna_mappedimage::{MappedBytes, MappedRegion};

    struct CustomView<'a> {
        little_endian: bool,
        regions: Vec<ImageRegion<'a>>,
    }

    impl ImageView for CustomView<'_> {
        fn architecture(&self) -> object::Architecture {
            object::Architecture::Unknown
        }

        fn is_little_endian(&self) -> bool {
            self.little_endian
        }

        fn regions(&self) -> Vec<ImageRegion<'_>> {
            self.regions.clone()
        }
    }

    #[test]
    fn pointer_slots_reads_16_bit_and_24_bit_and_declines_invalid_widths() {
        let bytes16 =
            MappedBytes::new(vec![MappedRegion::bytes(0x2000, 0x4010u16.to_le_bytes())]).unwrap();
        let view16 = MappedView::new(&bytes16, object::Architecture::Unknown, true);
        let targets16 = BTreeSet::from([0x4010]);
        assert_eq!(
            pointer_slots(&view16, 2, &targets16),
            BTreeMap::from([(0x4010, vec![0x2000])])
        );
        for bad in [0, 9, 16] {
            assert!(pointer_slots(&view16, bad, &targets16).is_empty());
        }

        let bytes24 =
            MappedBytes::new(vec![MappedRegion::bytes(0x3000, [0x34, 0x12, 0xab])]).unwrap();
        let view24 = MappedView::new(&bytes24, object::Architecture::Unknown, true);
        assert_eq!(
            pointer_slots(&view24, 3, &BTreeSet::from([0xab_1234])),
            BTreeMap::from([(0xab_1234, vec![0x3000])])
        );

        let hidden = 0x4010u32.to_le_bytes();
        let clipped = CustomView {
            little_endian: true,
            regions: vec![
                ImageRegion::new(0x1000, 0).bytes(&hidden),
                ImageRegion::new(0x2000, 4)
                    .bytes(&[0x10, 0x40, 0x00, 0x00, 0x20, 0x40, 0x00, 0x00]),
            ],
        };
        assert_eq!(
            pointer_slots(&clipped, 4, &BTreeSet::from([0x4010, 0x4020])),
            BTreeMap::from([(0x4010, vec![0x2000])])
        );
    }

    #[test]
    fn pointer_slots_reads_1_byte_and_big_endian_narrow_widths_with_modulo_alignment() {
        // width = 1 scans every byte, including u64::MAX itself.
        let one_byte = CustomView {
            little_endian: false,
            regions: vec![ImageRegion::new(u64::MAX - 1, 2).bytes(&[0x42, 0x99])],
        };
        assert_eq!(
            pointer_slots(&one_byte, 1, &BTreeSet::from([0x42, 0x99])),
            BTreeMap::from([(0x42, vec![u64::MAX - 1]), (0x99, vec![u64::MAX])])
        );

        // width = 2 big-endian.
        let be16_bytes =
            MappedBytes::new(vec![MappedRegion::bytes(0x2000, 0x4010u16.to_be_bytes())]).unwrap();
        let be16 = MappedView::new(&be16_bytes, object::Architecture::Unknown, false);
        assert_eq!(
            pointer_slots(&be16, 2, &BTreeSet::from([0x4010])),
            BTreeMap::from([(0x4010, vec![0x2000])])
        );

        // width = 3 big-endian on a non-multiple-of-3 base (0x1000 % 3 == 1 -> skip 2 -> 0x1002).
        let be24_bytes = MappedBytes::new(vec![MappedRegion::bytes(
            0x1000,
            [0x12, 0x34, 0xab, 0xcd, 0xef],
        )])
        .unwrap();
        let be24 = MappedView::new(&be24_bytes, object::Architecture::Unknown, false);
        assert_eq!(
            pointer_slots(&be24, 3, &BTreeSet::from([0x12_34ab, 0xab_cdef])),
            BTreeMap::from([(0xab_cdef, vec![0x1002])])
        );

        // widths 5, 6, and 7 in both little-endian and big-endian byte orders.
        for width in [5u32, 6, 7] {
            let value = 0x0011_2233_4455_6677u64 & ((1u64 << (width * 8)) - 1);
            let le_full = value.to_le_bytes();
            let be_full = value.to_be_bytes();
            let base = u64::from(width) * 0x100;
            let le_view = CustomView {
                little_endian: true,
                regions: vec![ImageRegion::new(base, u64::from(width)).bytes(&le_full[..width as usize])],
            };
            assert_eq!(
                pointer_slots(&le_view, width, &BTreeSet::from([value])),
                BTreeMap::from([(value, vec![base])])
            );
            let be_view = CustomView {
                little_endian: false,
                regions: vec![
                    ImageRegion::new(base, u64::from(width)).bytes(&be_full[8 - width as usize..]),
                ],
            };
            assert_eq!(
                pointer_slots(&be_view, width, &BTreeSet::from([value])),
                BTreeMap::from([(value, vec![base])])
            );
        }
    }

    #[test]
    fn pointer_slots_guards_u64_overflow_and_sorts_deduplicated_slots() {
        let mut two_words = [0u8; 16];
        two_words[..8].copy_from_slice(&0x4010u64.to_le_bytes());
        two_words[8..].copy_from_slice(&0x4020u64.to_le_bytes());

        // Last valid 8-byte slot in u64 is u64::MAX - 7; the second word wraps and is skipped.
        // An unaligned region whose alignment skip itself overflows u64 is skipped cleanly.
        let top_end = CustomView {
            little_endian: true,
            regions: vec![
                ImageRegion::new(u64::MAX - 7, 16).bytes(&two_words),
                ImageRegion::new(u64::MAX - 3, 16).bytes(&two_words),
            ],
        };
        assert_eq!(
            pointer_slots(&top_end, 8, &BTreeSet::from([0x4010, 0x4020])),
            BTreeMap::from([(0x4010, vec![u64::MAX - 7])])
        );

        // u64::MAX is divisible by 3, so a 3-byte word starting at u64::MAX would wrap past u64::MAX.
        let three_byte = [0x34, 0x12, 0xab, 0x78, 0x56, 0xcd];
        let top_24 = CustomView {
            little_endian: true,
            regions: vec![ImageRegion::new(u64::MAX - 3, 6).bytes(&three_byte)],
        };
        assert_eq!(
            pointer_slots(&top_24, 3, &BTreeSet::from([0xab_1234, 0xcd_5678])),
            BTreeMap::from([(0xab_1234, vec![u64::MAX - 3])])
        );

        // Out-of-order and overlapping regions produce sorted, deduplicated slot lists.
        let word = 0x1001u32.to_be_bytes();
        let unordered = CustomView {
            little_endian: false,
            regions: vec![
                ImageRegion::new(0x4000, 4).bytes(&word),
                ImageRegion::new(0x2000, 4).bytes(&word),
                ImageRegion::new(0x2000, 4).bytes(&word),
            ],
        };
        assert_eq!(
            pointer_slots(&unordered, 4, &BTreeSet::from([0x1001])),
            BTreeMap::from([(0x1001, vec![0x2000, 0x4000])])
        );
        // Mode/tag bits (such as bit 0 on Thumb/MIPS16 or upper tag bits) are matched verbatim.
        assert!(pointer_slots(&unordered, 4, &BTreeSet::from([0x1000])).is_empty());
    }

    /// A stub's `(void)` respelled as `(KUNA_ANY_ARGS)` keeps its token map:
    /// the `void` token reads the macro, as syntax with no type, and the `)`
    /// behind it moves right. A map the new code does not match is withdrawn.
    #[test]
    fn a_stub_s_token_map_follows_its_open_parameter_list() {
        use kuna_decomp::prettyprint::{SyntaxHighlight, TokenKind};
        let token = |line: usize, col: usize, kind: TokenKind, text: &str| CodeToken {
            line,
            col,
            len: text.encode_utf16().count(),
            kind,
            color: if kind == TokenKind::Type { SyntaxHighlight::TypeColor } else { SyntaxHighlight::NoColor },
            text: text.to_owned(),
            address: None,
            callee: None,
            var: None,
            decl: None,
            type_text: (kind == TokenKind::Type).then(|| text.to_owned()),
        };
        let tokens = vec![
            token(1, 0, TokenKind::Type, "void"),
            token(1, 5, TokenKind::FuncName, "f"),
            token(1, 6, TokenKind::Syntax, "("),
            token(1, 7, TokenKind::Type, "void"),
            token(1, 11, TokenKind::Syntax, ")"),
            token(2, 0, TokenKind::Syntax, "{"),
            token(3, 0, TokenKind::Syntax, "}"),
        ];
        let (before, after) = ("void f(void)\n{\n}", "void f(KUNA_ANY_ARGS)\n{\n}");
        let mut detail = FuncDetail { tokens: tokens.clone(), ..FuncDetail::default() };
        detail.follow_stub_params(before, 7..11, after);
        assert_eq!(detail.tokens_error, None);
        let open = &detail.tokens[3];
        assert_eq!((open.col, open.text.as_str(), open.len, open.kind, open.type_text.as_deref()), (7, "KUNA_ANY_ARGS", 13, TokenKind::Syntax, None));
        assert_eq!((detail.tokens[4].col, detail.tokens[4].text.as_str()), (20, ")"));
        assert_eq!(detail.tokens[0].type_text.as_deref(), Some("void"));
        assert!(kuna_srcmap::verify(&detail.tokens, after).is_ok());

        let mut detail = FuncDetail { tokens, ..FuncDetail::default() };
        detail.follow_stub_params(before, 7..11, "void f(KUNA_ANY_ARGS) \n{\n}x");
        assert!(detail.tokens.is_empty());
        assert!(detail.tokens_error.is_some_and(|error| error.starts_with("after the stub's parameter list: ")));
    }
}

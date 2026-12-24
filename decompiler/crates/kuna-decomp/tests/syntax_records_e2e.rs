//! The syntax a plain-text C render keeps (`kuna_syntaxtree`), on real corpus
//! functions: the kept text is the C `print_c` returns; every node's parent
//! is an earlier operator; the writes lie in the text in order, and the ones
//! a leaf owns spell it; the groups nest; every variable the render declared
//! is named in the C, each parameter in the prototype, and has a key no other
//! has, or the reason it has none; and the trees hold the expressions the
//! datatests expect, with the ops and values behind them.
//!
//! These tests require the built SLEIGH fixtures. They bootstrap the
//! datatests as the console does, with the compiler and processor specs and
//! the register names, and apply each script's options; the script's other
//! commands are not replayed, so a parameter keeps the engine's name.

use std::path::PathBuf;
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::error::{KunaError, KunaResult};
use kuna_base::marshal::IdRegistry;
use kuna_base::space::AddrSpaceManager;
use kuna_base::xml::{DocumentStorage, Element};

use kuna_decomp::architecture::Architecture;
use kuna_decomp::decompile_drive::{decompile_func, print_c};
use kuna_decomp::kuna_syntaxtree::{self, Document, Event, Home, Node, NodeKind};
use kuna_decomp::kuna_variablekeys::{KeyStorage, VariableKey};
use kuna_decomp::options::{register_option_elements, OptionDatabase, KUNA_OPTION_NAMES};
use kuna_decomp::sleigh_arch::{register_sleigh_arch_ids, LanguageDatabase};
use kuna_decomp::xml_arch::{XmlArchitecture, XmlArchitectureCapability};

use kuna_sleigh::loadimage::LoadImage;
use kuna_sleigh::loadimage_xml::register_loadimage_xml_ids;
use kuna_sleigh::translate::register_translate_ids;

use kuna_num::opcodes::OpCode;

/// The datatests `decompile_e2e.rs` decompiles, one per architecture, and
/// `divopt`, whose functions divide by constants.
const FIXTURES: &[&str] = &["boolless", "ccmp", "gp", "lzcount", "condexesub", "divopt"];

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

/// One `<symbol>` function of a `<binaryimage>`.
struct SymbolFn {
    name: String,
    space: String,
    offset: u64,
}

struct DataTest {
    binaryimage: Rc<Element>,
    arch_id: String,
    symbols: Vec<SymbolFn>,
    /// The script's `option NAME P1 P2 P3` commands.
    options: Vec<[String; 4]>,
}

fn parse_u64(s: &str) -> u64 {
    let s = s.trim();
    match s.strip_prefix("0x") {
        Some(hex) => u64::from_str_radix(hex, 16).unwrap_or(0),
        None => s.parse().unwrap_or(0),
    }
}

fn find_named(el: &Rc<Element>, name: &str, out: &mut Vec<Rc<Element>>) {
    if el.get_name() == name {
        out.push(Rc::clone(el));
    }
    for c in el.get_children() {
        find_named(c, name, out);
    }
}

fn attr(el: &Element, name: &str) -> Option<String> {
    el.get_attribute_value(name).ok().map(|b| String::from_utf8_lossy(b).into_owned())
}

/// A script line `option NAME P1 P2 P3`, its parameters empty when absent.
fn option(text: &str) -> Option<[String; 4]> {
    let mut words = text.split_whitespace();
    if words.next()? != "option" {
        return None;
    }
    let name = words.next()?.to_string();
    let mut next = || words.next().unwrap_or_default().to_string();
    Some([name, next(), next(), next()])
}

fn parse_datatest(stem: &str) -> Result<DataTest, String> {
    let path = repo_root().join("tests/datatests").join(format!("{stem}.xml"));
    let xml = std::fs::read(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
    parse_image(stem, &xml)
}

fn parse_image(stem: &str, xml: &[u8]) -> Result<DataTest, String> {
    let mut store = DocumentStorage::new();
    let root = store.parse_document(xml).map_err(|e| format!("parse {stem}: {e}"))?.get_root().clone();
    let mut images = Vec::new();
    find_named(&root, "binaryimage", &mut images);
    let binaryimage = images.into_iter().next().ok_or("no <binaryimage>")?;
    let arch_id = attr(&binaryimage, "arch").ok_or("<binaryimage> has no arch")?;
    let mut found = Vec::new();
    find_named(&binaryimage, "symbol", &mut found);
    let symbols = found
        .iter()
        .filter_map(|s| {
            Some(SymbolFn { name: attr(s, "name")?, space: attr(s, "space")?, offset: parse_u64(&attr(s, "offset")?) })
        })
        .collect();
    let mut coms = Vec::new();
    find_named(&root, "com", &mut coms);
    let options = coms.iter().filter_map(|com| option(&String::from_utf8_lossy(com.get_content()))).collect();
    Ok(DataTest { binaryimage, arch_id, symbols, options })
}

/// A load image that reads nothing, replaced by the datatest's own.
struct DummyImg;
impl LoadImage for DummyImg {
    fn get_file_name(&self) -> &str {
        "dummy"
    }
    fn load_fill(&mut self, _ptr: &mut [u8], _addr: &Address) -> KunaResult<()> {
        Err(KunaError::data_unavail("dummy"))
    }
    fn get_arch_type(&self) -> Vec<u8> {
        Vec::new()
    }
    fn adjust_vma(&mut self, _adjust: i64) {}
}

fn build_registry() -> IdRegistry {
    let mut registry = IdRegistry::with_base_ids();
    register_translate_ids(&mut registry);
    register_sleigh_arch_ids(&mut registry);
    register_loadimage_xml_ids(&mut registry);
    register_option_elements(&mut registry);
    registry
}

/// The datatest's architecture, ready to decompile, set up as the console's
/// engine is: the register names, and the compiler and processor specs, which
/// give the functions their prototypes. Then the script's options.
fn bootstrap(dt: &DataTest) -> Result<XmlArchitecture, String> {
    let root = repo_root();
    let registry = build_registry();
    let capability = XmlArchitectureCapability::new();
    let mut arch = capability.build_architecture("datatest", "");
    arch.build_loader(Rc::clone(&dt.binaryimage)).map_err(|e| format!("build_loader: {e}"))?;
    let mut db = LanguageDatabase::new();
    db.scan_for_sleigh_directories(root.join("specs").to_str().unwrap());
    db.get_descriptions(&registry).map_err(|e| format!("collect ldefs: {e}"))?;
    arch.sleigh_mut().set_archid(&dt.arch_id);
    arch.sleigh_mut().resolve_architecture(&db, &dt.arch_id).map_err(|e| format!("resolve_architecture: {e}"))?;
    if arch.sleigh().language_index() < 0 {
        return Err("language index unresolved".to_string());
    }
    let specs = arch.sleigh().build_spec_file(&db).map_err(|e| format!("build_spec_file: {e}"))?;
    let resolved_sla = specs.slafile.ok_or("build_spec_file resolved no .sla")?;
    let sla = std::fs::read(&resolved_sla).map_err(|e| format!("read sla: {e}"))?;
    arch.sleigh_mut().build_translator(Box::new(DummyImg), &sla).map_err(|e| format!("build_translator: {e}"))?;
    let base = arch.sleigh_mut().base_mut().ok_or("no Architecture base after build_translator")?;
    base.translate_mut()
        .as_sleigh_mut()
        .ok_or("a standalone Sleigh engine")?
        .install_register_lookup()
        .map_err(|e| format!("install_register_lookup: {e}"))?;
    if let Ok(cspec) = std::fs::read(&specs.compilerfile) {
        base.set_cspec_xml(cspec);
    }
    if let Ok(pspec) = std::fs::read(&specs.processorfile) {
        base.set_pspec_xml(pspec);
    }
    base.init_post_engine().map_err(|e| format!("init_post_engine: {e}"))?;
    let manager_ptr: *const AddrSpaceManager = arch.sleigh().base().unwrap().manage();
    // SAFETY: the manager lives inside `arch` and outlives the open() call; the
    // borrow ends before any `&mut` use of `arch` (as in decompile_e2e.rs).
    arch.open_image(unsafe { &*manager_ptr }, &registry).map_err(|e| format!("open_image: {e}"))?;
    let img = arch.take_loader().ok_or("loader vanished after open")?;
    let base = arch.sleigh_mut().base_mut().ok_or("no Architecture base after open")?;
    base.set_loader(Box::new(img));
    apply_options(base, dt, &registry);
    Ok(arch)
}

/// The script's options, set on the architecture as the console's `option`
/// command sets them: Kuna's own by name, upstream's through the option
/// database.
fn apply_options(arch: &mut Architecture, dt: &DataTest, registry: &IdRegistry) {
    let options = OptionDatabase::new();
    for [name, p1, p2, p3] in &dt.options {
        let set = if KUNA_OPTION_NAMES.contains(&name.as_str()) {
            arch.set_kuna_option(name, p1)
        } else {
            let id = registry.find_element(name, 0);
            assert!(id != 0, "the option `{name}` is not registered");
            options.set(arch, id, p1, p2, p3)
        };
        set.unwrap_or_else(|e| panic!("option {name} {p1} {p2} {p3}: {e}"));
    }
}

/// Whether `name` stands in `text` as a whole identifier.
fn names(text: &str, name: &str) -> bool {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    text.match_indices(name).any(|(at, _)| {
        !text[..at].chars().next_back().is_some_and(word) && !text[at + name.len()..].chars().next().is_some_and(word)
    })
}

/// The kept syntax of one function holds together against its printed C.
fn check(at: &str, doc: &Document, c: &str) {
    assert_eq!(doc.text, c, "{at}: the kept text is the printed C");
    let op = |index: Option<u32>| index.is_none_or(|index| (index as usize) < doc.ops.len());
    for (index, node) in doc.nodes.iter().enumerate() {
        assert!(op(node.op), "{at}: node {index} names an op the render did not keep");
        if let Some(parent) = node.parent {
            assert!((parent as usize) < index, "{at}: node {index}'s parent {parent} comes after it");
            assert!(
                matches!(doc.nodes[parent as usize].kind, NodeKind::Operator { .. }),
                "{at}: node {index}'s parent {parent} is a leaf"
            );
        }
    }
    let mut spelled = vec![String::new(); doc.nodes.len()];
    let mut groups = Vec::new();
    let mut last_end = 0;
    for event in &doc.events {
        match *event {
            Event::Write { start, end, node, within, op: write_op, .. } => {
                assert!(op(write_op), "{at}: a write names an op the render did not keep");
                assert!(last_end <= start && start < end, "{at}: the write {start}..{end} is out of order");
                last_end = end;
                let written = doc.text.get(start as usize..end as usize).unwrap_or_else(|| panic!("{at}: a write past the text"));
                for owner in [node, within].into_iter().flatten() {
                    assert!((owner as usize) < doc.nodes.len(), "{at}: a write names a node the render did not keep");
                }
                if let Some(node) = node {
                    spelled[node as usize].push_str(written);
                }
            }
            Event::Open { group, op: group_op } => {
                assert!(op(group_op), "{at}: a group names an op the render did not keep");
                groups.push(group);
            }
            Event::Close { group } => {
                assert_eq!(groups.pop(), Some(group), "{at}: a group closes that is not the innermost open");
            }
        }
    }
    assert!(groups.is_empty(), "{at}: the groups {groups:?} never close");
    for (node, spelled) in doc.nodes.iter().zip(&spelled) {
        if let NodeKind::Leaf { text, .. } = &node.kind {
            assert!(spelled.contains(text.trim()), "{at}: leaf {text:?} is written as {spelled:?}");
        }
    }
    // The prototype is the C before the body's brace.
    let prototype = c.split('{').next().unwrap_or_default();
    for declared in &doc.declared {
        let place = if declared.param.is_some() { prototype } else { c };
        assert!(names(place, &declared.name), "{at}: {} is declared where the C does not name it", declared.name);
    }
    // A key names one variable; without one, the record says why.
    let mut keys = Vec::new();
    for declared in &doc.declared {
        match &declared.key {
            Ok(key) => {
                assert!(!keys.contains(&key), "{at}: two variables have the key {key}");
                keys.push(key);
            }
            Err(why) => assert!(!why.is_empty(), "{at}: {} has no key and no reason", declared.name),
        }
    }
}

/// The checked syntax of each function of `dt` that decompiles, by
/// `<stem>:<function>`.
fn kept_syntax(stem: &str, dt: &DataTest) -> Vec<(String, Document)> {
    let mut kept = Vec::new();
    let mut xarch = bootstrap(dt).expect("bootstrap the datatest");
    for sym in &dt.symbols {
        let base = xarch.sleigh_mut().base_mut().expect("an Architecture base");
        let Some(space) = base.manage().get_space_by_name(&sym.space).map(Rc::clone) else {
            continue;
        };
        // A symbol outside the image, such as a callee, does not decompile.
        let Ok(fd) = decompile_func(base, &sym.name, Address::new(space, sym.offset), 0) else {
            continue;
        };
        kuna_syntaxtree::keep(true);
        let c = print_c(base, &fd);
        kuna_syntaxtree::keep(false);
        let at = format!("{stem}:{}", sym.name);
        let doc = kuna_syntaxtree::take()
            .remove(&fd.get_address().get_offset())
            .unwrap_or_else(|| panic!("{at}: the render is kept"));
        check(&at, &doc, &c);
        kept.push((at, doc));
    }
    kept
}

#[test]
fn the_kept_syntax_of_corpus_functions_is_their_printed_c() {
    let mut kept = Vec::new();
    for stem in FIXTURES {
        let dt = parse_datatest(stem).expect("parse the datatest");
        kept.extend(kept_syntax(stem, &dt));
    }
    let names: Vec<&str> = kept.iter().map(|(at, _)| at.as_str()).collect();
    eprintln!("checked: {names:?}");
    assert!(kept.len() >= 5, "expected >= 5 corpus functions checked, got {names:?}");
    let doc = |at: &str| {
        kept.iter().find(|(name, _)| name == at).map(|(_, doc)| doc).unwrap_or_else(|| panic!("{at} is not checked"))
    };
    let boolless = doc("boolless:boolless");
    eprintln!("--- boolless:boolless ---\n{}\n{}", boolless.text, tree(boolless));
    // The datatest's `if (dat_52 <= 10)`: the comparison's op and operands.
    assert!(
        holds(boolless, "<=", OpCode::CPUI_INT_LESSEQUAL, Some("dat_52"), "10", 10),
        "boolless: no `dat_52 <= 10` over INT_LESSEQUAL:\n{}\n{}",
        boolless.text,
        tree(boolless)
    );
    // `*a0 = *a0 / 81;`, the division divopt's script expects, rebuilt from a
    // multiply by its reciprocal: the 81 is the INT_DIV's operand.
    let divoptu = doc("divopt:divoptu");
    assert!(
        holds(divoptu, "/", OpCode::CPUI_INT_DIV, None, "81", 81),
        "divoptu: no `/ 81` over INT_DIV:\n{}\n{}",
        divoptu.text,
        tree(divoptu)
    );
}

/// Three x86-64 functions whose keys are easy to get wrong.
///
/// `chain` reads its parameter from RDI once, then walks in RDI a list that comes
/// in R10, which passes no parameter: `mov rax, [rdi]; test r10, r10; je out;
/// mov rdi, r10; loop: add rax, [rdi + 8]; mov rdi, [rdi]; test rdi, rdi; jne
/// loop; out: ret`. `buffer` hands a buffer it reaches only by its address to its
/// second parameter: `sub rsp, 0x48; mov rdi, rsp; call rsi; add rsp, 0x48; ret`.
/// `product` takes two doubles, in registers the specification spells in mixed
/// case (`XMM0_Qa`): `mulsd xmm0, xmm1; ret`.
const KEYS: &str = r#"<decompilertest><binaryimage arch="x86:LE:64:default:gcc">
<bytechunk space="ram" offset="0x100000" readonly="true">
488b074d85d2740f4c89d748034708488b3f4885ff75f4c3
</bytechunk>
<bytechunk space="ram" offset="0x100020" readonly="true">
4883ec484889e7ffd64883c448c3
</bytechunk>
<bytechunk space="ram" offset="0x100040" readonly="true">
f20f59c1c3
</bytechunk>
<symbol space="ram" offset="0x100000" name="chain"/>
<symbol space="ram" offset="0x100020" name="buffer"/>
<symbol space="ram" offset="0x100040" name="product"/>
</binaryimage></decompilertest>"#;

#[test]
fn a_key_names_the_declared_variable_and_no_other() {
    let dt = parse_image("keys", KEYS.as_bytes()).expect("parse the image");
    let kept = kept_syntax("keys", &dt);
    let [(_, chain), (_, buffer), (_, product)] = &kept[..] else { panic!("the three functions decompile") };
    let register = |name: &str| Home::Register(name.to_string());
    let declared = |doc: &Document, home: Home, param: bool| {
        let mut found = doc.declared.iter().filter(|d| d.param.is_some() == param && d.homes.contains(&home));
        found.next().unwrap_or_else(|| panic!("nothing is declared in {home:?}:\n{}", doc.text)).key.clone()
    };
    // Nothing in `chain` writes its parameter, so a key with a definition would
    // name the local that RDI holds later.
    let parameter = declared(chain, register("rdi"), true);
    assert!(!matches!(&parameter, Ok(key) if key.defined_at.is_some()), "{parameter:?}:\n{}", chain.text);
    // No instruction of `buffer` writes either variable: a callee may.
    let undefined = |storage| -> Result<VariableKey, String> { Ok(VariableKey { storage, defined_at: None }) };
    assert_eq!(declared(buffer, register("rsi"), true), undefined(KeyStorage::Register("rsi".to_string())));
    assert_eq!(declared(buffer, Home::Stack(-0x48), false), undefined(KeyStorage::Stack(-0x48)));
    let factor = declared(product, register("xmm1_qa"), true);
    assert_eq!(factor, undefined(KeyStorage::Register("xmm1_qa".to_string())));
}

/// The operands of node `index`, in order.
fn operands(doc: &Document, index: usize) -> Vec<&Node> {
    doc.nodes.iter().filter(|node| node.parent.is_some_and(|parent| parent as usize == index)).collect()
}

/// A leaf's text and the constant it prints; `None` for an operator.
fn leaf(node: &Node) -> Option<(&str, Option<u64>)> {
    match &node.kind {
        NodeKind::Leaf { text, value, .. } => Some((text.as_str(), value.and_then(|value| value.constant))),
        NodeKind::Operator { .. } => None,
    }
}

/// Whether `doc` holds the binary operator `token` for an op of `opcode`,
/// whose second operand is a leaf spelled `text` that prints the constant
/// `value` and, with `first`, whose first operand is a leaf spelled so.
fn holds(doc: &Document, token: &str, opcode: OpCode, first: Option<&str>, text: &str, value: u64) -> bool {
    doc.nodes.iter().enumerate().any(|(index, node)| {
        let NodeKind::Operator { print1, .. } = node.kind else {
            return false;
        };
        let operands = operands(doc, index);
        print1 == token
            && node.op.is_some_and(|op| doc.ops[op as usize].opcode == opcode)
            && operands.len() == 2
            && first.is_none_or(|first| leaf(operands[0]).is_some_and(|(spelled, _)| spelled == first))
            && leaf(operands[1]) == Some((text, Some(value)))
    })
}

/// The nodes of `doc`, one per line, indented under their operator, each
/// operator with the opcode of its op.
fn tree(doc: &Document) -> String {
    let mut depth = vec![0usize; doc.nodes.len()];
    let mut out = String::new();
    for (index, node) in doc.nodes.iter().enumerate() {
        depth[index] = node.parent.map_or(0, |parent| depth[parent as usize] + 1);
        let what = match &node.kind {
            NodeKind::Operator { print1, print2, .. } => {
                let opcode = node.op.map(|op| doc.ops[op as usize].opcode);
                format!("operator {:?} {opcode:?}", format!("{print1}{print2}"))
            }
            NodeKind::Leaf { text, value: Some(value), .. } => format!("leaf {text:?} {value:?}"),
            NodeKind::Leaf { text, .. } => format!("leaf {text:?}"),
        };
        out.push_str(&format!("{:indent$}{index}: {what}\n", "", indent = 2 * depth[index]));
    }
    out
}

//! Versioned worker records, independent of process scheduling.
//!
//! Specs carry the parent's resolved inventory. Results use length-prefixed,
//! little-endian frames flushed per function; decoding retains the complete
//! prefix when a worker dies mid-write.

use std::io::{BufWriter, Write};

use kuna_console::engine::{EntryProvenance, NameOrigin, NameSource, ObjectLocation};
use kuna_console::project::FuncResult;
use kuna_decomp::decompile_drive::{GlobalInfo, LineMapping, TypeInfo, VarInfo};
use kuna_decomp::kuna_structsynth::shard::FunctionRecord;
use kuna_decomp::kuna_flowgraph::{EdgeKind, Exit, FlowBlock, FlowGraph};

use super::TargetSpec;

const SPEC_MAGIC: &[u8; 12] = b"KUNAJOBSPEC4";
pub(super) const RESULT_MAGIC: &[u8; 12] = b"KUNAJOBRES25";

/// Result-stream frame kinds.  The envelope is what lets a truncated tail be
/// dropped rather than guessed.
const FRAME_RESULT: u8 = 1;
/// The chunk position of the function a worker is starting, from a worker that
/// holds its records back until the chunk's convergence sweep has run: its only
/// sign of progress, and what names the function it was on if it dies.
const FRAME_BEGIN: u8 = 2;

// --- wire primitives ---------------------------------------------------------

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    put_u32(out, s.len() as u32);
    out.extend_from_slice(s.as_bytes());
}

fn put_opt_str(out: &mut Vec<u8>, s: Option<&str>) {
    match s {
        Some(s) => {
            out.push(1);
            put_str(out, s);
        }
        None => out.push(0),
    }
}

fn put_u64s(out: &mut Vec<u8>, values: &[u64]) {
    put_u32(out, values.len() as u32);
    for &v in values {
        put_u64(out, v);
    }
}

fn put_object_location(out: &mut Vec<u8>, location: Option<&ObjectLocation>) {
    match location {
        Some(location) => {
            out.push(1);
            put_u64(out, location.section_index as u64);
            put_str(out, &location.section);
            put_u64(out, location.offset);
        }
        None => out.push(0),
    }
}

fn provenance_code(p: EntryProvenance) -> u8 {
    match p {
        EntryProvenance::Mapped => 0,
        EntryProvenance::DefinedObject => 1,
        EntryProvenance::UndefinedExternal => 2,
    }
}

fn provenance_of(code: u8) -> Option<EntryProvenance> {
    match code {
        0 => Some(EntryProvenance::Mapped),
        1 => Some(EntryProvenance::DefinedObject),
        2 => Some(EntryProvenance::UndefinedExternal),
        _ => None,
    }
}

fn source_code(source: NameSource) -> u8 {
    match source {
        NameSource::SymbolTable => 1,
        NameSource::OrdinalTable => 2,
        NameSource::DebugInfo => 3,
        NameSource::RuntimeMetadata => 4,
        NameSource::Signature => 5,
        NameSource::KnownBody => 6,
        NameSource::Composed => 7,
        NameSource::Placeholder => 8,
        NameSource::Declared => 9,
        NameSource::LcMainConvention => 10,
    }
}

fn source_of(code: u8) -> Option<NameSource> {
    match code {
        1 => Some(NameSource::SymbolTable),
        2 => Some(NameSource::OrdinalTable),
        3 => Some(NameSource::DebugInfo),
        4 => Some(NameSource::RuntimeMetadata),
        5 => Some(NameSource::Signature),
        6 => Some(NameSource::KnownBody),
        7 => Some(NameSource::Composed),
        8 => Some(NameSource::Placeholder),
        9 => Some(NameSource::Declared),
        10 => Some(NameSource::LcMainConvention),
        _ => None,
    }
}

/// `0` for none, else the source's code and the raw spelling.
fn put_origin(out: &mut Vec<u8>, origin: Option<&NameOrigin>) {
    match origin {
        Some(origin) => {
            out.push(source_code(origin.source));
            put_opt_str(out, origin.raw.as_deref());
        }
        None => out.push(0),
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(n)?;
        let out = self.bytes.get(self.pos..end)?;
        self.pos = end;
        Some(out)
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    fn i64(&mut self) -> Option<i64> {
        Some(i64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    /// A count read off the wire is untrusted: reserve for it only as far as the
    /// bytes actually left could possibly justify (the smallest element any
    /// count here governs is a 4-byte length prefix), so a corrupt frame cannot
    /// turn into a multi-hundred-gigabyte allocation.
    fn sized<T>(&self, count: usize) -> Vec<T> {
        Vec::with_capacity(count.min((self.bytes.len() - self.pos) / 4))
    }

    fn string(&mut self) -> Option<String> {
        let n = self.u32()? as usize;
        String::from_utf8(self.take(n)?.to_vec()).ok()
    }

    fn opt_string(&mut self) -> Option<Option<String>> {
        match self.u8()? {
            0 => Some(None),
            1 => Some(Some(self.string()?)),
            _ => None,
        }
    }

    fn u64s(&mut self) -> Option<Vec<u64>> {
        let n = self.u32()? as usize;
        let mut out = self.sized(n);
        for _ in 0..n {
            out.push(self.u64()?);
        }
        Some(out)
    }

    fn origin(&mut self) -> Option<Option<NameOrigin>> {
        match self.u8()? {
            0 => Some(None),
            code => {
                let source = source_of(code)?;
                Some(Some(NameOrigin { source, raw: self.opt_string()? }))
            }
        }
    }

    fn object_location(&mut self) -> Option<Option<ObjectLocation>> {
        match self.u8()? {
            0 => Some(None),
            1 => Some(Some(ObjectLocation {
                section_index: self.u64()? as usize,
                section: self.string()?,
                offset: self.u64()?,
            })),
            _ => None,
        }
    }
}

// --- chunk spec (parent → worker) --------------------------------------------

pub(super) fn encode_spec(targets: &[TargetSpec]) -> Vec<u8> {
    let mut out = Vec::with_capacity(64 * targets.len() + SPEC_MAGIC.len() + 4);
    out.extend_from_slice(SPEC_MAGIC);
    put_u32(&mut out, targets.len() as u32);
    for t in targets {
        put_u64(&mut out, t.addr);
        put_str(&mut out, &t.space);
        put_str(&mut out, &t.name);
        put_u32(&mut out, t.aliases.len() as u32);
        for a in &t.aliases {
            put_str(&mut out, a);
        }
        put_u64(&mut out, t.size);
        put_object_location(&mut out, t.object_location.as_ref());
        out.push(provenance_code(t.provenance));
        put_opt_str(&mut out, t.binding.as_deref());
        put_origin(&mut out, t.origin.as_ref());
        put_opt_str(&mut out, t.import.as_deref());
        match &t.synth {
            Some(answers) => {
                out.push(1);
                put_u32(&mut out, answers.len() as u32);
                for a in answers {
                    put_opt_str(&mut out, a.as_deref());
                }
            }
            None => out.push(0),
        }
    }
    out
}

/// Decode a worker's chunk spec (the worker side of [`encode_spec`]).
pub(crate) fn read_spec(path: &str) -> Result<Vec<TargetSpec>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read chunk spec {path}: {e}"))?;
    decode_spec(&bytes).ok_or_else(|| format!("malformed chunk spec {path}"))
}

pub(super) fn decode_spec(bytes: &[u8]) -> Option<Vec<TargetSpec>> {
    let mut r = Reader { bytes, pos: 0 };
    if r.take(SPEC_MAGIC.len())? != SPEC_MAGIC {
        return None;
    }
    let n = r.u32()? as usize;
    let mut out = r.sized(n);
    for _ in 0..n {
        let addr = r.u64()?;
        let space = r.string()?;
        let name = r.string()?;
        let na = r.u32()? as usize;
        let mut aliases = r.sized(na);
        for _ in 0..na {
            aliases.push(r.string()?);
        }
        let size = r.u64()?;
        let object_location = r.object_location()?;
        let provenance = provenance_of(r.u8()?)?;
        let binding = r.opt_string()?;
        let origin = r.origin()?;
        let import = r.opt_string()?;
        let synth = match r.u8()? {
            0 => None,
            1 => {
                let n = r.u32()? as usize;
                let mut answers = r.sized(n);
                for _ in 0..n {
                    answers.push(r.opt_string()?);
                }
                Some(answers)
            }
            _ => return None,
        };
        out.push(TargetSpec {
            addr,
            space,
            name,
            aliases,
            size,
            object_location,
            provenance,
            binding,
            origin,
            import,
            synth,
        });
    }
    Some(out)
}

// --- result stream (worker → parent) -----------------------------------------

/// A worker's incremental result writer: one length-prefixed frame per function,
/// flushed as it is produced so a worker killed mid-chunk still delivers every
/// function it had finished.
pub(crate) struct ResultWriter {
    out: BufWriter<std::fs::File>,
}

impl ResultWriter {
    pub(crate) fn create(path: &str) -> Result<Self, String> {
        let file = std::fs::File::create(path)
            .map_err(|e| format!("cannot create worker result file {path}: {e}"))?;
        let mut out = BufWriter::new(file);
        out.write_all(RESULT_MAGIC).map_err(|e| format!("worker result write failed: {e}"))?;
        Ok(Self { out })
    }

    pub(crate) fn push(&mut self, r: &FuncResult) -> Result<(), String> {
        self.frame(FRAME_RESULT, &encode_result(r))
    }

    /// Say which function of the chunk this worker starts on ([`FRAME_BEGIN`]).
    pub(crate) fn begin(&mut self, position: usize) -> Result<(), String> {
        self.frame(FRAME_BEGIN, &(position as u32).to_le_bytes())
    }

    fn frame(&mut self, kind: u8, body: &[u8]) -> Result<(), String> {
        let mut frame = Vec::with_capacity(body.len() + 5);
        frame.push(kind);
        put_u32(&mut frame, body.len() as u32);
        frame.extend_from_slice(body);
        self.out.write_all(&frame).map_err(|e| format!("worker result write failed: {e}"))?;
        self.out.flush().map_err(|e| format!("worker result flush failed: {e}"))
    }
}

/// One result's record body, as a result frame carries it; [`decode_result`]
/// reads it back.
pub(crate) fn encode_result(r: &FuncResult) -> Vec<u8> {
    let mut body = Vec::with_capacity(256);
    put_u64(&mut body, r.address);
    put_u64(&mut body, r.byte_address);
    body.extend_from_slice(&r.size.to_le_bytes());
    put_str(&mut body, &r.name);
    put_opt_str(&mut body, r.code.as_deref());
    put_opt_str(&mut body, r.error.as_deref());
    put_opt_str(&mut body, r.proto.as_deref());
    put_opt_str(&mut body, r.emitted_c_name.as_deref());
    put_object_location(&mut body, r.object_location.as_ref());
    put_u32(&mut body, r.aliases.len() as u32);
    for a in &r.aliases {
        put_str(&mut body, a);
    }
    put_u32(&mut body, r.line_mappings.len() as u32);
    for m in &r.line_mappings {
        put_u64(&mut body, m.line_number as u64);
        put_u64s(&mut body, &m.addresses);
    }
    put_u32(&mut body, r.variables.len() as u32);
    for v in &r.variables {
        put_str(&mut body, &v.name);
        put_str(&mut body, &v.type_name);
        body.push(u8::from(v.is_param) | (u8::from(v.split_piece) << 1));
        match v.arg_index {
            Some(i) => {
                body.push(1);
                put_u64(&mut body, i as u64);
            }
            None => body.push(0),
        }
        match v.stack_offset {
            Some(o) => {
                body.push(1);
                body.extend_from_slice(&o.to_le_bytes());
            }
            None => body.push(0),
        }
        body.extend_from_slice(&v.size.to_le_bytes());
        put_u32(&mut body, v.line_numbers.len() as u32);
        for &n in &v.line_numbers {
            put_u64(&mut body, n as u64);
        }
        put_u64s(&mut body, &v.addresses);
    }
    // (kuna `structdefs`) The recovered type definitions travel with the
    // record: a pooled worker renders the C, so the parent has no `Funcdata`
    // left to re-derive them from.
    put_u32(&mut body, r.types.len() as u32);
    for t in &r.types {
        put_str(&mut body, &t.name);
        put_str(&mut body, &t.definition);
        body.extend_from_slice(&t.size.to_le_bytes());
    }
    put_u32(&mut body, r.stack_objects.len() as u32);
    for object in &r.stack_objects {
        put_str(&mut body, &object.id);
        put_str(&mut body, &object.name);
        body.extend_from_slice(&object.stack_offset.to_le_bytes());
        body.extend_from_slice(&object.size.to_le_bytes());
        body.push(u8::from(object.defined));
        put_u32(&mut body, object.uses.len() as u32);
        for use_ in &object.uses {
            put_u64(&mut body, use_.address);
            body.extend_from_slice(&use_.slot.to_le_bytes());
            put_str(&mut body, &use_.type_name);
        }
    }
    // (kuna `globalref`) The globals the body names by address, for the
    // project header the parent writes.
    put_u32(&mut body, r.globals.len() as u32);
    for g in &r.globals {
        put_u64(&mut body, g.address);
        put_str(&mut body, &g.name);
        put_str(&mut body, &g.declaration);
        body.extend_from_slice(&g.size.to_le_bytes());
        body.push(
            u8::from(g.unknown)
                | u8::from(g.direct) << 1
                | u8::from(g.aggregate) << 2
                | u8::from(g.elem) << 3
                | u8::from(g.integer) << 4
                | u8::from(g.space.is_some()) << 5,
        );
        if let Some(space) = &g.space {
            put_str(&mut body, &space.name);
            put_u32(&mut body, space.unit);
        }
    }
    put_u32(&mut body, r.viewed_records.len() as u32);
    for name in &r.viewed_records {
        put_str(&mut body, name);
    }
    put_u64s(&mut body, &r.callee_hints);
    put_u32(&mut body, r.ranges.len() as u32);
    for &(start, end) in &r.ranges {
        put_u64(&mut body, start);
        put_u64(&mut body, end);
    }
    // (kuna `flowgraph`) The instruction-level graph of the decompile's flow.
    match &r.flow {
        Some(graph) => {
            body.push(1);
            put_flow(&mut body, graph);
        }
        None => body.push(0),
    }
    match &r.synth {
        Some(record) => {
            body.push(1);
            record.encode(&mut body);
        }
        None => body.push(0),
    }
    put_pointerargs(&mut body, r.pointerargs.as_ref());
    put_warnings(&mut body, &r.warnings);
    put_u32(&mut body, r.call_declarations.len() as u32);
    for declaration in &r.call_declarations { put_str(&mut body, declaration); }
    put_u32(&mut body, r.registers.len() as u32);
    for register in &r.registers {
        put_str(&mut body, &register.name);
        put_u32(&mut body, register.size);
        put_str(&mut body, &register.declaration);
    }
    put_u32(&mut body, r.callwide_prototypes.len() as u32);
    for contract in &r.callwide_prototypes {
        put_str(&mut body, &contract.name);
        put_u64(&mut body, contract.entry);
        body.push(u8::from(contract.signed));
        put_u32(&mut body, contract.inputs.len() as u32);
        for signed in &contract.inputs { body.push(u8::from(*signed)); }
        body.push(u8::from(contract.definition));
    }
    put_detail(&mut body, r.detail.as_deref());
    body.push(u8::from(r.stdarg));
    body.push(match r.input_locked {
        None => 0,
        Some(false) => 1,
        Some(true) => 2,
    });
    if let Some(facts) = &r.android_calls {
        serde_json::to_writer(&mut body, facts).expect("Android call facts serialize into a Vec");
    }
    body
}

/// (kuna `flowgraph`) A flow graph: its instructions as address and length,
/// then each block's bounds, exit and edges, the kinds as one byte each.
fn put_flow(body: &mut Vec<u8>, graph: &FlowGraph) {
    put_u32(body, graph.instructions.len() as u32);
    for &(at, len) in &graph.instructions {
        put_u64(body, at);
        put_u32(body, len);
    }
    put_u32(body, graph.blocks.len() as u32);
    for block in &graph.blocks {
        put_u64(body, block.start);
        put_u64(body, block.end);
        body.push(match block.exit {
            None => 0,
            Some(Exit::Return) => 1,
            Some(Exit::Halt) => 2,
            Some(Exit::Undecoded) => 3,
            Some(Exit::Unresolved) => 4,
        });
        put_u32(body, block.edges.len() as u32);
        for &(to, kind) in &block.edges {
            put_u64(body, to);
            body.push(match kind {
                None => 0,
                Some(EdgeKind::True) => 1,
                Some(EdgeKind::False) => 2,
                Some(EdgeKind::Unconditional) => 3,
                Some(EdgeKind::Indirect) => 4,
            });
        }
    }
}

fn read_flow(r: &mut Reader<'_>) -> Option<FlowGraph> {
    let count = r.u32()? as usize;
    let mut instructions = r.sized(count);
    for _ in 0..count {
        instructions.push((r.u64()?, r.u32()?));
    }
    let count = r.u32()? as usize;
    let mut blocks = r.sized(count);
    for _ in 0..count {
        let start = r.u64()?;
        let end = r.u64()?;
        let exit = match r.u8()? {
            0 => None,
            1 => Some(Exit::Return),
            2 => Some(Exit::Halt),
            3 => Some(Exit::Undecoded),
            4 => Some(Exit::Unresolved),
            _ => return None,
        };
        let edges_count = r.u32()? as usize;
        let mut edges = r.sized(edges_count);
        for _ in 0..edges_count {
            let to = r.u64()?;
            let kind = match r.u8()? {
                0 => None,
                1 => Some(EdgeKind::True),
                2 => Some(EdgeKind::False),
                3 => Some(EdgeKind::Unconditional),
                4 => Some(EdgeKind::Indirect),
                _ => return None,
            };
            edges.push((to, kind));
        }
        blocks.push(FlowBlock { start, end, edges, exit });
    }
    Some(FlowGraph { instructions, blocks })
}

/// A worker result file: every complete record, and the chunk position the
/// last [`FRAME_BEGIN`] named.
pub(super) struct Frames {
    pub(super) results: Vec<FuncResult>,
    pub(super) running: Option<usize>,
}

/// Decode every complete frame in a worker result file, ignoring a truncated
/// tail (a worker killed mid-write).  `None` only when the magic is absent.
pub(super) fn decode_results(bytes: &[u8]) -> Option<Frames> {
    let mut r = Reader { bytes, pos: 0 };
    if r.take(RESULT_MAGIC.len())? != RESULT_MAGIC {
        return None;
    }
    let mut out = Frames { results: Vec::new(), running: None };
    while let Some(kind) = r.u8() {
        let Some(len) = r.u32() else { break };
        let Some(body) = r.take(len as usize) else { break };
        match kind {
            FRAME_RESULT => match decode_result(body) {
                Some(rec) => out.results.push(rec),
                None => break,
            },
            FRAME_BEGIN => match <[u8; 4]>::try_from(body) {
                Ok(position) => out.running = Some(u32::from_le_bytes(position) as usize),
                Err(_) => break,
            },
            _ => break,
        }
    }
    Some(out)
}

/// Read one record body written by [`encode_result`]; `None` when it is not a
/// complete one.
pub(crate) fn decode_result(body: &[u8]) -> Option<FuncResult> {
    let mut r = Reader { bytes: body, pos: 0 };
    let address = r.u64()?;
    let byte_address = r.u64()?;
    let size = r.i64()?;
    let name = r.string()?;
    let code = r.opt_string()?;
    let error = r.opt_string()?;
    let proto = r.opt_string()?;
    let emitted_c_name = r.opt_string()?;
    let object_location = r.object_location()?;
    let na = r.u32()? as usize;
    let mut aliases = r.sized(na);
    for _ in 0..na {
        aliases.push(r.string()?);
    }
    let nm = r.u32()? as usize;
    let mut line_mappings = r.sized(nm);
    for _ in 0..nm {
        line_mappings.push(LineMapping {
            line_number: r.u64()? as usize,
            addresses: r.u64s()?,
        });
    }
    let nv = r.u32()? as usize;
    let mut variables = r.sized(nv);
    for _ in 0..nv {
        let vname = r.string()?;
        let type_name = r.string()?;
        let flags = r.u8()?;
        let (is_param, split_piece) = (flags & 1 != 0, flags & 2 != 0);
        let arg_index = match r.u8()? {
            0 => None,
            1 => Some(r.u64()? as usize),
            _ => return None,
        };
        let stack_offset = match r.u8()? {
            0 => None,
            1 => Some(r.i64()?),
            _ => return None,
        };
        let vsize = r.i64()?;
        let nl = r.u32()? as usize;
        let mut line_numbers = r.sized(nl);
        for _ in 0..nl {
            line_numbers.push(r.u64()? as usize);
        }
        let addresses = r.u64s()?;
        variables.push(VarInfo {
            name: vname,
            type_name,
            stack_offset,
            size: vsize,
            is_param,
            arg_index,
            line_numbers,
            addresses,
            split_piece,
        });
    }
    let nt = r.u32()? as usize;
    let mut types = r.sized(nt);
    for _ in 0..nt {
        let tname = r.string()?;
        let definition = r.string()?;
        let tsize = r.i64()?;
        types.push(TypeInfo { name: tname, definition, size: tsize });
    }
    let no = r.u32()? as usize;
    let mut stack_objects = r.sized(no);
    for _ in 0..no {
        let id = r.string()?;
        let name = r.string()?;
        let stack_offset = r.i64()?;
        let size = r.i64()?;
        let defined = match r.u8()? {
            0 => false,
            1 => true,
            _ => return None,
        };
        let nu = r.u32()? as usize;
        let mut uses = r.sized(nu);
        for _ in 0..nu {
            uses.push(kuna_decomp::kuna_stackobjectinfo::StackObjectUseInfo {
                address: r.u64()?,
                slot: r.u32()? as i32,
                type_name: r.string()?,
            });
        }
        stack_objects.push(kuna_decomp::kuna_stackobjectinfo::StackObjectInfo {
            id, name, stack_offset, size, defined, uses,
        });
    }
    let ng = r.u32()? as usize;
    let mut globals = r.sized(ng);
    for _ in 0..ng {
        let address = r.u64()?;
        let gname = r.string()?;
        let declaration = r.string()?;
        let gsize = r.i64()?;
        let bits = r.u8()?;
        let space = match bits & 32 != 0 {
            true => Some(kuna_decomp::kuna_dataspace::DataSpace { name: r.string()?, unit: r.u32()? }),
            false => None,
        };
        globals.push(GlobalInfo {
            address,
            name: gname,
            declaration,
            size: gsize,
            unknown: bits & 1 != 0,
            direct: bits & 2 != 0,
            aggregate: bits & 4 != 0,
            elem: bits & 8 != 0,
            integer: bits & 16 != 0,
            read_as: Vec::new(),
            space,
        });
    }
    let nv = r.u32()? as usize;
    let mut viewed_records = r.sized(nv);
    for _ in 0..nv {
        viewed_records.push(r.string()?);
    }
    let callee_hints = r.u64s()?;
    let nr = r.u32()? as usize;
    let mut ranges = r.sized(nr);
    for _ in 0..nr {
        ranges.push((r.u64()?, r.u64()?));
    }
    let flow = match r.u8()? {
        0 => None,
        1 => Some(std::sync::Arc::new(read_flow(&mut r)?)),
        _ => return None,
    };
    let synth = match r.u8()? {
        0 => None,
        1 => {
            let (record, consumed) = FunctionRecord::decode(&body[r.pos..])?;
            r.take(consumed)?;
            Some(record)
        }
        _ => return None,
    };
    let pointerargs = read_pointerargs(&mut r)?;
    let warnings = read_warnings(&mut r)?;
    let count = r.u32()? as usize;
    let mut call_declarations = r.sized(count);
    for _ in 0..count { call_declarations.push(r.string()?); }
    let count = r.u32()? as usize;
    let mut registers = r.sized(count);
    for _ in 0..count {
        let name = r.string()?;
        let size = r.u32()?;
        let declaration = r.string()?;
        registers.push(kuna_decomp::kuna_unitregisters::RegisterDecl { name, size, declaration });
    }
    let count = r.u32()? as usize;
    if count > 16_384 { return None; }
    let mut callwide_prototypes = r.sized(count);
    for _ in 0..count {
        let name = r.string()?;
        let entry = r.u64()?;
        let signed = match r.u8()? { 0 => false, 1 => true, _ => return None };
        let inputs = r.u32()? as usize;
        if inputs > 32 { return None; }
        let mut words = r.sized(inputs);
        for _ in 0..inputs {
            words.push(match r.u8()? { 0 => false, 1 => true, _ => return None });
        }
        let definition = match r.u8()? { 0 => false, 1 => true, _ => return None };
        callwide_prototypes.push(kuna_decomp::kuna_callwide::ExportPrototype {
            name, entry, signed, inputs: words, definition,
        });
    }
    let detail = read_detail(&mut r)?;
    let stdarg = match r.u8()? { 0 => false, 1 => true, _ => return None };
    let input_locked = match r.u8()? { 0 => None, 1 => Some(false), 2 => Some(true), _ => return None };
    let android_calls = if r.pos == body.len() {
        None
    } else {
        Some(Box::new(serde_json::from_slice(&body[r.pos..]).ok()?))
    };
    Some(FuncResult {
        android_calls,
        name,
        address,
        byte_address,
        size,
        code,
        error,
        proto,
        emitted_c_name,
        call_declarations,
        registers,
        callwide_prototypes,
        variables,
        stack_objects,
        types,
        globals,
        viewed_records,
        line_mappings,
        aliases,
        object_location,
        callee_hints,
        ranges,
        flow,
        synth,
        pointerargs,
        stdarg,
        input_locked,
        warnings,
        detail,
    })
}

fn put_entry(out: &mut Vec<u8>, entry: &kuna_decomp::kuna_pointerargs::Entry) {
    put_str(out, &entry.0);
    put_u64(out, entry.1);
}

fn put_storage(out: &mut Vec<u8>, storage: &kuna_decomp::kuna_pointerargs::Storage) {
    put_entry(out, &storage.0);
    out.extend_from_slice(&i64::from(storage.1).to_le_bytes());
}

fn put_pointerargs(out: &mut Vec<u8>, record: Option<&kuna_decomp::kuna_pointerargs::Record>) {
    let Some(record) = record else { out.push(0); return };
    out.push(1);
    put_entry(out, &record.entry);
    put_u32(out, record.parameters.len() as u32);
    for parameter in &record.parameters {
        match parameter {
            None => out.push(0),
            Some(parameter) => {
                out.push(1);
                put_storage(out, &parameter.storage);
                put_str(out, &parameter.spelling);
                out.push(kind_byte(parameter.kind));
            }
        }
    }
    put_u32(out, record.calls.len() as u32);
    for call in &record.calls {
        put_entry(out, &call.callee);
        put_u64(out, call.index as u64);
        put_storage(out, &call.storage);
        put_str(out, &call.actual);
        put_u64(out, call.position.line as u64);
        put_u64(out, call.position.column as u64);
        put_str(out, &call.expression);
        out.push(match call.site {
            kuna_decomp::kuna_pointerargs::Site::AddressOf => 0,
            kuna_decomp::kuna_pointerargs::Site::Value(kind) => 1 + kind_byte(kind),
            kuna_decomp::kuna_pointerargs::Site::ByteAddressOf => 0x80,
            kuna_decomp::kuna_pointerargs::Site::AddressNoCasts => 0x81,
            kuna_decomp::kuna_pointerargs::Site::UnionAddress => 0x82,
        });
    }
    put_u32(out, record.names.len() as u32);
    for name in &record.names {
        put_str(out, &name.text);
        put_u64(out, name.position.line as u64);
        put_u64(out, name.position.column as u64);
        match name.storage {
            Some(address) => {
                out.push(1);
                put_u64(out, address);
            }
            None => out.push(0),
        }
        match &name.declaration {
            Some(declaration) => {
                out.push(1);
                put_str(out, declaration);
            }
            None => out.push(0),
        }
    }
    // `bare` is the parent's: a worker reconciles nothing.
    put_u32(out, record.fields.len() as u32);
    for site in &record.fields {
        put_str(out, &site.record);
        put_str(out, &site.field);
        match &site.declaration {
            Some(declaration) => {
                out.push(1);
                put_str(out, declaration);
            }
            None => out.push(0),
        }
        put_u64(out, site.position.line as u64);
        put_u64(out, site.position.column as u64);
    }
}

fn kind_byte(kind: kuna_decomp::kuna_pointerargs::Kind) -> u8 {
    use kuna_decomp::kuna_pointerargs::Kind;
    match kind {
        Kind::BytePointer => 0,
        Kind::Pointer => 1,
        Kind::Integer => 2,
        Kind::IntegerPointer => 3,
    }
}

fn byte_kind(byte: u8) -> Option<kuna_decomp::kuna_pointerargs::Kind> {
    use kuna_decomp::kuna_pointerargs::Kind;
    match byte {
        0 => Some(Kind::BytePointer),
        1 => Some(Kind::Pointer),
        2 => Some(Kind::Integer),
        3 => Some(Kind::IntegerPointer),
        _ => None,
    }
}

fn put_warnings(out: &mut Vec<u8>, warnings: &[kuna_decomp::kuna_functionwarnings::Warning]) {
    put_u32(out, warnings.len() as u32);
    for warning in warnings {
        match warning.address {
            Some(address) => {
                out.push(1);
                put_u64(out, address);
            }
            None => out.push(0),
        }
        put_str(out, &warning.text);
        put_u64(out, warning.line as u64);
    }
}

fn read_warnings(r: &mut Reader<'_>) -> Option<Vec<kuna_decomp::kuna_functionwarnings::Warning>> {
    let n = r.u32()? as usize;
    let mut warnings = r.sized(n);
    for _ in 0..n {
        let address = match r.u8()? { 0 => None, 1 => Some(r.u64()?), _ => return None };
        let text = r.string()?;
        let line = r.u64()?.try_into().ok()?;
        warnings.push(kuna_decomp::kuna_functionwarnings::Warning { address, text, line });
    }
    Some(warnings)
}

fn read_entry(r: &mut Reader<'_>) -> Option<kuna_decomp::kuna_pointerargs::Entry> {
    Some((r.string()?, r.u64()?))
}

fn read_storage(r: &mut Reader<'_>) -> Option<kuna_decomp::kuna_pointerargs::Storage> {
    Some((read_entry(r)?, r.i64()?.try_into().ok()?))
}

fn read_pointerargs(r: &mut Reader<'_>) -> Option<Option<kuna_decomp::kuna_pointerargs::Record>> {
    use kuna_decomp::kuna_pointerargs::{Call, FieldSite, Name, Parameter, Position, Record, Site};
    match r.u8()? { 0 => return Some(None), 1 => {}, _ => return None }
    let entry = read_entry(r)?;
    let n = r.u32()? as usize;
    let mut parameters = r.sized(n);
    for _ in 0..n {
        parameters.push(match r.u8()? {
            0 => None,
            1 => Some(Parameter {
                storage: read_storage(r)?,
                spelling: r.string()?,
                kind: byte_kind(r.u8()?)?,
            }),
            _ => return None,
        });
    }
    let n = r.u32()? as usize;
    let mut calls = r.sized(n);
    for _ in 0..n {
        calls.push(Call {
            callee: read_entry(r)?, index: r.u64()?.try_into().ok()?,
            storage: read_storage(r)?, actual: r.string()?,
            position: Position { line: r.u64()?.try_into().ok()?, column: r.u64()?.try_into().ok()? },
            expression: r.string()?,
            site: match r.u8()? {
                0 => Site::AddressOf,
                0x80 => Site::ByteAddressOf,
                0x81 => Site::AddressNoCasts,
                0x82 => Site::UnionAddress,
                byte => Site::Value(byte_kind(byte.checked_sub(1)?)?),
            },
        });
    }
    let n = r.u32()? as usize;
    let mut names = r.sized(n);
    for _ in 0..n {
        names.push(Name {
            text: r.string()?,
            position: Position { line: r.u64()?.try_into().ok()?, column: r.u64()?.try_into().ok()? },
            storage: match r.u8()? {
                0 => None,
                1 => Some(r.u64()?),
                _ => return None,
            },
            declaration: match r.u8()? {
                0 => None,
                1 => Some(r.string()?),
                _ => return None,
            },
        });
    }
    let n = r.u32()? as usize;
    let mut fields = r.sized(n);
    for _ in 0..n {
        fields.push(FieldSite {
            record: r.string()?,
            field: r.string()?,
            declaration: match r.u8()? {
                0 => None,
                1 => Some(r.string()?),
                _ => return None,
            },
            position: Position { line: r.u64()?.try_into().ok()?, column: r.u64()?.try_into().ok()? },
            bare: false,
        });
    }
    Some(Some(Record { entry, parameters, calls, names, fields }))
}

fn put_opt_u64(out: &mut Vec<u8>, value: Option<u64>) {
    match value {
        Some(value) => {
            out.push(1);
            put_u64(out, value);
        }
        None => out.push(0),
    }
}

/// The values a [`kuna_decomp::kuna_srcmap::CodeToken`]'s `decl` takes.
const TOKEN_DECLS: [&str; 4] = ["local", "param", "return", "function"];

const TOKEN_KINDS: [kuna_decomp::prettyprint::TokenKind; 9] = {
    use kuna_decomp::prettyprint::TokenKind::*;
    [Syntax, Variable, Op, FuncName, Type, Field, Comment, Label, Value]
};

const TOKEN_COLORS: [kuna_decomp::prettyprint::SyntaxHighlight; 11] = {
    use kuna_decomp::prettyprint::SyntaxHighlight::*;
    [
        KeywordColor, CommentColor, TypeColor, FuncnameColor, VarColor, ConstColor, ParamColor,
        GlobalColor, NoColor, ErrorColor, SpecialColor,
    ]
};

/// (`--tokens`) A record's token map, which a worker's parent cannot rebuild
/// without the function's IR.
fn put_detail(out: &mut Vec<u8>, detail: Option<&kuna_console::inspect::FuncDetail>) {
    let Some(detail) = detail else { out.push(0); return };
    out.push(1);
    put_opt_str(out, detail.tokens_error.as_deref());
    put_u32(out, detail.tokens.len() as u32);
    for t in &detail.tokens {
        put_u64(out, t.line as u64);
        put_u64(out, t.col as u64);
        put_u64(out, t.len as u64);
        out.push(TOKEN_KINDS.iter().position(|&k| k == t.kind).expect("every token kind is listed") as u8);
        out.push(TOKEN_COLORS.iter().position(|&c| c == t.color).expect("every colour is listed") as u8);
        put_str(out, &t.text);
        put_opt_u64(out, t.address);
        put_opt_u64(out, t.callee);
        put_opt_u64(out, t.var.map(|v| v as u64));
        out.push(t.decl.map_or(0, |d| 1 + TOKEN_DECLS.iter().position(|&n| n == d).expect("a listed decl") as u8));
        put_opt_str(out, t.type_text.as_deref());
    }
    put_u32(out, detail.globals.len() as u32);
    for g in &detail.globals {
        put_str(out, &g.name);
        put_u64(out, g.address);
        put_u64(out, g.size);
        put_str(out, &g.type_name);
    }
    put_u32(out, detail.token_globals.len() as u32);
    for g in &detail.token_globals {
        put_opt_u64(out, g.map(|g| g as u64));
    }
    put_u32(out, detail.stack_homes.len() as u32);
    for (name, offsets) in &detail.stack_homes {
        put_str(out, name);
        put_u32(out, offsets.len() as u32);
        offsets.iter().for_each(|&offset| put_u64(out, offset as u64));
    }
}

fn read_opt_u64(r: &mut Reader<'_>) -> Option<Option<u64>> {
    match r.u8()? {
        0 => Some(None),
        1 => Some(Some(r.u64()?)),
        _ => None,
    }
}

fn read_detail(r: &mut Reader<'_>) -> Option<Option<Box<kuna_console::inspect::FuncDetail>>> {
    use kuna_console::inspect::{FuncDetail, GlobalRef};
    use kuna_decomp::kuna_srcmap::CodeToken;
    match r.u8()? { 0 => return Some(None), 1 => {}, _ => return None }
    let tokens_error = r.opt_string()?;
    let n = r.u32()? as usize;
    let mut tokens = r.sized(n);
    for _ in 0..n {
        tokens.push(CodeToken {
            line: r.u64()?.try_into().ok()?,
            col: r.u64()?.try_into().ok()?,
            len: r.u64()?.try_into().ok()?,
            kind: *TOKEN_KINDS.get(r.u8()? as usize)?,
            color: *TOKEN_COLORS.get(r.u8()? as usize)?,
            text: r.string()?,
            address: read_opt_u64(r)?,
            callee: read_opt_u64(r)?,
            var: read_opt_u64(r)?.map(usize::try_from).transpose().ok()?,
            decl: match r.u8()? {
                0 => None,
                d => Some(*TOKEN_DECLS.get(d as usize - 1)?),
            },
            type_text: r.opt_string()?,
        });
    }
    let n = r.u32()? as usize;
    let mut globals = r.sized(n);
    for _ in 0..n {
        globals.push(GlobalRef { name: r.string()?, address: r.u64()?, size: r.u64()?, type_name: r.string()? });
    }
    let n = r.u32()? as usize;
    let mut token_globals = r.sized(n);
    for _ in 0..n {
        token_globals.push(read_opt_u64(r)?.map(usize::try_from).transpose().ok()?);
    }
    let n = r.u32()? as usize;
    let mut stack_homes = r.sized(n);
    for _ in 0..n {
        let name = r.string()?;
        let pieces = r.u32()? as usize;
        let mut offsets = r.sized(pieces);
        for _ in 0..pieces {
            offsets.push(r.u64()? as i64);
        }
        stack_homes.push((name, offsets));
    }
    Some(Some(Box::new(FuncDetail { tokens, tokens_error, globals, token_globals, stack_homes })))
}

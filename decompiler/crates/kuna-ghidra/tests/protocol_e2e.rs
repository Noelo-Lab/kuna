//! End-to-end ghidra-mode protocol tests: the command loop and the query
//! client driven over in-memory buffers by a MockJava that mirrors
//! `DecompileProcess.java`'s writer (`writeString` =
//! `{0,0,1,14}+bytes+{0,0,1,15}`, command framing
//! `{0,0,1,2}...{0,0,1,3}`, query responses `{0,0,1,8}...{0,0,1,9}`).
//!
//! The full-session test asserts the response byte stream EXACTLY against
//! hand-constructed bursts (the shapes of ghidra_process.cc:108-160,
//! 203-210, 253-260, 275-282, 313-334, 408-416, 447-455, 476-484).

use std::io::Cursor;
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::error::KunaError;
use kuna_base::marshal::{
    ElementId, Encoder, PackedDecode, PackedEncode, ATTRIB_CONTENT, ATTRIB_INDEX, ATTRIB_NAME,
};
use kuna_base::space::VarnodeStorage;

use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;
use kuna_sleigh::translate::PcodeEmit;

use kuna_decomp::engine_translate::EngineTranslate;
use kuna_decomp::pcodeinject::{InjectContext, CALLOTHERFIXUP_TYPE};
use kuna_ghidra::client::GhidraClient;
use kuna_ghidra::ids::{ELEM_COMMAND_GETREGISTER, ELEM_COMMAND_GETUSEROPNAME};
use kuna_ghidra::process::GhidraProcess;
use kuna_ghidra::protocol::{nibble_expand, string_data_size_header, WireError};
use kuna_ghidra::translate::{build_registry, GhidraTranslate, TspecModel};

// ---------------------------------------------------------------------------
// MockJava wire builder
// ---------------------------------------------------------------------------

/// Byte-stream builder mirroring DecompileProcess.java's writer.
#[derive(Clone, Default)]
struct Wire(Vec<u8>);

impl Wire {
    fn new() -> Wire {
        Wire(Vec::new())
    }
    /// A burst marker `{0,0,1,code}` (DecompileProcess.java:54-63).
    fn burst(mut self, code: u8) -> Wire {
        self.0.extend_from_slice(&[0, 0, 1, code]);
        self
    }
    fn raw(mut self, bytes: &[u8]) -> Wire {
        self.0.extend_from_slice(bytes);
        self
    }
    /// `writeString` (DecompileProcess.java:280-284).
    fn string(self, s: &[u8]) -> Wire {
        self.burst(14).raw(s).burst(15)
    }
    /// Command open + name (DecompileProcess.java sendCommand family).
    fn command(self, name: &str) -> Wire {
        self.burst(2).string(name.as_bytes())
    }
    /// Command close.
    fn end_command(self) -> Wire {
        self.burst(3)
    }
}

// ---------------------------------------------------------------------------
// The four registerProgram documents (tspec shaped exactly like
// SleighLanguage.encodeTranslator output — single line, XmlEncode(false);
// OTHER at unique index 1 as insertSpace requires)
// ---------------------------------------------------------------------------

const TSPEC: &[u8] = b"<sleigh bigendian=\"false\" uniqbase=\"0x10000000\">\
<spaces defaultspace=\"ram\">\
<space_other name=\"OTHER\" index=\"1\" size=\"8\" bigendian=\"false\" delay=\"0\" physical=\"true\"/>\
<space_unique name=\"unique\" index=\"2\" size=\"4\" bigendian=\"false\" delay=\"0\" physical=\"true\"/>\
<space name=\"ram\" index=\"3\" size=\"8\" bigendian=\"false\" delay=\"1\" physical=\"true\"/>\
<space name=\"register\" index=\"4\" size=\"4\" bigendian=\"false\" delay=\"0\" physical=\"true\"/>\
</spaces></sleigh>";
const PSPEC: &[u8] = b"<processor_spec><programcounter register=\"PC\"/></processor_spec>";
const CSPEC: &[u8] = b"<compiler_spec><default_proto/></compiler_spec>";
// Phase 3 decodes the wire corespec for real (build_core_types): mirror the
// standalone default core-type set so engine init still finds char/bool/void.
const CORETYPES: &[u8] = b"<coretypes>\
<type name=\"void\" size=\"1\" metatype=\"void\"/>\
<type name=\"bool\" size=\"1\" metatype=\"bool\"/>\
<type name=\"uint1\" size=\"1\" metatype=\"uint\"/>\
<type name=\"uint2\" size=\"2\" metatype=\"uint\"/>\
<type name=\"uint4\" size=\"4\" metatype=\"uint\"/>\
<type name=\"uint8\" size=\"8\" metatype=\"uint\"/>\
<type name=\"int1\" size=\"1\" metatype=\"int\"/>\
<type name=\"int2\" size=\"2\" metatype=\"int\"/>\
<type name=\"int4\" size=\"4\" metatype=\"int\"/>\
<type name=\"int8\" size=\"8\" metatype=\"int\"/>\
<type name=\"float4\" size=\"4\" metatype=\"float\"/>\
<type name=\"float8\" size=\"8\" metatype=\"float\"/>\
<type name=\"float10\" size=\"10\" metatype=\"float\"/>\
<type name=\"float16\" size=\"16\" metatype=\"float\"/>\
<type name=\"xunknown1\" size=\"1\" metatype=\"unknown\"/>\
<type name=\"xunknown2\" size=\"2\" metatype=\"unknown\"/>\
<type name=\"xunknown4\" size=\"4\" metatype=\"unknown\"/>\
<type name=\"xunknown8\" size=\"8\" metatype=\"unknown\"/>\
<type name=\"code\" size=\"1\" metatype=\"code\"/>\
<type name=\"char\" size=\"1\" metatype=\"int\" char=\"true\"/>\
<type name=\"wchar2\" size=\"2\" metatype=\"int\" utf=\"true\"/>\
<type name=\"wchar4\" size=\"4\" metatype=\"int\" utf=\"true\"/>\
</coretypes>";

/// The tspec-derived translate the mock shares with the process under test.
fn test_translate() -> TspecModel {
    let registry = build_registry();
    TspecModel::decode(TSPEC, &registry).expect("test tspec parses")
}

/// A packed `<optionslist>` with two single-param option children
/// (DecompileOptions.encode / appendOption shape).  Phase 3 DECODES this list
/// for real, so the ids must be the true upstream option element ids — an
/// unknown id is skipped with a "Warning:" line on the 16/17 frame, which
/// would break this test's byte-exact silent-success expectation.
fn packed_optionslist() -> Vec<u8> {
    let optionslist = ElementId::new("optionslist", 201);
    let readonly = kuna_decomp::options::ELEM_READONLY;
    let maxinstruction = kuna_decomp::options::ELEM_MAXINSTRUCTION;
    let mut packed = Vec::new();
    {
        let mut enc = PackedEncode::new(&mut packed);
        enc.open_element(&optionslist);
        enc.open_element(&readonly);
        enc.write_string(&ATTRIB_CONTENT, b"on");
        enc.close_element(&readonly);
        enc.open_element(&maxinstruction);
        enc.write_string(&ATTRIB_CONTENT, b"100000");
        enc.close_element(&maxinstruction);
        enc.close_element(&optionslist);
    }
    packed
}

/// The packed `<command_getuseropname index=N>` document the client emits for
/// the init-time user-op probe (client.rs `get_user_op_name`).  Phase-2
/// registerProgram issues exactly one of these (index 0) during
/// `init_post_engine` → `userops.initialize`, and terminates the probe on the
/// host's empty answer.
fn get_user_op_name_doc(index: i32) -> Vec<u8> {
    let mut doc = Vec::new();
    {
        let mut e = PackedEncode::new(&mut doc);
        e.open_element(&ELEM_COMMAND_GETUSEROPNAME);
        e.write_signed_integer(&ATTRIB_INDEX, index as i64);
        e.close_element(&ELEM_COMMAND_GETUSEROPNAME);
    }
    doc
}

// ---------------------------------------------------------------------------
// (a) full session over the command loop
// ---------------------------------------------------------------------------

// NOTE: decompileAt is deliberately absent from this byte-exact test.  Since
// phase-2 step 6 wired `decompileAt` to the live engine, its response bytes are
// a real `<doc>` whose contents (the `Funcdata::encode` `<ast>` + the Clang
// markup) depend on the whole decompile pipeline's internal Varnode/op
// numbering — not hand-assertable byte-exact.  `decompileAt` is proven
// end-to-end in `test_decompile_at_emits_c` (the interactive MockJava e2e);
// this test keeps the byte-exact framing coverage of every OTHER command.
#[test]
fn test_full_session_byte_exact() {
    let options_packed = packed_optionslist();

    let input = Wire::new()
        // registerProgram: 4 XML string streams, no archid
        .command("registerProgram")
        .string(PSPEC)
        .string(CSPEC)
        .string(TSPEC)
        .string(CORETYPES)
        .end_command()
        // ...then the getUserOpName probe answer the engine's init reads back:
        // an empty name terminates the probe (client.rs `get_user_op_name`).
        // This query is nested inside the still-open registerProgram response.
        .burst(8)
        .string(b"")
        .burst(9)
        // setOptions: archid + packed <optionslist>
        .command("setOptions")
        .string(b"0")
        .string(&options_packed)
        .end_command()
        // setAction: archid + actionstring + printstring
        .command("setAction")
        .string(b"0")
        .string(b"decompile")
        .string(b"c")
        .end_command()
        // flushNative: archid only
        .command("flushNative")
        .string(b"0")
        .end_command()
        // an unregistered (signature) command: archid param is sent by Java
        // but never read by the Bad-command path — the next command's
        // burst-2 scan skips it (self-aligning)
        .command("getSignatureSettings")
        .string(b"0")
        .end_command()
        // deregisterProgram: archid; terminates the loop
        .command("deregisterProgram")
        .string(b"0")
        .end_command();

    let mut process = GhidraProcess::new(Cursor::new(input.0), Vec::new());
    let loader_option = kuna_decomp::kuna_macho_arm64e::MACHO_ARM64E_ENV;
    let before = std::env::var_os(loader_option);
    let mut statuses = Vec::new();
    for _ in 0..6 {
        statuses.push(process.read_command().expect("command completes"));
        assert_eq!(std::env::var_os(loader_option), before);
    }
    assert_eq!(statuses, vec![0, 0, 0, 0, 0, 1]);
    let (_, out) = process.into_inner();

    let expected = Wire::new()
        // registerProgram: {6} then the nested getUserOpName probe query
        // {4}{14}<doc>{15}{5}, then the archid {14}"0"{15}, then the (empty)
        // warnings frame {16}{17}, then {7}.  The empty warnings prove the
        // live Architecture was built with no construction error.
        .burst(6)
        .burst(4)
        .string(&get_user_op_name_doc(0))
        .burst(5)
        .string(b"0")
        .burst(16)
        .burst(17)
        .burst(7)
        // setOptions: "t", empty warnings — accepted SILENTLY.  A non-empty
        // 16/17 message here fails DecompInterface init (openProgram stores it
        // and isErrorMessage flags any non-"warning" text as fatal), so the GUI
        // reports "Unable to initialize the DecompilerInterface" (see process.rs).
        .burst(6)
        .string(b"t")
        .burst(16)
        .burst(17)
        .burst(7)
        // setAction: "t", empty warnings
        .burst(6)
        .string(b"t")
        .burst(16)
        .burst(17)
        .burst(7)
        // flushNative: "0"
        .burst(6)
        .string(b"0")
        .burst(16)
        .burst(17)
        .burst(7)
        // Bad command: {6}{16}"Bad command: <name>"{17}{7}, no payload burst
        .burst(6)
        .burst(16)
        .raw(b"Bad command: getSignatureSettings")
        .burst(17)
        .burst(7)
        // deregisterProgram: "1", NO 16/17 frame (C++ nulls ghidra first)
        .burst(6)
        .string(b"1")
        .burst(7);

    assert_eq!(
        out, expected.0,
        "response stream mismatch\n got: {:02x?}\nwant: {:02x?}",
        out, expected.0
    );
}

/// A command against a deregistered (or never-registered) archid answers
/// with the exception frame and NO command-response close (the C++
/// passJavaException path, ghidra_process.cc:142-145).
#[test]
fn test_unregistered_archid_passes_java_exception() {
    let input = Wire::new()
        .command("flushNative")
        .string(b"0")
        .end_command();
    let mut process = GhidraProcess::new(Cursor::new(input.0), Vec::new());
    assert_eq!(process.read_command().unwrap(), 0);
    let (_, out) = process.into_inner();
    let expected = Wire::new()
        .burst(6)
        .burst(10)
        .string(b"decompiler")
        .string(b"No architecture registered with decompiler")
        .burst(11);
    assert_eq!(out, expected.0);
}

/// registerProgram with an unparseable tspec still succeeds at the protocol
/// level (returns an archid, does not JavaError), but engine construction fails
/// (the tspec drives `GhidraTranslate::new` / the `<sleigh>` decode, C++
/// `buildTranslator`).  The failure is recorded as a warning on the 16/17
/// frame — Java treats the non-empty nativeMessage as a registration failure —
/// and decompileAt then reports the undecoded address (no engine manager).
#[test]
fn test_bad_tspec_is_lenient() {
    let input = Wire::new()
        .command("registerProgram")
        .string(PSPEC)
        .string(CSPEC)
        .string(b"<not_a_sleigh_tag/>")
        .string(CORETYPES)
        .end_command()
        .command("decompileAt")
        .string(b"0")
        .string(b"\x50") // some nonzero payload standing in for the <addr>
        .end_command();
    let mut process = GhidraProcess::new(Cursor::new(input.0), Vec::new());
    assert_eq!(process.read_command().unwrap(), 0);
    assert_eq!(process.read_command().unwrap(), 0);
    let (_, out) = process.into_inner();
    let text = String::from_utf8_lossy(&out);
    assert!(
        text.contains("could not build the decompiler engine from the registerProgram specs"),
        "missing engine-construction-failure warning in: {text}"
    );
    assert!(
        text.contains("function at (address not decoded) not decompiled"),
        "missing decompileAt warning in: {text}"
    );
}

/// Phase-2: registerProgram over four tiny valid specs (plus the init-time
/// query answer) builds a live [`Architecture`].
///
/// Proof the engine was built: registerProgram issues exactly one nested query
/// (the getUserOpName probe, from `init_post_engine` → `userops.initialize`),
/// its warnings frame is empty (no construction error), and it returns archid
/// "0".  (The live manager's `<addr>` decode + the whole decompile drive are
/// proven end-to-end in `test_decompile_at_emits_c`.)
#[test]
fn test_register_program_builds_live_architecture() {
    let input = Wire::new()
        .command("registerProgram")
        .string(PSPEC)
        .string(CSPEC)
        .string(TSPEC)
        .string(CORETYPES)
        .end_command()
        // getUserOpName probe answer: empty name terminates the probe.
        .burst(8)
        .string(b"")
        .burst(9);

    let mut process = GhidraProcess::new(Cursor::new(input.0), Vec::new());
    assert_eq!(process.read_command().expect("registerProgram completes"), 0);
    let (_, out) = process.into_inner();

    // registerProgram issued exactly one init query (the getUserOpName probe) —
    // it ran `init_post_engine`, so the Architecture is present.
    let mut query_opens = 0usize;
    let mut i = 0usize;
    while i + 4 <= out.len() {
        if out[i..i + 4] == [0, 0, 1, 4] {
            query_opens += 1;
        }
        i += 1;
    }
    assert_eq!(
        query_opens, 1,
        "registerProgram should issue exactly one init query (getUserOpName probe)"
    );

    let text = String::from_utf8_lossy(&out);
    assert!(
        !text.contains("could not build the decompiler engine"),
        "engine construction unexpectedly failed: {text}"
    );

    // The response is archid "0" with an EMPTY 16/17 warnings frame (no
    // construction error): {6} {4}<query>{5} {14}"0"{15} {16}{17} {7}.
    let expected_tail = Wire::new().string(b"0").burst(16).burst(17).burst(7);
    assert!(
        out.ends_with(&expected_tail.0),
        "registerProgram must end with archid \"0\" + empty warnings frame; got {out:02x?}"
    );
}

// ---------------------------------------------------------------------------
// (c) the query client against MockJava responses
// ---------------------------------------------------------------------------

#[test]
fn test_get_register_round_trip() {
    let tr = test_translate();
    let reg_space = Rc::clone(tr.manager.get_space_by_name("register").unwrap());

    // MockJava answer: {8} writeString(<packed addr size=8>) {9}
    let mut packed = Vec::new();
    {
        let mut enc = PackedEncode::new(&mut packed);
        Address::new(Rc::clone(&reg_space), 0)
            .encode_sized(&mut enc, 8)
            .unwrap();
    }
    let response = Wire::new().burst(8).string(&packed).burst(9);

    let mut client = GhidraClient::new(Cursor::new(response.0), Vec::new());
    let mut decoder = PackedDecode::new(&tr.manager);
    assert!(client.get_register("RAX", &mut decoder).unwrap());
    let (addr, size) = Address::decode_sized(&mut decoder).unwrap();
    assert_eq!(addr.get_space().unwrap().get_name(), "register");
    assert_eq!(addr.get_offset(), 0);
    assert_eq!(size, 8);

    // and the query the client sent must be byte-exact:
    // {4}{14}<packed command_getregister name="RAX">{15}{5}
    let (_, sent) = client.into_inner();
    let mut expected_doc = Vec::new();
    {
        let mut enc = PackedEncode::new(&mut expected_doc);
        enc.open_element(&ELEM_COMMAND_GETREGISTER);
        enc.write_string(&ATTRIB_NAME, b"RAX");
        enc.close_element(&ELEM_COMMAND_GETREGISTER);
    }
    let expected = Wire::new().burst(4).string(&expected_doc).burst(5);
    assert_eq!(sent, expected.0);
}

#[test]
fn test_query_java_exception_surfaces_as_kuna_java() {
    let tr = test_translate();
    let response = Wire::new()
        .burst(10)
        .string(b"java.lang.IllegalArgumentException")
        .string(b"no such register")
        .burst(11);
    let mut client = GhidraClient::new(Cursor::new(response.0), Vec::new());
    let mut decoder = PackedDecode::new(&tr.manager);
    match client.get_register("XYZZY", &mut decoder) {
        Err(WireError::Kuna(KunaError::Java { type_name, explain })) => {
            assert_eq!(type_name, "java.lang.IllegalArgumentException");
            assert_eq!(explain, "no such register");
        }
        other => panic!("expected KunaError::Java, got {other:?}"),
    }
}

#[test]
fn test_get_bytes_nibble_stream_and_data_unavail() {
    let tr = test_translate();
    let ram = Rc::clone(tr.manager.get_space_by_name("ram").unwrap());

    // nibble-doubled payload
    let response = Wire::new()
        .burst(8)
        .burst(12)
        .raw(&nibble_expand(&[0xde, 0xad, 0xbe, 0xef]))
        .burst(13)
        .burst(9);
    let mut client = GhidraClient::new(Cursor::new(response.0), Vec::new());
    let mut buf = [0u8; 4];
    client
        .get_bytes(&mut buf, &Address::new(Rc::clone(&ram), 0x401000))
        .unwrap();
    assert_eq!(buf, [0xde, 0xad, 0xbe, 0xef]);

    // empty response => DataUnavailError
    let response = Wire::new().burst(8).burst(9);
    let mut client = GhidraClient::new(Cursor::new(response.0), Vec::new());
    let mut buf = [0u8; 4];
    match client.get_bytes(&mut buf, &Address::new(ram, 0x401000)) {
        Err(WireError::Kuna(KunaError::DataUnavail { explain })) => {
            assert!(
                explain.starts_with("GHIDRA has no data in the loadimage at "),
                "{explain}"
            );
        }
        other => panic!("expected DataUnavailError, got {other:?}"),
    }
}

#[test]
fn test_is_name_used_bool_stream() {
    let response = Wire::new().burst(8).string(b"t").burst(9);
    let mut client = GhidraClient::new(Cursor::new(response.0), Vec::new());
    assert!(client.is_name_used("main", 0, 1).unwrap());
    let response = Wire::new().burst(8).string(b"f").burst(9);
    let mut client = GhidraClient::new(Cursor::new(response.0), Vec::new());
    assert!(!client.is_name_used("main", 0, 1).unwrap());
}

#[test]
fn test_get_string_data_length_header() {
    let tr = test_translate();
    let ram = Rc::clone(tr.manager.get_space_by_name("ram").unwrap());
    // Java sends sz = len+1 pairs, the last pair the doubled NUL ("AA")
    let payload = b"hello\0";
    let header = string_data_size_header(payload.len() as u32);
    let response = Wire::new()
        .burst(8)
        .burst(12)
        .raw(&header)
        .raw(&[0]) // truncation flag: false (a literal 0x00 inside the byte burst)
        .raw(&nibble_expand(payload))
        .burst(13)
        .burst(9);
    let mut client = GhidraClient::new(Cursor::new(response.0), Vec::new());
    let mut buffer = Vec::new();
    let trunc = client
        .get_string_data(
            &mut buffer,
            &Address::new(ram, 0x402000),
            "char",
            0xcafe,
            2048,
        )
        .unwrap();
    assert!(!trunc);
    assert_eq!(buffer, payload.to_vec());
}

#[test]
fn test_get_user_op_name_empty_terminates_probe() {
    let response = Wire::new().burst(8).string(b"").burst(9);
    let mut client = GhidraClient::new(Cursor::new(response.0), Vec::new());
    assert_eq!(client.get_user_op_name(3).unwrap(), b"");
}

#[test]
fn test_get_register_name_query_shape() {
    let tr = test_translate();
    let reg_space = Rc::clone(tr.manager.get_space_by_name("register").unwrap());
    let vn = VarnodeStorage {
        space: Some(reg_space),
        offset: 0x10,
        size: 8,
    };
    let response = Wire::new().burst(8).string(b"RBP").burst(9);
    let mut client = GhidraClient::new(Cursor::new(response.0), Vec::new());
    assert_eq!(client.get_register_name(&vn).unwrap(), b"RBP");
}

// ---------------------------------------------------------------------------
// (d) getPcodeInject against bytes captured from a live Ghidra 12.1.2
//
// Every other ghidra-mode test has kuna answering kuna: the sim oracle compiles
// the cspec snippet with kuna's own SLEIGH, so a bug in that compiler would be
// invisible because both ends agree.  These two bytes-on-the-wire are the one
// input that came from Java — the first `getCallOtherFixup` exchange of
// `fmt_arm/main` under the stock C++ core, tapped at the pipe.
// ---------------------------------------------------------------------------

/// The `<sleigh>` document Ghidra sent for `fmt_arm` (ARM:LE:32:v8) — its space
/// INDICES are what make the packed `<addr>`s below decode: ram=3, register=4.
const ARM_CAPTURED_TSPEC: &[u8] = b"<sleigh bigendian=\"false\" uniqbase=\"0x1d8600\">\
<spaces defaultspace=\"ram\">\
<space_unique name=\"unique\" index=\"2\" size=\"4\" bigendian=\"false\" delay=\"0\" physical=\"true\"/>\
<space name=\"ram\" index=\"3\" size=\"4\" bigendian=\"false\" delay=\"1\" physical=\"true\"/>\
<space name=\"register\" index=\"4\" size=\"4\" bigendian=\"false\" delay=\"0\" physical=\"true\"/>\
<space_other name=\"OTHER\" index=\"1\" size=\"8\" bigendian=\"false\" delay=\"0\" physical=\"true\"/>\
</spaces></sleigh>";

/// `<command_getcallotherfixup name="setISAMode"><context><addr space=3
/// offset=66844/><addr/><input><addr space=4 offset=105 size=1/></input>
/// </context></command_getcallotherfixup>`
const ARM_CAPTURED_REQUEST: &str =
    "61f3ce718a7365744953414d6f646560de4bd45183d043848a9c8b4b8b424bd45184d041e9d321818b82a0dea1f3";

/// `<inst offset=4><addr space=3 offset=66844/><op code=1 size=1><addr space=4
/// offset=32 size=4/><addr space=4 offset=32 size=4/></op></inst>` — ARM.cspec's
/// `r0 = r0;` fixup body, already lifted for this one site.
const ARM_CAPTURED_RESPONSE: &str =
    "60e2d021844bd45183d043848a9c8b5be0ab2181d321814bd45184d041a0d321848b4bd45184d041a0d321848b9ba0e2";

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex"))
        .collect()
}

/// A `Write` sink readable after the writer is buried inside a shared client.
#[derive(Clone, Default)]
struct SharedSink(Rc<std::cell::RefCell<Vec<u8>>>);
impl std::io::Write for SharedSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[derive(Default)]
struct RecordEmit {
    ops: Vec<(
        Address,
        OpCode,
        Option<VarnodeData>,
        Vec<VarnodeData>,
    )>,
}
impl PcodeEmit for RecordEmit {
    fn dump(
        &mut self,
        addr: &Address,
        opc: OpCode,
        outvar: Option<&VarnodeData>,
        vars: &[VarnodeData],
    ) {
        self.ops
            .push((addr.clone(), opc, outvar.cloned(), vars.to_vec()));
    }
}

#[test]
fn test_inject_query_matches_captured_ghidra_bytes() {
    let registry = build_registry();
    let sink = SharedSink::default();
    let response = Wire::new()
        .burst(8)
        .string(&unhex(ARM_CAPTURED_RESPONSE))
        .burst(9);
    let client = Rc::new(std::cell::RefCell::new(GhidraClient::new(
        Cursor::new(response.0),
        sink.clone(),
    )));
    let tr = GhidraTranslate::new(ARM_CAPTURED_TSPEC, &registry, Rc::clone(&client))
        .expect("captured tspec parses");

    let ram = Rc::clone(tr.manager().get_space_by_name("ram").unwrap());
    let reg = Rc::clone(tr.manager().get_space_by_name("register").unwrap());
    // The context the engine builds for the CALLOTHER at fmt_arm 0x1051c:
    // slot 0 (the inject-id annotation) skipped, the declared operand kept, no
    // call address, no output.
    let context = InjectContext {
        baseaddr: Some(Address::new(Rc::clone(&ram), 0x1051c)),
        nextaddr: Some(Address::new(Rc::clone(&ram), 0x1051c)),
        calladdr: None,
        inputlist: vec![VarnodeData {
            space: Some(Rc::clone(&reg)),
            offset: 105,
            size: 1,
        }],
        output: Vec::new(),
    };

    let mut emit = RecordEmit::default();
    tr.fetch_inject_pcode(b"setISAMode", CALLOTHERFIXUP_TYPE, &context, &mut emit)
        .expect("the captured response decodes");

    // (i) the query kuna sends is the one Ghidra actually received.
    let expected = Wire::new()
        .burst(4)
        .string(&unhex(ARM_CAPTURED_REQUEST))
        .burst(5);
    assert_eq!(
        sink.0.borrow().as_slice(),
        expected.0.as_slice(),
        "the getCallOtherFixup request no longer matches the live-Ghidra capture"
    );

    // (ii) the answer decodes into the fixup body, stamped at the call site.
    assert_eq!(emit.ops.len(), 1, "expected one op, got {:?}", emit.ops);
    let (addr, opc, out, ins) = &emit.ops[0];
    assert_eq!(addr.get_offset(), 0x1051c);
    assert_eq!(addr.get_space().unwrap().get_name(), "ram");
    assert_eq!(*opc, OpCode::CPUI_COPY);
    for vn in std::iter::once(out.as_ref().expect("COPY has an output")).chain(ins) {
        assert_eq!(vn.space.as_ref().unwrap().get_name(), "register");
        assert_eq!(vn.offset, 0x20);
        assert_eq!(vn.size, 4);
    }
    assert_eq!(ins.len(), 1);
}

/// Decode the packed structure reply to a real getDataType query.
fn wire_record(
    big_endian: bool,
    size: i64,
    members: &[(&str, i64, i64, i64, &str)],
) -> Rc<kuna_decomp::dtype::Datatype> {
    use kuna_base::address::ATTRIB_FIRST;
    use kuna_base::marshal::{ATTRIB_ID, ATTRIB_METATYPE, ATTRIB_NAME, ATTRIB_OFFSET, ATTRIB_SIZE};
    use kuna_decomp::prettyprint::ids::{ELEM_BITFIELD, ELEM_FIELD, ELEM_TYPE};
    use kuna_ghidra::client::GhidraClient;

    let mut bytes = Vec::new();
    let mut e = PackedEncode::new(&mut bytes);
    e.open_element(&ELEM_TYPE);
    e.write_string(&ATTRIB_NAME, b"Packet");
    e.write_string(&ATTRIB_METATYPE, b"struct");
    e.write_signed_integer(&ATTRIB_SIZE, size);
    for (ordinal, &(name, offset, first, width, meta)) in members.iter().enumerate() {
        let element = if width == -1 {
            &ELEM_FIELD
        } else {
            &ELEM_BITFIELD
        };
        e.open_element(element);
        e.write_string(&ATTRIB_NAME, name.as_bytes());
        e.write_signed_integer(&ATTRIB_OFFSET, offset);
        if width != -1 {
            e.write_signed_integer(&ATTRIB_ID, ordinal as i64);
            e.write_signed_integer(&ATTRIB_FIRST, first);
            e.write_signed_integer(&ATTRIB_SIZE, width);
        }
        e.open_element(&ELEM_TYPE);
        e.write_string(&ATTRIB_METATYPE, meta.as_bytes());
        e.write_signed_integer(&ATTRIB_SIZE, 4);
        e.close_element(&ELEM_TYPE);
        e.close_element(element);
    }
    e.close_element(&ELEM_TYPE);

    let reply = Wire::new().burst(8).string(&bytes).burst(9);
    let mut client = GhidraClient::new(Cursor::new(reply.0), Vec::new());
    let manager = kuna_base::space::AddrSpaceManager::new();
    let mut decoder = kuna_base::marshal::PackedDecode::new(&manager);
    assert!(client.get_data_type("Packet", 1, &mut decoder).unwrap());
    let factory = kuna_decomp::dtype::TypeFactoryImpl::new();
    factory.set_default_alignment_map();
    factory.set_max_basetype_size(8);
    factory.set_truncate_big_endian(big_endian);
    let decoded = factory.decode_type(&mut decoder).unwrap();
    let warnings = factory.take_wire_warnings();
    assert_eq!(warnings.len(), usize::from(decoded.has_warning()));
    assert!(factory.take_wire_warnings().is_empty());
    decoded
}

#[test]
fn packed_bitfield_extent_includes_first_bit() {
    use kuna_decomp::dtype::{type_metatype::TYPE_INT, DatatypeKind};
    for big in [false, true] {
        let dt = wire_record(
            big,
            12,
            &[
                ("cross", 1, 6, 4, "uint"),
                ("edge", 3, 3, 5, "uint"),
                ("inner", 4, 2, 3, "uint"),
                ("signed_byte", 5, 0, 8, "int"),
                ("flag", 6, 1, 1, "bool"),
                ("plain", 8, 0, -1, "uint"),
            ],
        );
        let DatatypeKind::Struct { field, bitfield } = &dt.kind else {
            panic!("expected struct")
        };
        assert_eq!(bitfield[0].byte_size, 2, "bits 6..10 cross a byte boundary");
        assert!(dt.has_bitfields());
        assert_eq!(field[0].name, "plain");
        assert_eq!(bitfield[0].byte_offset, 1);
        assert_eq!(bitfield[0].is_big_endian, big);
        assert_eq!(bitfield[1].byte_size, 1);
        assert_eq!(bitfield[2].byte_size, 1);
        assert_eq!(bitfield[3].field_type.get_metatype(), TYPE_INT);
        assert_eq!(bitfield[3].ident, 3);
        assert!(!dt.has_warning());
        assert!(dt.has_bit_fields_in_range(2, 1));
        assert!(!dt.has_bit_fields_in_range(8, 4));
        let bytes = [0x81u8, 0xc2];
        let word = if big {
            u16::from_be_bytes(bytes)
        } else {
            u16::from_le_bytes(bytes)
        };
        let bits = bitfield[0].bits();
        assert_eq!(
            (u64::from(word) & bits.get_mask()) >> bits.least_sig_bit,
            if big { 7 } else { 10 }
        );
    }
}

#[test]
fn packed_members_remain_ordered_after_rejections() {
    use kuna_decomp::dtype::DatatypeKind;
    for big in [false, true] {
        let (prefix, suffix) = if big { (4, 0) } else { (0, 4) };
        let record = wire_record(
            big,
            12,
            &[
                ("prefix", 0, prefix, 4, "uint"),
                ("duplicate", 0, prefix, 4, "uint"),
                ("suffix", 0, suffix, 4, "uint"),
                ("past_end", 11, 6, 4, "uint"),
                ("word", 1, 0, -1, "uint"),
                ("inside_word", 3, 1, 3, "uint"),
                ("backwards", 0, 0, 2, "uint"),
                ("too_wide", 6, 0, 33, "uint"),
                ("negative", 6, -1, 2, "uint"),
                ("wrapped", 1_i64 << 32, 0, 2, "uint"),
                ("float", 6, 0, 16, "float"),
                ("zero", 6, 0, 0, "uint"),
                ("last", 7, 0, 8, "int"),
                ("plain_overlap", 7, 0, -1, "int"),
                ("tail", 8, 0, -1, "uint"),
            ],
        );
        let DatatypeKind::Struct { field, bitfield } = &record.kind else {
            panic!("expected struct")
        };
        assert!(record.has_warning());
        assert_eq!(
            field.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(),
            ["word", "tail"]
        );
        assert_eq!(
            bitfield.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(),
            ["prefix", "suffix", "last"]
        );
        for b in bitfield {
            assert_eq!(
                record.find_matching_bit_field(&b.bits()).unwrap().name,
                b.name
            );
        }
    }
}

#[test]
fn packed_legacy_container_and_type_echo_preserve_field_identity() {
    use kuna_base::marshal::Decoder;
    use kuna_decomp::dtype::{DatatypeKind, TypeFactoryImpl};
    for big in [false, true] {
        let dt = wire_record(big, 4, &[("window", 1, 9, 3, "int")]);
        let factory = TypeFactoryImpl::new();
        factory.set_default_alignment_map();
        factory.set_max_basetype_size(8);
        factory.set_truncate_big_endian(big);
        let mut bytes = Vec::new();
        dt.encode(&mut PackedEncode::new(&mut bytes)).unwrap();
        let manager = kuna_base::space::AddrSpaceManager::new();
        let mut decoder = PackedDecode::new(&manager);
        decoder.ingest_stream(&bytes).unwrap();
        let echoed = factory.decode_type(&mut decoder).unwrap();
        let DatatypeKind::Struct { bitfield, .. } = &echoed.kind else {
            panic!("expected struct")
        };
        let b = &bitfield[0];
        assert_eq!(
            (b.byte_offset, b.byte_size, b.least_sig_bit),
            (if big { 1 } else { 2 }, 1, 1)
        );
        assert_eq!((b.name.as_str(), b.ident, b.num_bits), ("window", 0, 3));
    }
}

#[test]
fn packed_big_endian_fields_fill_the_word_in_significance_order() {
    use kuna_decomp::{bitfield::BitFieldTransform, context::VarnodeId};
    let dt = wire_record(true, 2, &[
        ("hi", 0, 6, 2, "uint"), ("mid", 0, 7, 7, "uint"), ("lo", 1, 0, 7, "uint"),
    ]);
    let mut transform = BitFieldTransform::new(&dt, 0, true);
    transform.establish_fields(VarnodeId::default(), 2, true);
    let ranges: Vec<_> = transform.work_list.iter().map(|node| {
        (node.field().unwrap().name.as_str(), node.bits_field.least_sig_bit, node.bits_field.num_bits)
    }).collect();
    assert_eq!(ranges, [("lo", 0, 7), ("mid", 7, 7), ("hi", 14, 2)]);
}

#[test]
fn distant_packed_bitfield_does_not_overlap_byte_zero() {
    use kuna_decomp::bitfield::BitRange;
    let offset = 0x2000_0000;
    for big in [false, true] {
        let dt = wire_record(big, offset + 1, &[("far", offset, 0, 1, "uint")]);
        assert!(dt.find_matching_bit_field(&BitRange::new(0, 1, 0, 1, big)).is_none());
        assert!(!dt.has_bit_fields_in_range(0, 1));
        assert!(dt.has_bit_fields_in_range(offset as i32, 1));
        let size = dt.get_size();
        assert!(dt.has_bit_fields_in_range(0, size));
        let mut fields = Vec::new();
        dt.collect_bit_fields(0, &mut fields, 0, size);
        assert_eq!(fields.len(), 1);
        assert_eq!(fields[0].bitfield.name, "far");
    }
}

#[test]
fn nested_wire_bitfield_is_relative_to_its_immediate_structure() {
    use kuna_base::marshal::{IdRegistry, XmlDecode};
    use kuna_decomp::{bitfield::BitFieldTransform, context::VarnodeId, dtype::TypeFactoryImpl};
    let xml = br#"<type name="Outer" metatype="struct" size="8">
        <field name="inner" offset="4"><type name="Inner" metatype="struct" size="1">
        <bitfield name="flag" offset="0" first="0" size="1"><type metatype="uint" size="4"/></bitfield>
        </type></field></type>"#;
    let tree = kuna_base::xml::xml_tree(xml).unwrap();
    let mgr = kuna_base::space::AddrSpaceManager::new();
    let mut ids = IdRegistry::with_base_ids();
    kuna_decomp::dtype::register_type_wire_ids(&mut ids);
    for big in [false, true] {
        let factory = TypeFactoryImpl::new();
        factory.set_default_alignment_map();
        factory.set_max_basetype_size(8);
        factory.set_truncate_big_endian(big);
        let mut decoder = XmlDecode::new_with_root(&mgr, &ids, tree.get_root(), 0);
        let dt = factory.decode_type(&mut decoder).unwrap();
        let mut transform = BitFieldTransform::new(&dt, 0, big);
        transform.establish_fields(VarnodeId::default(), 8, true);
        let flag = &transform.work_list[1];
        assert_eq!(flag.field().unwrap().name, "flag");
        assert_eq!(flag.field().unwrap().ident, -1, "legacy input supplies no component ordinal");
        assert_eq!(flag.bits_field.least_sig_bit, if big { 24 } else { 32 });
        assert_eq!(transform.work_list.iter().map(|node| node.bits_field.num_bits).sum::<i32>(), 64);
    }
}

// ---------------------------------------------------------------------------
// KUNA_GHIDRA_OPTIONS through the spawned process
// ---------------------------------------------------------------------------

/// The bytes the process answers to registerProgram, setOptions and
/// deregisterProgram.
fn process_answers(options: Option<&str>) -> Vec<u8> {
    let input = Wire::new()
        .command("registerProgram")
        .string(PSPEC)
        .string(CSPEC)
        .string(TSPEC)
        .string(CORETYPES)
        .end_command()
        .burst(8)
        .string(b"")
        .burst(9)
        .command("setOptions")
        .string(b"0")
        .string(&packed_optionslist())
        .end_command()
        .command("deregisterProgram")
        .string(b"0")
        .end_command();
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_kuna_ghidra"));
    command.env_remove("KUNA_GHIDRA_OPTIONS").stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped());
    if let Some(options) = options {
        command.env("KUNA_GHIDRA_OPTIONS", options);
    }
    let mut child = command.spawn().expect("spawn kuna_ghidra");
    std::io::Write::write_all(&mut child.stdin.take().unwrap(), &input.0).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    out.stdout
}

#[test]
fn the_process_reads_its_options_from_the_environment() {
    let unset = process_answers(None);
    // A good setting is accepted silently, so the answers are those of no setting.
    assert_eq!(process_answers(Some("")), unset);
    assert_eq!(process_answers(Some("compactc=on")), unset);

    let refused = process_answers(Some("compctc=on"));
    assert_ne!(refused, unset);
    let text = String::from_utf8_lossy(&refused);
    let warning = "Warning: KUNA_GHIDRA_OPTIONS: \"compctc=on\" ignored: no such kuna option";
    // Not on registerProgram's answer, where any message fails the program open.
    assert_eq!(text.matches(warning).count(), 1, "{text}");
}

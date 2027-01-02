// decompile-words.mjs — programs whose addresses count words, from the source
// tree with no build: places in the code and in other memories, byte cells and
// rows, data windows, pointers, uses, assembly links and the directives they
// write. fixtures/words-avr.json holds what the engine answers for an AVR
// memory image (a two-byte `code` word, a one-byte `mem`):
//   code 0x100  call 0x106 ; lds r24,0x200 ; ret ; nop
//   code 0x106  lds r24,0x202 ; sts 0x203,r24 ; ret
//   code 0x200  "hello\0" ff "world\0" ff
//   mem 0x200   counter = 0x2a, message = 0x206, handler = 0x106, "hi"
//   mem 0x210   2c
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { AddressUnits, BYTES, bare, wordOf } from '../decompile/addr.js';
import { fileOffsetFor, functionCells, hexRows, renderHex } from '../decompile/bytes-view.js';
import { dataModel, layoutOfDecl, placeOf, rowOf, renderData, usesOf } from '../decompile/data-view.js';
import { typeSize } from '../decompile/ctype.js';
import { normalizeInspect, lineSegments, buildIndex, renderC } from '../decompile/render-c.js';
import { branchArrows, inferLines, linkOperands, spellInsn } from '../decompile/asm-view.js';
import { dataUsers, localCallees } from '../decompile/xrefs-view.js';
import { Session } from '../decompile/session.js';
import { applyRegisters, recordKeyOf, registersOf, Replica, validOp } from '../decompile/collab/replica.js';
import { validAnchor } from '../decompile/collab/wire.js';

const docs = JSON.parse(readFileSync(new URL('./fixtures/words-avr.json', import.meta.url), 'utf8'));
const units = new AddressUnits(docs.list.target);
const byAddr = new Map(docs.list.functions.map((f) => [f.address_hex, f]));
const fnAt = (hex) => byAddr.get(hex)?.name || null;
const checks = [];

// ── places ─────────────────────────────────────────────────────────────────
assert.deepEqual(units.parse('0x203+1'), { space: null, offset: 0x407n });
assert.deepEqual(units.parse('code:0x203'), { space: null, offset: 0x406n }, 'the code space by name is the code');
assert.deepEqual(units.parse('mem:0x203'), { space: 'mem', offset: 0x203n }, 'another memory counts its own units');
for (const bad of ['0x203+2', 'mem:0x203+1', 'ram:0x1', '203', 'main', '', null]) assert.equal(units.parse(bad), null, `${bad} is no place`);
for (const place of ['0x100', '0x203+1', 'mem:0x200']) {
  const { space, offset } = units.parse(place);
  assert.equal(units.format(space, offset), place);
}
assert.equal(units.place({ address: 0x203, address_byte_offset: 1 }), '0x203+1');
assert.equal(units.place({ space: 'code', address_hex: '0x203' }), '0x203');
assert.deepEqual([bare('mem:0x200'), bare('0x203+1'), wordOf('0x203+1')], ['mem:200', '203+1', '0x203']);
assert.deepEqual([units.rowBytes(), units.rowBytes('mem')], [16, 16]);
const mixed = new AddressUnits({ code_unit_bytes: 1, code_space: 'ram', space_unit_bytes: { ram: 1, csreg: 8 } });
assert.ok(mixed.words);
assert.deepEqual(mixed.parse('csreg:0x300+7'), { space: 'csreg', offset: 0x1807n });
assert.equal(mixed.format(null, 0x1807n), '0x1807');
const wide = new AddressUnits({ code_unit_bytes: 3, code_space: 'rom', data_space: 'ram', space_unit_bytes: { rom: 3, ram: 2 } });
assert.equal(wide.rowBytes(), 15, 'a row holds whole words');
assert.deepEqual(wide.parse('ram:0xffffffffffffffff+1'), { space: 'ram', offset: 0x1ffffffffffffffffn }, 'no precision is lost');
assert.equal(BYTES.format(null, BYTES.parse('0x401000').offset), '0x401000', 'a byte-addressed program\'s places are its addresses');
assert.equal(BYTES.parse('mem:0x1'), null);
checks.push('places');

// ── bytes ──────────────────────────────────────────────────────────────────
const main = normalizeInspect(docs['inspect 0x100']);
const cells = functionCells(main.instructions, { entry: main.address_hex, size: main.size, sections: docs.list.sections, units });
assert.equal(cells.length, 12, 'a function\'s bytes are its size');
assert.deepEqual(cells.slice(0, 5).map((c) => c.hex), ['0x100', '0x100+1', '0x101', '0x101+1', '0x102']);
assert.deepEqual(cells.map((c) => c.insn), [0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 3, 3], 'each byte belongs to the instruction holding it');
const html = renderHex(hexRows(cells, units.rowBytes()), { units });
assert.match(html, /<span class="ho"[^>]*>100<\/span>/);
assert.match(html, /<span class="hb w0" data-a="0x100" data-i="0">0e<\/span><span class="hb" data-a="0x100\+1" data-i="0">94<\/span>/);
const three = functionCells([{ address_hex: '0x105', size: 6, bytes: '010203040506' }], { entry: '0x105', size: 6, units: wide });
assert.deepEqual(hexRows(three, wide.rowBytes()).map((r) => [wide.format(null, r.base), r.cells.findIndex(Boolean)]), [['0x104', 3]], 'rows start at a word');
const filed = [{ address_hex: '0x100', size: 12, file_offset: 0x40, file_size: 6 }];
assert.deepEqual(['0x100', '0x102+1', '0x103', '0xff+1'].map((a) => fileOffsetFor(a, filed, units)), [0x40, 0x45, null, null]);
checks.push('byte cells and file offsets');

// ── a data window in another memory ────────────────────────────────────────
const mem = dataModel(docs['data mem:0x200'], { fnAt, units });
const item = (name) => mem.rows.find((r) => r.name === name);
assert.equal(mem.space, 'mem');
assert.deepEqual(['counter', 'message', 'handler'].map((n) => item(n).hex), ['mem:0x200', 'mem:0x202', 'mem:0x204']);
assert.equal(item('counter').value, '42 · 0x2a');
assert.equal(item('message').value, '→ "hi"');
assert.deepEqual(item('message').link, { hex: 'mem:0x206', kind: 'data', label: '"hi"' }, 'a data pointer stays in the data memory');
assert.deepEqual(item('handler').link, { hex: '0x106', kind: 'fn', label: 'sub_106' }, 'a function pointer holds a code word');
const untyped = dataModel({ ...docs['data mem:0x200'], items: [{ name: 'word', address: 0x204, size: 2, layout: { kind: 'unknown', size: 2 } }] }, { fnAt, units });
assert.equal(untyped.rows.find((r) => r.name === 'word').link, undefined, 'a number of no known type points nowhere');
assert.equal(placeOf(mem, units.parse('mem:0x203').offset).key, 'mem:0x202', 'a byte inside an item finds it');
const shown = renderData(mem, { selected: 'mem:0x202' });
assert.match(shown, /<b>mem<\/b> <span>a memory of its own<\/span>/);
assert.match(shown, /data-a="mem:0x202" data-key="mem:0x202"/);
assert.match(shown, /data-to="0x106" data-kind="fn"/);
const known = [{ name: 'c', address_hex: 'mem:0x202', declaration: 'unsigned char c', size: 2 }, { name: 'v', address_hex: 'mem:0x206', declaration: 'signed char v[2]', size: 4 }];
const wideChars = dataModel({ ...docs['data mem:0x200'], items: [] }, { fnAt, units, known });
assert.deepEqual(['c', 'v'].map((n) => wideChars.rows.find((r) => r.name === n)).map((r) => [r.size, r.value]),
  [[2, '518 · 0x206'], [4, '{26984, 0}']], 'a char takes the size the engine gives');
checks.push('data window and pointers');

// ── a data window in the code memory ───────────────────────────────────────
const code = dataModel(docs['data 0x200'], { fnAt, units, known: [{ name: 'counter', address_hex: 'mem:0x200', declaration: 'char counter', size: 1 }] });
assert.equal(code.rows.some((r) => r.name === 'counter'), false, 'mem:0x200 is not code word 0x200');
const text = (value) => code.rows.find((r) => r.value === value);
assert.equal(text('"hello"').hex, '0x200');
assert.equal(text('"world"').hex, '0x203+1', 'text that starts inside a word');
assert.equal(placeOf(code, units.parse('0x204').offset).key, '0x203+1');
assert.equal(rowOf(code, '0x203+1').size, 6);
assert.equal(code.rows.some((r) => r.kind === 'uninit'), false, 'an image\'s bytes are its own, though no file holds them');
assert.match(renderData(code), /data that never changes · 200–207</);
checks.push('text inside a word');

// ── uses ───────────────────────────────────────────────────────────────────
const { uses } = docs['uses mem:0x200 10'];
assert.deepEqual(usesOf(uses, 0x202n, 2, undefined, mem).map((g) => [g.fn, g.sites, [...g.kinds]]), [['0x106', ['0x106', '0x108'], ['read', 'write']]]);
assert.deepEqual(usesOf([{ to_hex: '0x203', to_byte_offset: 1, address_hex: '0x100', at_hex: '0x100', kind: 'read' }], 0x407n, 1, undefined, code).length, 1);
checks.push('uses');

// ── the code's globals and the assembly's links ────────────────────────────
assert.deepEqual(main.globals.map((g) => [g.name, g.address_hex]), [['counter', 'mem:0x200']]);
const segs = lineSegments(main);
const index = buildIndex(main, segs.segs, {});
const c = renderC(main, { index, segs: segs.segs, preamble: segs.preamble, words: true, fnByName: new Map() });
assert.match(c, /data-gaddr="mem:0x200"[^>]*>counter</);
const refs = docs['xrefs 0x100'].data_refs.map((r) => ({ ...r, address_hex: units.place(r) }));
const ctx = {
  units, fnByAddr: byAddr, nameOf: (f) => f.name, insnIndex: new Map(main.instructions.map((x, i) => [x.address_hex, i])),
  refsAt: (hex) => refs.filter((r) => r.at_hex === hex),
};
assert.match(linkOperands(main.instructions[0], ctx), /^0x20c <span [^>]*>→<\/span> <a class="xt" data-goto="0x106">word 0x106<\/a> <span class="d2muted">&lt;sub_106&gt;<\/span>$/,
  'the decoder spells a call in bytes; the word beside it is the link');
assert.deepEqual([main.instructions[0].text, spellInsn(main.instructions[0]).operands], ['call 0x20c → word 0x106', '0x20c → word 0x106']);
assert.match(linkOperands(main.instructions[0], { ...ctx, fnByAddr: new Map() }), /data-goto="0x106" data-code="1">word 0x106<\/a>$/, 'code no listed function holds is still code');
assert.equal(main.instructions[1].word_note, '', 'a data address is not a branch');
assert.equal(units.wordNote('0x20', ['0x10']), ' → word 0x10', 'a relative branch too');
assert.equal(units.wordNote('0x10', ['0x10']), '', 'a decoder that spells words needs no note');
assert.equal(BYTES.wordNote('0x10', ['0x10']), '');
assert.match(linkOperands(main.instructions[1], ctx), /^R24, ?<a class="xt xd" data-goto="mem:0x200">0x200<\/a> <span class="d2muted">&lt;counter&gt;<\/span>$/);
assert.doesNotMatch(linkOperands(main.instructions[1], { ...ctx, refsAt: () => [] }), /<a/, 'a bare number names no memory');
assert.match(linkOperands({ ...main.instructions[0], operands: 'near', word_note: '' }, ctx), /^near <span class="d2muted">&lt;<a class="xt" data-goto="0x106">sub_106<\/a>&gt;<\/span>$/);
assert.deepEqual(localCallees(main, byAddr, { words: true }).map((r) => [r.address_hex, r.name, r.at_hex]), [['0x106', 'sub_106', '0x100']]);
const loop = [
  { address_hex: '0x10', size: 4, mnemonic: 'cp', lines: [], flow: null, targets_hex: [] },
  { address_hex: '0x12', size: 2, mnemonic: 'brne', operands: '0x20', lines: [3], flow: 'cjump', targets_hex: ['0x10'] },
  { address_hex: '0x13', size: 2, mnemonic: 'ret', operands: '', lines: [], flow: 'return', targets_hex: [] },
];
assert.deepEqual(branchArrows(loop, { words: true }).edges, [{ from: 1, to: 0, lane: 0 }]);
const overlapped = [
  { address_hex: '0xf', size: 2, mnemonic: 'rjmp', lines: [2], flow: 'jump', targets_hex: ['0x10'] },
  loop[0],
  { ...loop[2], address_hex: '0x11', lines: [9, 10] },
  { ...loop[2], address_hex: '0x12', lines: [3, 4] },
];
assert.deepEqual(inferLines(overlapped, 'avr', { unit: 2 })[1].lines, [3], 'a four-byte instruction falls through to the second next word');
const ranges = [];
const large = await dataUsers(wide, '0x100+1', 16385, async (start, len) => {
  ranges.push([start, len]);
  return { uses: [{ to_hex: start, at_hex: '0x108' }, { to_hex: start, to_byte_offset: 1, at_hex: '0x109' }] };
});
assert.deepEqual(ranges, [['0x100', 16383], ['0x1655', 3]]);
assert.deepEqual(large.callers.map((u) => u.from_hex), ['0x109', '0x108', '0x109']);
checks.push('globals and assembly links');

// ── directives ─────────────────────────────────────────────────────────────
const aliases = new Session();
aliases.importText('data 0x200 char a\ndata [code,0x200] char b', { words: true, codeSpace: 'code' });
assert.deepEqual(aliases.globalAssertions(), ['data 0x200 char b']);
const session = new Session();
session.setData('mem:0x200', 'char', 'flag');
session.setData('0x200', 'char[6]', 'hello');
assert.deepEqual(session.globalAssertions(), ['data [mem,0x200] char flag', 'data 0x200 char hello[6]']);
const again = new Session();
again.importText([...session.globalAssertions(), 'bytes 0x100 0000', 'bytes 0x102 0000'].join('\n'), { words: true });
assert.equal(again.records.get('data:mem:0x200').name, 'flag');
assert.equal(again.bytes.size, 0);
assert.deepEqual(again.globalAssertions(), [...session.globalAssertions(), 'bytes 0x100 0000', 'bytes 0x102 0000'], 'word addresses are not joined as if they were bytes');

const replica = new Replica('aaaaaaaa');
for (const [key, value] of registersOf(session)) assert.ok(validOp(replica.set(key, value)), key);
const other = new Session();
applyRegisters(other, replica, [...replica.regs.keys()]);
assert.deepEqual(other.globalAssertions(), session.globalAssertions(), 'another page makes the same globals');
assert.equal(recordKeyOf('data:mem:0x200:name'), 'data:mem:0x200');
assert.ok(validAnchor('b:0x203+1') && validAnchor('b:mem:0x200') && validAnchor('b:0x401000'));
assert.ok(!validAnchor('a:mem:0x200') && !validAnchor('b:mem 0x200') && !validAnchor('b:0x203+'));
checks.push('directives and live sessions');

// ── data memory the file does not hold ─────────────────────────────────────
const absent = { address: 0x200, address_hex: '0x200', space: 'mem', start: 0x200, start_hex: '0x200', size: 8, bytes: '', items: [], target: { pointer_size: 2 } };
const holes = dataModel(absent, { units, marks: [0x202n, 0x203n, 0x900n] });
assert.deepEqual(holes.rows.map((r) => [r.kind, r.hex, r.size]), [['missing', 'mem:0x200', 2], ['missing', 'mem:0x202', 1], ['missing', 'mem:0x203', 5]], 'a row for each address something uses');
const sizes = { int: 2, long: 4, pointer: 2 };
assert.deepEqual(['int', 'unsigned', 'unsigned int', 'long', 'int[3]', 'char *', 'short'].map((t) => typeSize(t, { bits: 16, sizes })), [2, 2, 2, 4, 6, 2, 2]);
assert.equal(typeSize('int'), 4);
assert.equal(layoutOfDecl('int n', 'n', { intSize: 2 }).size, 2);
const saved = new Session().toFileText({ binary: 'flash.hex', processor: 'avr8:LE:16:default' });
assert.match(saved, /^# processor: avr8:LE:16:default$/m);
assert.ok(!/replay|kuna decompile/.test(saved), 'no command the command line cannot run');
checks.push('data memory not in the file; int and long as the target has them');

console.log(`DECOMPILE WORDS OK — ${checks.join('; ')}`);

// decompile-session.mjs — the study view's edit session, from the source tree
// with no build: how edits become `--assert` directives (merging, pinning,
// scoping, qualification after a function rename, parameters through
// `prototype`), byte runs, the `.kuna` file round trip, outcomes, undo, the
// C declarators behind it, and the localStorage store.
import assert from 'node:assert/strict';
import { Session, stripComment, shellQuote, cliCommand, isGlobalRaw } from '../decompile/session.js';
import {
  validateIdent, validateCType, cDeclare, parseSignature, buildPrototype, typeSize, resizeNote, knownTypes, normalizeType,
} from '../decompile/ctype.js';
import { SessionStore, fnv1a32, hashBytes, legacyKey, sessionKey } from '../decompile/persist.js';

const checks = [];
assert.equal(sessionKey('sha256:ab'), 'sha256:ab', 'a file that names its processor keeps its key');
assert.notEqual(sessionKey('sha256:ab', 'avr8:LE:16:default'), sessionKey('sha256:ab', 'avr8:LE:16:default@32'));
const MAIN = '0x1198';
const SUM = '0x1161';
const names = new Map([[MAIN, 'main'], [SUM, 'sum_to']]);

// ── merge and pin rules ────────────────────────────────────────────────────
{
  const s = new Session();
  s.setVar(MAIN, 'v1', { name: 'total' });
  assert.deepEqual(s.assertionsFor(MAIN), ['name v1 total']);
  s.setVar(MAIN, 'v1', { type: 'unsigned long' });
  assert.deepEqual(s.assertionsFor(MAIN), ['type v1 unsigned long total'], 'rename + retype merge into one pinned type');
  s.setVar(MAIN, 'v1', { name: null });
  assert.deepEqual(s.assertionsFor(MAIN), ['type v1 unsigned long v1'], 'a bare retype pins the current name');
  s.setVar(MAIN, 'v1', { type: 'char[16]', name: 'buf' });
  assert.deepEqual(s.assertionsFor(MAIN), ['type v1 char buf[16]'], 'arrays declare the name inside');
  s.setVar(MAIN, 'v1', { type: null, name: null });
  assert.equal(s.size, 0, 'clearing both fields removes the record');
  s.setVar(MAIN, 'v1', { name: 'v1' });
  assert.equal(s.size, 0, 'renaming to the original name is no edit');

  // display name → symbol
  s.setVar(MAIN, 'v1', { name: 'total' });
  assert.equal(s.symbolOf(MAIN, 'total'), 'v1');
  assert.equal(s.symbolOf(MAIN, 'argc'), 'argc');
  assert.equal(s.symbolOf(SUM, 'total'), 'total', 'records are per function');
  s.setVar(MAIN, s.symbolOf(MAIN, 'total'), { name: 'sum' });
  assert.deepEqual(s.assertionsFor(MAIN), ['name v1 sum'], 'renaming a renamed local keys on the symbol');
  checks.push('merge/pin/display-name');
}

// ── scoping: unqualified for inspect, current-name-qualified for export ────
{
  const s = new Session();
  s.setVar(MAIN, 'v1', { name: 'total' });
  s.setVar(SUM, 'v1', { name: 'i' });
  s.setComment(MAIN, '0x11b5', 'calls add first');
  s.setProto(SUM, 'long sum_to(int count)');
  s.setTypedef('pair', 'typedef struct pair { int a; int b; } pair;');
  s.setData('0x4010', 'int', 'counter');
  s.setByte(0x11e1n, 0x90, 0xe8);
  s.addRaw('readonly 0x2000+8');
  s.addRaw('flow sum_to::0x1190 branch');
  assert.deepEqual(s.assertionsFor(MAIN), [
    'typedef typedef struct pair { int a; int b; } pair;',
    'data 0x4010 int counter',
    'prototype 0x1161 long sum_to(int count)',
    'bytes 0x11e1 90',
    'readonly 0x2000+8',
    'name v1 total',
    'comment 0x11b5 calls add first',
  ], 'inspect: globals then this function, unqualified, in replay order');
  assert.deepEqual(s.assertionsFor(SUM).slice(-1), ['name v1 i']);
  assert.deepEqual(s.globalAssertions(), s.assertionsFor('0xdead'), 'list gets only the global directives');
  s.setFunctionName(SUM, 'summation');
  const nameOf = (a) => s.functionName(a) || names.get(a);
  assert.deepEqual(s.allAssertions(nameOf), [
    'typedef typedef struct pair { int a; int b; } pair;',
    'data 0x4010 int counter',
    'function 0x1161=summation',
    'prototype 0x1161 long sum_to(int count)',
    'bytes 0x11e1 90',
    'readonly 0x2000+8',
    'flow sum_to::0x1190 branch',
    'name main::v1 total',
    'name summation::v1 i',
    'comment main::0x11b5 calls add first',
  ], 'export: qualified with the CURRENT name, after the function rename');
  assert.ok(!isGlobalRaw('flow 0x10 return') && !isGlobalRaw('name v1 x') && isGlobalRaw('param f::0 RDI int x') && isGlobalRaw('volatile 0x5+4'));
  checks.push('unqualified/qualified scoping');
}

// ── parameters go through prototype ────────────────────────────────────────
{
  const sig = parseSignature('long sum_to(int n)');
  sig.params[0].name = 'count';
  assert.equal(buildPrototype(sig), 'long sum_to(int count)');
  const main = parseSignature('int main(int argc,char **argv)');
  main.params[1].type = 'char *[4]';
  assert.equal(buildPrototype(main), 'int main(int argc, char *argv[4])');
  assert.equal(buildPrototype(parseSignature('void f(void)')), 'void f(void)');
  // An import's stub: the macro names no parameter, and kuna takes no declaration that has it.
  assert.equal(buildPrototype(parseSignature('unsigned long strfry(KUNA_ANY_ARGS)')), 'unsigned long strfry(void)');
  assert.equal(buildPrototype(parseSignature('char *strdup(const char *s)')), 'char *strdup(const char *s)');
  assert.equal(buildPrototype(parseSignature('int printf(char *fmt, ...)')), 'int printf(char *fmt, ...)');
  assert.equal(buildPrototype(parseSignature('int g(int (*cb)(int), char buf[16])')), 'int g(int (*cb)(int), char buf[16])');
  assert.equal(parseSignature('void * __stdcall Load(void *p)').conv, '__stdcall');
  assert.equal(parseSignature('not a prototype'), null);
  checks.push('prototype for params');
}

// ── declarators, validation, sizes ─────────────────────────────────────────
assert.equal(cDeclare('char[16]', 'buf'), 'char buf[16]');
assert.equal(cDeclare('int *', 'p'), 'int *p');
assert.equal(cDeclare('char **', 'argv'), 'char **argv');
assert.equal(cDeclare('int (*)(int)', 'fp'), 'int (*fp)(int)');
assert.equal(cDeclare('unsigned  long', 'n'), 'unsigned long n');
assert.equal(normalizeType('char  * *'), 'char **');
assert.equal(validateIdent('total'), null);
assert.match(validateIdent('9lives'), /letters/);
assert.match(validateIdent('int'), /keyword/);
assert.equal(validateCType('unsigned int'), null);
assert.equal(validateCType('struct pair *'), null);
assert.match(validateCType('int; x'), /cannot contain/);
assert.match(validateCType('int int int (('), /not a C type/);
for (const t of ['char *', 'int **', 'char * const *', 'char *const', 'unsigned long long int', 'char[16]', 'struct foo *[4]', 'void (*)(int)']) {
  assert.equal(validateCType(t), null, `${t} is a C type`);
}
{
  const t0 = performance.now();
  assert.match(validateCType('A' + '*'.repeat(5000) + '!'), /not a C type/);
  assert.ok(performance.now() - t0 < 200, 'a long run of stars is rejected in linear time');
}
assert.equal(typeSize('unsigned int'), 4);
assert.equal(typeSize('long'), 8);
assert.equal(typeSize('long', { llp64: true }), 4);
assert.equal(typeSize('char *', { bits: 32 }), 4);
assert.equal(typeSize('char[16]'), 16);
assert.equal(typeSize('undefined8'), 8);
assert.equal(typeSize('struct mystery'), null);
assert.ok(knownTypes({ types: [{ name: 'pair' }], typedefs: ['node'] }).includes('node'));
{
  const local = (size, next, storage) => resizeNote({ name: 'v3', size, type: 'some_type', next, storage });
  assert.equal(local(4, 4, 'stack - 0x18'), '', 'the same size says nothing');
  assert.equal(local(null, 4, 'stack - 0x18'), '', 'an unknown size says nothing');
  assert.equal(local(4, null, 'eax'), '');
  assert.match(local(4, 8, 'eax'), /takes 4 bytes and some_type takes 8\. Only a variable on the stack .* will not apply/);
  assert.match(local(4, 8), /will not apply/, 'nothing says it is on the stack');
  assert.match(local(4, 8, 'stack - 0x18'), /also cover the 4 bytes after it, and the variables there become part of it/);
  assert.match(local(8, 1, 'rax | stack - 0x18'), /the other 7 bytes become variables of their own/);
  assert.doesNotMatch(local(8, 1, 'stack - 0x18'), /will not apply/);
}
checks.push('cDeclare/validate/typeSize/resizeNote');

// ── byte runs ──────────────────────────────────────────────────────────────
{
  const s = new Session();
  s.setByte(0x11e1n, 0x90, 0xe8);
  s.setByte(0x11e2n, 0x90, 0x6a);
  s.setByte(0x11e4n, 0x90, 0xff);
  assert.deepEqual(s.globalAssertions(), ['bytes 0x11e1 9090', 'bytes 0x11e4 90'], 'contiguous bytes form one run');
  s.setByte(0x11e2n, 0x6a, 0x6a);
  assert.deepEqual(s.globalAssertions(), ['bytes 0x11e1 90', 'bytes 0x11e4 90'], 'writing the original byte removes it');
  s.remove('bytes:0x11e4');
  assert.deepEqual(s.globalAssertions(), ['bytes 0x11e1 90']);
  s.setByte(0xffffffff81000000n, 0xcc, 0);
  assert.deepEqual(s.globalAssertions().at(-1), 'bytes 0xffffffff81000000 cc', '64-bit addresses stay exact');
  checks.push('byte runs');
}

// ── outcomes ───────────────────────────────────────────────────────────────
{
  const s = new Session();
  const k1 = s.setVar(MAIN, 'v1', { name: 'total' });
  const k2 = s.setVar(MAIN, 'v999', { name: 'nope' });
  s.assertionsFor(MAIN);
  assert.equal(s.statusOf(k1), 'pending');
  s.recordOutcomes([
    { directive: 'name v1 total', status: 'applied', detail: null, fatal: false },
    { directive: 'name v999 nope', status: 'rejected', detail: 'No symbol named: v999', fatal: false },
  ], s.prepare({ func: MAIN }));
  assert.equal(s.statusOf(k1), 'applied');
  assert.equal(s.statusOf(k2), 'rejected');
  const rows = s.entries((a) => names.get(a));
  assert.deepEqual(rows.map((r) => [r.text, r.status, r.detail]), [
    ['name main::v1 total', 'applied', null],
    ['name main::v999 nope', 'rejected', 'No symbol named: v999'],
  ]);
  checks.push('outcomes');
}

// ── a changed or deleted record never shows its old outcome ────────────────
{
  const s = new Session();
  const k = s.setVar(MAIN, 'v1', { name: 'total' });
  s.assertionsFor(MAIN);
  s.recordOutcomes([{ directive: 'name v1 total', status: 'applied' }], s.prepare({ func: MAIN }));
  assert.equal(s.statusOf(k), 'applied');
  s.setVar(MAIN, 'v1', { name: 'sum' });
  assert.equal(s.statusOf(k), 'pending', 'a changed record is pending again');
  s.assertionsFor(MAIN);
  s.recordOutcomes([{ directive: 'name v1 sum', status: 'rejected', detail: 'x' }], s.prepare({ func: MAIN }));
  s.setVar(MAIN, 'v1', { name: null, type: null });
  s.setVar(MAIN, 'v1', { name: 'again' });
  assert.equal(s.statusOf(k), 'pending', 'a deleted then re-created record starts pending');
  s.setByte(0x11e1n, 0x90, 0xe8);
  s.globalAssertions();
  s.recordOutcomes([{ directive: 'bytes 0x11e1 90', status: 'applied' }], s.prepare());
  assert.equal(s.statusOf('bytes:0x11e1'), 'applied');
  s.remove('bytes:0x11e1');
  s.setByte(0x11e1n, 0x90, 0xe8);
  assert.equal(s.statusOf('bytes:0x11e1'), 'pending', 'a re-created patch starts pending');
  s.recordOutcomes([{ directive: 'bytes 0x11e1 90', status: 'applied' }], s.prepare());
  s.setByte(0x11e1n, 0xe8, 0xe8);
  s.setByte(0x11e1n, 0x90, 0xe8);
  assert.equal(s.statusOf('bytes:0x11e1'), 'pending', 'reverting a byte forgets its outcome');
  const c = s.setComment(MAIN, '0x11b5', 'a');
  s.assertionsFor(MAIN);
  s.recordOutcomes([{ directive: 'comment 0x11b5 a', status: 'applied' }], s.prepare({ func: MAIN }));
  const snap = s.snapshot();
  s.setComment(MAIN, '0x11b5', 'b');
  s.recordOutcomes([]);
  s.restore(snap);
  assert.equal(s.statusOf(c), 'pending', 'undoing to a different record is pending until the engine answers');
  checks.push('outcomes follow record changes');
}

// ── function-scoped raw directives are bound and sent ──────────────────────
{
  const s = new Session();
  const byName = new Map([['main', MAIN], ['sum_to', SUM]]);
  s.importText('flow 0x11c7 return\nflow sum_to::0x1190 branch\nparam sum_to::0 RDI int count\nflow nowhere::0x10 call\n', {
    resolveFunc: (n) => byName.get(n) || null, bindTo: MAIN,
  });
  assert.deepEqual(s.assertionsFor(MAIN), ['flow 0x11c7 return', 'param sum_to::0 RDI int count'], 'an unqualified flow binds to the open function');
  assert.deepEqual(s.assertionsFor(SUM), ['flow 0x1190 branch', 'param sum_to::0 RDI int count'], 'a qualified one to its function, sent unqualified');
  assert.deepEqual(s.allAssertions((a) => names.get(a)), [
    'flow main::0x11c7 return', 'flow sum_to::0x1190 branch', 'param sum_to::0 RDI int count', 'flow nowhere::0x10 call',
  ], 'export qualifies them in file order; an unresolved qualifier stays verbatim');
  const key = [...s.records].find(([, r]) => r.text === 'flow 0x11c7 return')[0];
  s.replaceWith(key, 'flow main::0x11c7 callreturn', { resolveFunc: (n) => byName.get(n) || null, bindTo: MAIN });
  assert.ok(s.assertionsFor(MAIN).includes('flow 0x11c7 callreturn'), 'a rail edit of a raw directive stays bound');
  const c = new Session();
  const ck = c.setComment(SUM, '0x1174', 'loop start');
  c.replaceWith(ck, 'comment sum_to::0x1174 the loop starts here', { resolveFunc: (n) => byName.get(n) || null, bindTo: MAIN });
  assert.deepEqual(c.assertionsFor(SUM), ['comment 0x1174 the loop starts here'], 'editing a comment keeps it a typed, sent record');
  assert.deepEqual(c.assertionsFor(MAIN), []);
  checks.push('bound raw directives');
}

// ── a directive the engine cannot parse stops being sent ───────────────────
{
  const s = new Session();
  const good = s.setVar(MAIN, 'v1', { name: 'total' });
  const bad = s.addRaw('bytes 0x10 zz');
  assert.deepEqual(s.assertionsFor(MAIN), ['bytes 0x10 zz', 'name v1 total']);
  assert.deepEqual(s.markRefused('bytes 0x10 zz', 'error: --assert "bytes 0x10 zz": not hex', s.prepare({ func: MAIN })), [bad]);
  assert.deepEqual(s.markRefused('never sent', 'x', s.prepare({ func: MAIN })), []);
  assert.deepEqual(s.assertionsFor(MAIN), ['name v1 total'], 'refused directives are not sent');
  assert.deepEqual(s.allAssertions((a) => names.get(a)), ['name main::v1 total'], 'nor exported as directives');
  assert.deepEqual(s.entries((a) => names.get(a)).map((e) => [e.text, e.status]), [['bytes 0x10 zz', 'refused'], ['name main::v1 total', 'pending']], 'the rail still lists it');
  assert.match(s.toFileText({ nameOf: (a) => names.get(a) }), /# refused by the engine, not replayed: bytes 0x10 zz/);
  s.replaceWith(bad, 'bytes 0x10 90');
  assert.deepEqual(s.assertionsFor(MAIN), ['bytes 0x10 90', 'name v1 total'], 'an edit makes it eligible again');
  assert.equal(s.statusOf(good), 'pending');
  const twice = new Session();
  const first = twice.addRaw('readonly 0x2000');
  const second = twice.addRaw('readonly 0x2000');
  assert.deepEqual(twice.globalAssertions(), ['readonly 0x2000', 'readonly 0x2000']);
  assert.deepEqual(twice.markRefused('readonly 0x2000', 'no size', twice.prepare()), [first, second], 'two records with one refused text: both are refused');
  assert.deepEqual(twice.globalAssertions(), [], 'so what the page sends matches what the request sent (no re-inspect loop)');
  twice.globalAssertions();
  twice.refused.clear();
  twice.globalAssertions();
  twice.recordOutcomes([{ directive: 'readonly 0x2000', status: 'rejected' }], twice.prepare());
  assert.deepEqual([twice.statusOf(first), twice.statusOf(second)], ['rejected', 'rejected'], 'an outcome reaches every record with that text');
  checks.push('refused directives');
}

// ── an outcome belongs to the request that produced it ─────────────────────
{
  const s = new Session();
  const a = s.setVar('0x1000', 'local_10', { name: 'i' });
  const b = s.setVar('0x2000', 'local_10', { name: 'i' });
  s.assertionsFor('0x1000');
  assert.deepEqual(s.assertionsFor('0x2000'), ['name local_10 i']);
  s.recordOutcomes([{ directive: 'name local_10 i', status: 'rejected' }], s.prepare({ func: '0x2000' }));
  assert.deepEqual([s.statusOf(a), s.statusOf(b)], ['pending', 'rejected'], 'inspecting 0x2000 says nothing of 0x1000\'s record with the same text');
  s.assertionsFor('0x1000');
  assert.deepEqual(s.markRefused('name local_10 i', 'no', s.prepare({ func: '0x1000' })), [a], 'and a refusal marks only the records of that request');
  const g = s.addRaw('readonly 0x2000+8');
  s.globalAssertions();
  s.recordOutcomes([{ directive: 'readonly 0x2000+8', status: 'applied' }], s.prepare());
  assert.equal(s.statusOf(g), 'applied', 'a global directive, in the request that listed the program');
  const many = new Session();
  for (let i = 0; i < 3000; i++) many.setByte(BigInt(0x10000 + i * 4), 0x90, 0);
  const all = many.prepare();
  const rows = all.texts.map((directive) => ({ directive, status: 'applied' }));
  const t0 = performance.now();
  many.recordOutcomes(rows, all);
  assert.ok(performance.now() - t0 < 300, `3000 patched runs: their outcomes are recorded without re-sorting the bytes per row (${Math.round(performance.now() - t0)} ms)`);
  assert.equal(many.statusOf('bytes:0x10004'), 'applied');
  checks.push('outcomes scoped to their request');
}

// ── a request's refusals and outcomes are resolved against what it sent ─────
{
  const s = new Session();
  s.setRaw('raw:ana00000:1', 'bytes 0x10 zz');
  s.setComment(MAIN, '0x11b5', 'note');
  const req = s.prepare({ func: MAIN });
  s.setRaw('raw:ana00000:1', 'bytes 0x10 90');
  assert.deepEqual(s.markRefused('bytes 0x10 zz', 'bad hex', req), [], 'a record changed while the request was out is not marked with its old text\'s refusal');
  assert.ok(s.assertionsFor(MAIN).includes('bytes 0x10 90'), 'so its new text is still sent');
  s.recordOutcomes([{ directive: 'bytes 0x10 zz', status: 'rejected' }, { directive: 'comment 0x11b5 note', status: 'applied' }], req);
  assert.deepEqual([s.statusOf('raw:ana00000:1'), s.statusOf(`comment:${MAIN}:0x11b5`)], ['pending', 'applied'], 'nor given its old text\'s outcome');
  const t = new Session();
  t.setRaw('raw:ana00000:1', 'bytes 0x10 zz');
  const inFlight = t.prepare({ func: MAIN });
  t.setComment(MAIN, '0x11b5', 'added meanwhile');
  t.prepare({ func: MAIN });
  t.setComment(MAIN, '0x11b5', null);
  t.addRaw('bytes 0x10 zz');
  t.prepare({ func: MAIN });
  assert.deepEqual(t.markRefused('bytes 0x10 zz', 'bad hex', inFlight), ['raw:ana00000:1'], 'a refusal marks the records that request sent, not ones listed since');
  checks.push('a request\'s refusals and outcomes resolved against what it sent');
}

// ── discarding a restored session keeps what was edited after it ──────────
{
  const s = new Session();
  s.setVar(MAIN, 'v1', { name: 'total' });
  s.setComment(MAIN, '0x11b5', 'old note');
  s.setByte(0x11e1n, 0x90, 0xe8);
  const mark = s.mark();
  s.setComment(MAIN, '0x11b5', 'edited after the restore');
  s.setVar(SUM, 'v1', { name: 'i' });
  s.setByte(0x11e2n, 0x90, 0x6a);
  assert.equal(s.discardMarked(mark), 2, 'the unchanged rename and patch go');
  assert.deepEqual(s.allAssertions((a) => names.get(a)), ['bytes 0x11e2 90', 'name sum_to::v1 i', 'comment main::0x11b5 edited after the restore']);
  checks.push('discard only the restored edits');
}

// ── undo / redo ────────────────────────────────────────────────────────────
{
  const s = new Session();
  let snap = s.snapshot();
  s.setVar(MAIN, 'v1', { name: 'total' });
  s.pushUndo(snap);
  snap = s.snapshot();
  s.setByte(0x11e1n, 0x90, 0xe8);
  s.pushUndo(snap);
  assert.equal(s.size, 2);
  assert.ok(s.undo());
  assert.deepEqual(s.globalAssertions(), [], 'undo removed the patch');
  assert.equal(s.size, 1);
  assert.ok(s.undo());
  assert.equal(s.size, 0);
  assert.equal(s.undo(), false, 'nothing left to undo');
  assert.ok(s.redo() && s.redo());
  assert.equal(s.size, 2);
  assert.equal(s.redo(), false);
  snap = s.snapshot();
  s.setComment(MAIN, '0x11b5', 'x');
  s.pushUndo(snap);
  assert.equal(s.canRedo, false, 'a new edit drops the redo branch');
  for (let i = 0; i < 150; i++) s.pushUndo(s.snapshot());
  assert.equal(s.undoStack.length, 100, 'undo history is capped');
  checks.push('undo/redo');
}

// ── the .kuna file and the CLI's comment rule ──────────────────────────────
assert.equal(stripComment('name v1 x # worked out from strings'), 'name v1 x');
assert.equal(stripComment('# a comment'), '');
assert.equal(stripComment('   # indented comment'), '');
assert.equal(stripComment('\tname v1 x'), 'name v1 x');
assert.equal(stripComment('comment 0x10 a#b'), 'comment 0x10 a#b', 'a # inside a token is text');
assert.equal(stripComment('comment 0x10 see #3'), 'comment 0x10 see', 'the CLI cuts at " #" even in a comment');
assert.equal(shellQuote('sample.elf'), 'sample.elf');
assert.equal(shellQuote('my file.elf'), "'my file.elf'");
assert.equal(shellQuote("it's"), "'it'\\''s'");
assert.equal(cliCommand('sample.elf', 'main'), 'kuna decompile sample.elf main --assert @sample.elf.kuna');
assert.equal(cliCommand('a b.exe', 'sub_401000'), "kuna decompile 'a b.exe' sub_401000 --assert @'a b.exe.kuna'");
{
  const s = new Session();
  s.setVar(MAIN, 'v1', { name: 'total', type: 'unsigned long' });
  s.setVar(SUM, 'v1', { name: 'i' });
  s.setProto(SUM, 'long sum_to(int count)');
  s.setFunctionName(SUM, 'summation');
  s.setComment(MAIN, '0x11b5', 'calls add first');
  s.setData('0x4010', 'char[8]', 'tag');
  s.setByte(0x11e1n, 0x90, 0xe8);
  s.addRaw('flow summation::0x1190 branch');
  const nameOf = (a) => s.functionName(a) || names.get(a);
  const text = s.toFileText({ binary: 'sample.elf', hash: 'sha256:ab', time: new Date(0), target: 'main', nameOf });
  const lines = text.trim().split('\n');
  assert.equal(lines[0], '# kuna study-view session (one --assert directive per line)');
  assert.ok(lines.includes('# replay: kuna decompile sample.elf main --assert @sample.elf.kuna'));
  assert.ok(lines.includes('# saved: 1970-01-01T00:00:00.000Z'));
  const body = lines.filter((l) => stripComment(l));
  assert.deepEqual(body, [
    'data 0x4010 char tag[8]',
    'function 0x1161=summation',
    'prototype 0x1161 long sum_to(int count)',
    'bytes 0x11e1 90',
    'flow summation::0x1190 branch',
    'type main::v1 unsigned long total',
    'name summation::v1 i',
    'comment main::0x11b5 calls add first',
  ]);
  const byName = new Map([['main', MAIN], ['summation', SUM], ['sum_to', SUM]]);
  const back = new Session();
  const counts = back.importText(text, { resolveFunc: (n) => byName.get(n) || null });
  assert.equal(counts.added, 8);
  assert.equal(counts.raw, 1, 'a directive the page does not model is kept verbatim');
  assert.deepEqual(back.allAssertions((a) => back.functionName(a) || names.get(a)), s.allAssertions(nameOf), 'file round trip');
  const loose = new Session();
  const r = loose.importText('name v1 total\ntype v2 unsigned long\nname v3 x # note\n', { bindTo: MAIN });
  assert.equal(r.unbound, 0);
  assert.deepEqual(loose.assertionsFor(MAIN), ['name v1 total', 'type v2 unsigned long v2', 'name v3 x'], 'unqualified lines bind to the open function');
  const nowhere = new Session();
  assert.equal(nowhere.importText('name v1 total').unbound, 1, 'with nothing open they stay unbound');
  const again = Session.fromJSON(JSON.parse(JSON.stringify(s.toJSON())));
  assert.deepEqual(again.allAssertions(nameOf), s.allAssertions(nameOf), 'JSON round trip (what localStorage holds)');
  assert.equal(Session.fromJSON({ v: 9 }).size, 0, 'an unknown version restores nothing');
  checks.push('.kuna file round trip + stripComment parity + quoting + JSON');
}

// ── persistence ────────────────────────────────────────────────────────────
assert.equal(fnv1a32(new Uint8Array()), '811c9dc5');
assert.equal(fnv1a32(new TextEncoder().encode('a')), 'e40c292c');
assert.equal(fnv1a32(new TextEncoder().encode('foobar')), 'bf9cf968');
if (globalThis.crypto?.subtle) {
  assert.match(await hashBytes(new TextEncoder().encode('abc')), /^sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad$/);
}
assert.equal(await hashBytes(new TextEncoder().encode('abc'), null), 'sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad', 'no WebCrypto: the same SHA-256, computed in JS');
assert.match(legacyKey(new TextEncoder().encode('abc')), /^fnv:[0-9a-f]{16}-3$/, 'the key earlier versions used without WebCrypto, to find what they stored');
{
  const mem = new Map();
  let quota = Infinity;
  const storage = {
    getItem: (k) => (mem.has(k) ? mem.get(k) : null),
    setItem: (k, v) => {
      const used = [...mem].filter(([key]) => key !== k).reduce((n, [, val]) => n + val.length, 0);
      if (used + v.length > quota) throw new Error('QuotaExceededError');
      mem.set(k, v);
    },
    removeItem: (k) => mem.delete(k),
  };
  const store = new SessionStore(storage, { max: 3 });
  for (const h of ['a', 'b', 'c', 'd']) store.save(h, `${h}.elf`, `edits of ${h}`);
  assert.deepEqual(store.index().map((e) => e.hash), ['d', 'c', 'b'], 'LRU keeps the newest three');
  assert.equal(store.load('a'), null, 'the oldest session was evicted');
  assert.equal(store.load('c'), 'edits of c');
  store.save('b', 'b.elf', 'edits of b, again');
  assert.deepEqual(store.index().map((e) => e.hash), ['b', 'd', 'c'], 'saving moves a binary to the front');
  quota = [...mem].reduce((n, [, v]) => n + v.length, 0) + 10;
  assert.ok(store.save('e', 'e.elf', 'x'.repeat(40)), 'a full store evicts until the save fits');
  assert.ok(store.index().length < 4 && store.load('e'));
  quota = 5;
  assert.equal(store.save('f', 'f.elf', 'x'.repeat(100)), false, 'a save that can never fit reports failure');
  store.remove('e');
  assert.equal(store.load('e'), null);
  assert.equal(new SessionStore(null).save('x', 'x', 'y'), false, 'no storage at all is not an error');
  const throwing = new SessionStore({ getItem() { throw new Error('denied'); }, setItem() { throw new Error('denied'); }, removeItem() {} });
  assert.equal(throwing.load('x'), null);
  assert.deepEqual(throwing.index(), []);
  checks.push('store LRU/quota + FNV/SHA-256');
}

// ── the student's own sessions come before a session's copies ─────────────
{
  const mem = new Map();
  let quota = Infinity;
  const storage = {
    getItem: (k) => (mem.has(k) ? mem.get(k) : null),
    setItem: (k, v) => {
      const used = [...mem].filter(([key]) => key !== k).reduce((n, [key, val]) => n + key.length + val.length, 0);
      if (used + k.length + v.length > quota) throw new Error('QuotaExceededError');
      mem.set(k, v);
    },
    removeItem: (k) => mem.delete(k),
    key: (i) => [...mem.keys()][i] ?? null,
    get length() { return mem.size; },
  };
  const shared = new SessionStore(storage, { max: 5, prefix: 'kuna.d2.shared.', indexKey: 'kuna.d2.shared.index' });
  const own = new SessionStore(storage, { spare: shared });
  own.save('a', 'a.elf', 'my work on a'.padEnd(200, '.'));
  own.save('b', 'b.elf', 'my work on b'.padEnd(200, '.'));
  shared.save('c', 'c.elf', 'a session on c'.padEnd(200, '.'));
  shared.save('d', 'd.elf', 'a session on d'.padEnd(200, '.'));
  quota = [...mem].reduce((n, [k, v]) => n + k.length + v.length, 0) + 50;
  assert.ok(own.save('e', 'e.elf', 'my work on e'.padEnd(200, '.')), 'the new save fits');
  assert.ok(own.load('a') && own.load('b') && own.load('e'), 'no own session was evicted for it');
  assert.equal(shared.index().length < 2, true, 'a session\'s copy made room first');
  const big = new Uint8Array(64 << 20);
  const t0 = performance.now();
  assert.equal(own.loadMoving('f', big, 'f.elf'), null);
  assert.ok(performance.now() - t0 < 50, `a first-time open with nothing stored reads no bytes (${(performance.now() - t0).toFixed(1)} ms)`);
  const bytes = new TextEncoder().encode('an old program');
  mem.set(`kuna.d2.session.${legacyKey(bytes)}`, 'saved by an earlier version');
  quota = Infinity;
  assert.equal(own.loadMoving('g', bytes, 'g.elf'), 'saved by an earlier version', 'an earlier version\'s entry is still found');
  assert.equal(own.load('g'), 'saved by an earlier version', 'and moved to the current key');
  assert.equal(mem.has(`kuna.d2.session.${legacyKey(bytes)}`), false);
  checks.push('own sessions before a session\'s copies; the old key worked out only when one is stored');
}

console.log(`DECOMPILE SESSION OK — ${checks.join('; ')}`);

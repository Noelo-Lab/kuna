// session.js — the student's edits, held as the `--assert` directives the
// engine replays on every request (each wasm call is a fresh process, so the
// session IS the directive list). Records are keyed by what they describe,
// so a rename and a retype of one local merge into one pinned `type`
// directive, and writing a byte back to its original value removes the patch.
// The same records export as a `.kuna` file the native CLI replays verbatim:
//   kuna decompile <binary> <function> --assert @<binary>.kuna
// Directives go out grouped by kind, each kind in the order its records were
// first made (a later edit keeps a record's place), since some depend on
// earlier ones: a type definition on another, the later of two raw
// directives winning, a rename that frees a name another takes. In a live
// session `orderOf` gives that order from the shared registers instead, so
// every page sends the same list. DOM-free.
import { cDeclare, parseParam } from './ctype.js';

const ORDER = ['typedef', 'data', 'fn', 'proto', 'bytes', 'raw', 'var', 'comment'];
export const UNDO_MAX = 100;

/** How long a value in a directive may be, by what it is. */
export const TEXT_LIMITS = Object.freeze({ name: 200, type: 512, decl: 2048, typedef: 8192, comment: 4096, raw: 4096 });

/** A control character or a line break (U+2028, U+2029 included). */
export const CONTROL = /[\u0000-\u001f\u007f-\u009f\u2028\u2029]/;

/**
 * Why `text` cannot go into a directive, or null: it is too long, holds a
 * control character or a line break (it would start a second directive in a
 * .kuna file), or a `#` at its start or after a space (the .kuna reader cuts
 * the line there).
 */
export function directiveTextProblem(text, max = TEXT_LIMITS.raw) {
  const t = String(text ?? '');
  if (t.length > max) return `that is too long (at most ${max} characters)`;
  if (CONTROL.test(t)) return 'a directive cannot hold a line break or a control character';
  if (/(^|\s)#/.test(t)) return 'a directive cannot hold " #" or start with # (the .kuna file reads that as a comment)';
  return null;
}

/** The same for a C declaration (a type or a signature), which also never holds `@`. */
export function declarationProblem(text, max = TEXT_LIMITS.decl) {
  return directiveTextProblem(text, max) || (String(text ?? '').includes('@') ? 'a C declaration cannot hold @' : null);
}

/** Order two directives of one kind by `orderOf` (records it does not know yet come last). */
function byBirth(orderOf) {
  return (a, b) => {
    const x = orderOf(a.key);
    const y = orderOf(b.key);
    if (x && y && (x[0] !== y[0] || x[1] !== y[1])) return x[0] !== y[0] ? x[0] - y[0] : (x[1] < y[1] ? -1 : 1);
    if (x && !y) return -1;
    if (!x && y) return 1;
    return a.key < b.key ? -1 : a.key > b.key ? 1 : 0;
  };
}

/** Strip a `#` comment the way the CLI's `@FILE` reader does (` #`, or a leading `#`). */
export function stripComment(line) {
  const at = line.indexOf(' #');
  if (at >= 0) return line.slice(0, at).trim();
  const t = line.trim();
  return t.startsWith('#') ? '' : t;
}

/** POSIX-shell quoting for one argument. */
export function shellQuote(s) {
  const text = String(s);
  if (/^[A-Za-z0-9_./@:=+,%-]+$/.test(text)) return text;
  return `'${text.replace(/'/g, `'\\''`)}'`;
}

/** The native command that replays a session file against one function. */
export function cliCommand(fileName, target, sessionFile = `${fileName}.kuna`) {
  return `kuna decompile ${shellQuote(fileName)} ${shellQuote(target)} --assert @${shellQuote(sessionFile)}`;
}

const hex = (big) => '0x' + big.toString(16);

/** `name S N`, or `type S <T N>` (the name pinned so a retype cannot renumber it). */
function varDirective(rec, qualifier) {
  const sym = qualifier ? `${qualifier}::${rec.sym}` : rec.sym;
  if (rec.type) return `type ${sym} ${cDeclare(rec.type, rec.name || rec.sym)}`;
  return `name ${sym} ${rec.name}`;
}

const SCOPED = new Set(['name', 'type', 'comment', 'flow', 'callproto']);

/** `flow 0x10 return` qualified with `f` → `flow f::0x10 return`. */
function qualifyRaw(text, qualifier) {
  const m = /^(\S+)\s+(\S+)(.*)$/.exec(text);
  return m && qualifier ? `${m[1]} ${qualifier}::${m[2]}${m[3]}` : text;
}

/** A global's place as `data` takes it: `mem:0x200` → `[mem,0x200]`. */
const dataLocation = (addr) => addr.replace(/^([^:]+):(.+)$/, '[$1,$2]');

function recordDirective(rec, qualifier) {
  switch (rec.kind) {
    case 'var': return varDirective(rec, qualifier);
    case 'comment': return `comment ${qualifier ? `${qualifier}::` : ''}${rec.addr} ${rec.text}`;
    case 'proto': return `prototype ${rec.addr} ${rec.decl}`;
    case 'fn': return `function ${rec.addr}=${rec.name}`;
    case 'data': return `data ${dataLocation(rec.addr)} ${cDeclare(rec.type, rec.name)}`;
    case 'typedef': return `typedef ${rec.decl}`;
    case 'raw': return rec.func ? qualifyRaw(rec.text, qualifier) : rec.text;
    default: throw new Error(`unknown record kind ${rec.kind}`);
  }
}

export class Session {
  constructor() {
    this.records = new Map();
    this.bytes = new Map();
    this.outcomes = new Map();
    this.refused = new Set();
    this.undoStack = [];
    this.redoStack = [];
    this.rawSeq = 0;
    this.orderOf = null;
  }

  get size() {
    return this.records.size + this.byteRuns().length;
  }

  // ── edits ────────────────────────────────────────────────────────────────

  /** Rename and/or retype a local (`undefined` leaves a field, `null` clears it). */
  setVar(func, sym, { name, type } = {}) {
    const key = `var:${func}:${sym}`;
    const rec = { kind: 'var', func, sym, name: null, type: null, ...(this.records.get(key) || {}) };
    if (name !== undefined) rec.name = name && name !== sym ? name : null;
    if (type !== undefined) rec.type = type || null;
    if (!rec.name && !rec.type) this.records.delete(key);
    else this.records.set(key, rec);
    this.#touch(key);
    return key;
  }

  setProto(addr, decl) {
    return this.#set(`proto:${addr}`, decl ? { kind: 'proto', addr, decl } : null);
  }

  setFunctionName(addr, name) {
    return this.#set(`fn:${addr}`, name ? { kind: 'fn', addr, name } : null);
  }

  setData(addr, type, name) {
    return this.#set(`data:${addr}`, type && name ? { kind: 'data', addr, type, name } : null);
  }

  setTypedef(tag, decl) {
    return this.#set(`typedef:${tag}`, decl ? { kind: 'typedef', tag, decl } : null);
  }

  setComment(func, addr, text) {
    return this.#set(`comment:${func}:${addr}`, text ? { kind: 'comment', func, addr, text } : null);
  }

  /** A directive the page does not model; `func` binds a function-scoped one (sent unqualified). */
  addRaw(text, func = null) {
    const key = `raw:${++this.rawSeq}`;
    this.records.set(key, func ? { kind: 'raw', text: text.trim(), func } : { kind: 'raw', text: text.trim() });
    return key;
  }

  /** Set (or with empty `text`, remove) the raw directive under `key` (another page's, in a live session). */
  setRaw(key, text, func = null) {
    return this.#set(key, text ? { kind: 'raw', text: text.trim(), ...(func ? { func } : {}) } : null);
  }

  /** Replace a record with whatever `text` parses to (a rail edit of one directive). */
  replaceWith(key, text, options = {}) {
    this.remove(key);
    return this.importText(text, options);
  }

  /** Patch one byte; writing the `original` back removes the patch. */
  setByte(addr, value, original) {
    const a = BigInt(addr);
    if (value === original) this.bytes.delete(a);
    else this.bytes.set(a, value & 0xff);
    this.touchBytes();
  }

  remove(key) {
    if (key.startsWith('bytes:')) {
      const run = this.byteRuns().find((r) => `bytes:${hex(r.addr)}` === key);
      for (let i = 0; i < (run?.values.length || 0); i++) this.bytes.delete(run.addr + BigInt(i));
      this.touchBytes();
      return;
    }
    this.records.delete(key);
    this.#touch(key);
  }

  clear() {
    this.records.clear();
    this.bytes.clear();
    this.outcomes.clear();
    this.refused.clear();
  }

  #set(key, rec) {
    if (rec) this.records.set(key, rec);
    else this.records.delete(key);
    this.#touch(key);
    return key;
  }

  /** A changed or deleted record's old outcome no longer describes it. */
  #touch(key) {
    this.outcomes.delete(key);
    this.refused.delete(key);
  }

  /** Patched bytes changed: the byte runs' old outcomes no longer describe them. */
  touchBytes() {
    for (const key of [...this.outcomes.keys(), ...this.refused]) {
      if (key.startsWith('bytes:')) this.#touch(key);
    }
  }

  // ── queries ──────────────────────────────────────────────────────────────

  /** The record whose current display name in `func` is `displayName`. */
  varRecord(func, displayName) {
    for (const rec of this.records.values()) {
      if (rec.kind === 'var' && rec.func === func && (rec.name || rec.sym) === displayName) return rec;
    }
    return null;
  }

  /** The symbol the engine knows a displayed local by. */
  symbolOf(func, displayName) {
    return this.varRecord(func, displayName)?.sym ?? displayName;
  }

  functionName(addr) {
    return this.records.get(`fn:${addr}`)?.name;
  }

  proto(addr) {
    return this.records.get(`proto:${addr}`)?.decl;
  }

  comment(func, addr) {
    return this.records.get(`comment:${func}:${addr}`)?.text;
  }

  typedefTags() {
    return [...this.records.values()].filter((r) => r.kind === 'typedef').map((r) => r.tag);
  }

  /** Patched bytes as contiguous runs `[{addr: BigInt, values: number[]}]`. */
  byteRuns() {
    const addrs = [...this.bytes.keys()].sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
    const runs = [];
    for (const a of addrs) {
      const last = runs[runs.length - 1];
      if (last && last.addr + BigInt(last.values.length) === a) last.values.push(this.bytes.get(a));
      else runs.push({ addr: a, values: [this.bytes.get(a)] });
    }
    return runs;
  }

  #bytesDirectives() {
    return this.byteRuns().map((r) => ({
      key: `bytes:${hex(r.addr)}`,
      text: `bytes ${hex(r.addr)} ${r.values.map((v) => v.toString(16).padStart(2, '0')).join('')}`,
    }));
  }

  /**
   * Every directive in replay order; `qualify(addr)` names the function of the
   * function-scoped ones. Directives the engine refused to parse are left out
   * unless `includeRefused` (the rail still lists them).
   */
  #directives({ func = null, qualify = null, includeRefused = false } = {}) {
    const groups = new Map(ORDER.map((k) => [k, []]));
    for (const [key, rec] of this.records) {
      if (!includeRefused && this.refused.has(key)) continue;
      const scoped = rec.kind === 'var' || rec.kind === 'comment' || (rec.kind === 'raw' && rec.func);
      if (scoped) {
        if (qualify) groups.get(rec.kind).push({ key, text: recordDirective(rec, qualify(rec.func)) });
        else if (rec.func === func) groups.get(rec.kind).push({ key, text: recordDirective(rec, null) });
      } else if (rec.kind === 'raw') {
        if (qualify || isGlobalRaw(rec.text)) groups.get('raw').push({ key, text: rec.text });
      } else {
        groups.get(rec.kind).push({ key, text: recordDirective(rec, null) });
      }
    }
    if (this.orderOf) for (const list of groups.values()) list.sort(byBirth(this.orderOf));
    groups.set('bytes', this.#bytesDirectives().filter((d) => includeRefused || !this.refused.has(d.key)));
    return ORDER.flatMap((k) => groups.get(k));
  }

  /**
   * One request's directives (`texts`), with which records produced each
   * text, captured when the request is made: its outcomes and refusals are
   * resolved against this, never against what the session sends later.
   * `func` and `qualify` as for `assertionsFor` / `allAssertions`.
   */
  prepare({ func = null, qualify = null } = {}) {
    const out = this.#directives({ func, qualify });
    const byText = new Map();
    for (const d of out) {
      const keys = byText.get(d.text);
      if (keys) keys.push(d.key);
      else byText.set(d.text, [d.key]);
    }
    return { texts: out.map((d) => d.text), byText, func, qualify };
  }

  /** Each record's text now, in the scope of request `req` (`key → text`). */
  #textsNow(req) {
    return new Map(this.#directives({ func: req.func, qualify: req.qualify, includeRefused: true }).map((d) => [d.key, d.text]));
  }

  /** Directives for one `inspect`: every global one, plus this function's, unqualified. */
  assertionsFor(addrHex) {
    return this.#directives({ func: addrHex }).map((d) => d.text);
  }

  /** Directives that describe no single function body (for `list`). */
  globalAssertions() {
    return this.#directives({ func: null }).map((d) => d.text);
  }

  /** Every directive, function-scoped ones qualified with `nameOf(addrHex)` (project, export). */
  allAssertions(nameOf) {
    return this.#directives({ qualify: nameOf }).map((d) => d.text);
  }

  /**
   * The records (their keys) that produced the directive `text` in request
   * `req` (from `prepare`) and still produce it: two records can give the
   * same text, and one changed since the request is not described by it.
   */
  keysOf(text, req, now = null) {
    const t = String(text || '').trim();
    const keys = req?.byText?.get(t) || [];
    if (!keys.length) return [];
    const texts = now || this.#textsNow(req);
    return keys.filter((key) => texts.get(key) === t);
  }

  /** Attach the engine's `assertions[]` rows, from request `req`, to the records that produced them. */
  recordOutcomes(rows, req) {
    if (!rows?.length || !req) return;
    const now = this.#textsNow(req);
    for (const row of rows) {
      for (const key of this.keysOf(row.directive, req, now)) {
        this.outcomes.set(key, { status: row.status, detail: row.detail || null, fatal: !!row.fatal });
      }
    }
  }

  statusOf(key) {
    return this.outcomes.get(key)?.status || 'pending';
  }

  /**
   * The engine could not parse `directive` (request `req` failed on it): stop
   * sending it until it is edited, and show why. Every record of that request
   * that still produces the text is marked, since the retry leaves out all of
   * them. Returns their keys.
   */
  markRefused(directive, detail, req) {
    const keys = this.keysOf(directive, req);
    for (const key of keys) {
      this.refused.add(key);
      this.outcomes.set(key, { status: 'refused', detail: detail || null, fatal: false });
    }
    return keys;
  }

  /** The session as rail rows: `[{key, kind, text, status, detail}]`, in replay order. */
  entries(nameOf) {
    return this.#directives({ qualify: nameOf, includeRefused: true }).map((d) => ({
      key: d.key,
      kind: d.key.split(':')[0],
      text: d.text,
      status: this.statusOf(d.key),
      detail: this.outcomes.get(d.key)?.detail || null,
      fatal: this.outcomes.get(d.key)?.fatal || false,
    }));
  }

  // ── undo ─────────────────────────────────────────────────────────────────

  snapshot() {
    return {
      records: [...this.records].map(([k, v]) => [k, { ...v }]),
      bytes: [...this.bytes],
      rawSeq: this.rawSeq,
    };
  }

  restore(snap) {
    const before = new Map([...this.records].map(([k, v]) => [k, JSON.stringify(v)]));
    const bytesBefore = JSON.stringify([...this.bytes].map(([a, v]) => [a.toString(16), v]));
    this.records = new Map(snap.records.map(([k, v]) => [k, { ...v }]));
    this.bytes = new Map(snap.bytes);
    this.rawSeq = snap.rawSeq;
    for (const key of new Set([...before.keys(), ...this.records.keys()])) {
      if (before.get(key) !== JSON.stringify(this.records.get(key))) this.#touch(key);
    }
    if (bytesBefore !== JSON.stringify([...this.bytes].map(([a, v]) => [a.toString(16), v]))) this.touchBytes();
  }

  /** What is in the session now, to discard later if it is still unchanged. */
  mark() {
    return {
      records: new Map([...this.records].map(([k, v]) => [k, JSON.stringify(v)])),
      bytes: new Map(this.bytes),
    };
  }

  /** Remove the records and bytes of `mark` that nobody has edited since; returns how many. */
  discardMarked(mark) {
    let n = 0;
    for (const [key, json] of mark.records) {
      if (JSON.stringify(this.records.get(key)) === json) { this.remove(key); n++; }
    }
    let bytes = 0;
    for (const [a, v] of mark.bytes) {
      if (this.bytes.get(a) === v) { this.bytes.delete(a); bytes++; }
    }
    if (bytes) this.touchBytes();
    return n + bytes;
  }

  /** Record `snap` (the state before a successful edit) as one undo step. */
  pushUndo(snap) {
    this.undoStack.push(snap);
    if (this.undoStack.length > UNDO_MAX) this.undoStack.shift();
    this.redoStack = [];
  }

  get canUndo() { return this.undoStack.length > 0; }
  get canRedo() { return this.redoStack.length > 0; }

  undo() {
    if (!this.canUndo) return false;
    this.redoStack.push(this.snapshot());
    this.restore(this.undoStack.pop());
    return true;
  }

  redo() {
    if (!this.canRedo) return false;
    this.undoStack.push(this.snapshot());
    this.restore(this.redoStack.pop());
    return true;
  }

  /** The records in the order their directives are sent (see the file header). */
  orderedRecords() {
    const list = [...this.records].map(([key, rec]) => ({ key, rec }));
    if (this.orderOf) {
      const kind = (e) => ORDER.indexOf(e.rec.kind);
      const birth = byBirth(this.orderOf);
      list.sort((a, b) => kind(a) - kind(b) || birth(a, b));
    }
    return list;
  }

  /** Keep the records in that order from now on (a page leaving a live session keeps the session's order). */
  reorder() {
    this.records = new Map(this.orderedRecords().map(({ key, rec }) => [key, rec]));
  }

  /** The records as plain JSON (what the page persists per binary). */
  toJSON() {
    return {
      v: 1,
      records: this.orderedRecords().map(({ key, rec }) => [key, { ...rec }]),
      bytes: [...this.bytes].map(([a, v]) => [hex(a), v]),
      rawSeq: this.rawSeq,
    };
  }

  static fromJSON(doc) {
    const s = new Session();
    if (!doc || doc.v !== 1) return s;
    for (const [k, v] of doc.records || []) if (typeof k === 'string' && v?.kind) s.records.set(k, { ...v });
    for (const [a, v] of doc.bytes || []) s.bytes.set(BigInt(a), v & 0xff);
    s.rawSeq = Number(doc.rawSeq) || 0;
    return s;
  }

  // ── the .kuna file ───────────────────────────────────────────────────────

  /**
   * The session as an `@FILE` for `kuna ... --assert @file`. `processor` is
   * the one chosen for an Intel HEX file, which the command line cannot open.
   */
  toFileText({ binary = 'binary', hash = '', time = new Date(), target = 'main', nameOf = (a) => a, processor = null } = {}) {
    const file = `${binary}.kuna`;
    const head = [
      '# kuna study-view session (one --assert directive per line)',
      `# binary: ${binary}`,
      hash ? `# hash: ${hash}` : null,
      `# saved: ${time.toISOString()}`,
      ...(processor ? [`# processor: ${processor}`] : [
        `# replay: ${cliCommand(binary, target, file)}`,
        `#     or: kuna decompile-all ${shellQuote(binary)} --assert @${shellQuote(file)}`,
      ]),
    ].filter(Boolean);
    const refused = this.entries(nameOf).filter((e) => e.status === 'refused')
      .map((e) => `# refused by the engine, not replayed: ${e.text}`);
    return [...head, ...this.allAssertions(nameOf), ...refused].join('\n') + '\n';
  }

  /**
   * Read a `.kuna` file back into records. `resolveFunc(name)` maps a
   * qualifier to a function address; `bindTo` receives unqualified
   * function-scoped directives. `words`: the program's addresses count words,
   * so a `bytes` directive stays as written. Returns `{added, raw, unbound}` counts.
   */
  importText(text, { resolveFunc = () => null, bindTo = null, words = false, codeSpace = null } = {}) {
    let added = 0, raw = 0, unbound = 0;
    for (const line of text.split(/\r?\n/)) {
      const d = stripComment(line);
      if (!d) continue;
      const kind = this.#importOne(d, resolveFunc, bindTo, words, codeSpace);
      if (kind === 'raw') raw++;
      if (kind === 'unbound') unbound++;
      added++;
    }
    return { added, raw, unbound };
  }

  #importOne(d, resolveFunc, bindTo, words, codeSpace) {
    const [keyword] = d.split(/\s+/, 1);
    const rest = d.slice(keyword.length).trim();
    const scope = (tok) => {
      const at = tok.lastIndexOf('::');
      if (at <= 0) return { func: bindTo, operand: tok, bound: !!bindTo };
      const func = resolveFunc(tok.slice(0, at));
      return { func, operand: tok.slice(at + 2), bound: !!func };
    };
    let m;
    if (keyword === 'function' && (m = /^(0x[0-9a-f]+|[0-9a-f]+)=(\S+)$/i.exec(rest))) {
      this.setFunctionName('0x' + BigInt('0x' + m[1].replace(/^0x/i, '')).toString(16), m[2]);
      return 'fn';
    }
    if (keyword === 'prototype' && (m = /^(0x[0-9a-f]+)\s+(.+)$/i.exec(rest))) {
      this.setProto('0x' + BigInt(m[1]).toString(16), m[2]);
      return 'proto';
    }
    if (keyword === 'typedef') {
      const tag = /\b(?:struct|union|enum)\s+([A-Za-z_]\w*)/.exec(rest)?.[1] || /([A-Za-z_]\w*)\s*;?\s*$/.exec(rest)?.[1] || rest;
      this.setTypedef(tag, rest);
      return 'typedef';
    }
    if (keyword === 'bytes' && !words && (m = /^(0x[0-9a-f]+|[0-9a-f]+)\s+(?:0x)?([0-9a-f]+)$/i.exec(rest)) && m[2].length % 2 === 0) {
      const base = BigInt('0x' + m[1].replace(/^0x/i, ''));
      for (let i = 0; i < m[2].length / 2; i++) this.bytes.set(base + BigInt(i), parseInt(m[2].slice(i * 2, i * 2 + 2), 16));
      return 'bytes';
    }
    if (keyword === 'name' && (m = /^(\S+)\s+([A-Za-z_]\w*)$/.exec(rest))) {
      const s = scope(m[1]);
      if (s.bound) { this.setVar(s.func, s.operand, { name: m[2] }); return 'var'; }
      this.addRaw(d);
      return m[1].includes('::') ? 'raw' : 'unbound';
    }
    if (keyword === 'type' && (m = /^(\S+)\s+(.+)$/.exec(rest))) {
      const s = scope(m[1]);
      if (s.bound) {
        const decl = parseParam(m[2]);
        this.setVar(s.func, s.operand, { type: decl.type, name: decl.name || undefined });
        return 'var';
      }
      this.addRaw(d);
      return m[1].includes('::') ? 'raw' : 'unbound';
    }
    if (keyword === 'comment' && (m = /^(\S+)\s+(.+)$/.exec(rest))) {
      const s = scope(m[1]);
      if (s.bound && /^(0x)?[0-9a-f]+$/i.test(s.operand)) {
        this.setComment(s.func, '0x' + BigInt('0x' + s.operand.replace(/^0x/i, '')).toString(16), m[2]);
        return 'comment';
      }
    }
    if (keyword === 'data' && (m = /^(?:\[([\w.]+),((?:0x)?[0-9a-f]+)\]|((?:0x)?[0-9a-f]+))\s+(.+)$/i.exec(rest))) {
      const decl = parseParam(m[4]);
      if (decl.name) {
        const addr = '0x' + BigInt('0x' + (m[2] || m[3]).replace(/^0x/i, '')).toString(16);
        this.setData(m[1] && m[1] !== codeSpace ? `${m[1]}:${addr}` : addr, decl.type, decl.name);
        return 'data';
      }
    }
    if (SCOPED.has(keyword) && (m = /^(\S+)(.*)$/.exec(rest))) {
      const s = scope(m[1]);
      if (s.bound) {
        this.addRaw(`${keyword} ${s.operand}${m[2]}`, s.func);
        return 'raw';
      }
      this.addRaw(d);
      return m[1].includes('::') ? 'raw' : 'unbound';
    }
    this.addRaw(d);
    return 'raw';
  }
}

/** Does a raw directive hold for the whole program (safe to send with any request)? */
export function isGlobalRaw(text) {
  const [keyword, first = ''] = text.trim().split(/\s+/, 2);
  if (['name', 'type', 'comment', 'flow', 'callproto'].includes(keyword)) return false;
  if (['param', 'return'].includes(keyword)) return first.includes('::');
  return true;
}

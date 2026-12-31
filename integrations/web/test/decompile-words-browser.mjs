// decompile-words-browser.mjs — a program whose addresses count words, in the
// real /decompile/ page and engine in headless Chrome. fixtures/words.abs is a
// located Carmel image with three-byte CODE words and two-byte DATA words (the
// one kuna-wasm's src/carmel_tests.rs builds, its call going to 0x10a: the
// first text byte is 0x52):
//   CODE 0x100  begin, which calls 0x10a      CODE 0x10a  returns &cell
//   CODE 0x200  "hello"; "world" from the second byte of word 0x248
//   DATA 0x20   cell = 0x1234, 0x5678         DATA 0x24   0x9abc, past a gap
//   EXT 0x20    port = 0xe2e1                 IO 0x20     01 02 03
// Links, the Data and Bytes tabs, Go to and Strings reach the right memory and
// byte, and naming a DATA global is applied. Any uncaught page exception fails
// the run.
//
// Skips (exit 0) when there is no Chrome or no global WebSocket (Node < 22).
//
// Usage:  integrations/web/build.sh && node integrations/web/test/decompile-words-browser.mjs [--shots DIR]
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync, mkdirSync } from 'node:fs';
import { join } from 'node:path';
import { findChrome, launchChrome, openPage } from './cdp-client.mjs';
import { requireDist, serveStatic, openSample, fixture } from './worker-harness.mjs';

const chromePath = findChrome();
if (!chromePath || typeof WebSocket !== 'function') {
  console.log(`DECOMPILE WORDS BROWSER SKIPPED — ${chromePath ? 'this Node has no global WebSocket (need 22+)' : 'no Chrome found (set CHROME=...)'}`);
  process.exit(0);
}
requireDist();
const shotsAt = process.argv.indexOf('--shots');
const shots = shotsAt > 0 ? process.argv[shotsAt + 1] : null;
if (shots) mkdirSync(shots, { recursive: true });

const server = await serveStatic();
const chrome = await launchChrome(chromePath);
const guard = setTimeout(() => { console.error('DECOMPILE WORDS BROWSER FAIL — timed out'); chrome.close(); process.exit(1); }, 300000);
const done = [];
let page;

const step = (what) => {
  assert.deepEqual(page.exceptions, [], `no page exception after: ${what}`);
  done.push(what);
};
const shot = async (name) => {
  if (shots) writeFileSync(join(shots, `words-${name}.png`), Buffer.from(await page.screenshot(), 'base64'));
};
const text = (sel) => page.call((s) => document.querySelector(s)?.textContent ?? '', sel);
const until = (expression, what) => page.waitFor(expression, { what, timeout: 60000 });
const ready = () => until(`document.getElementById('pick').getAttribute('aria-disabled') === null`, 'page ready');
const idle = (what) => until(`document.getElementById('cancelbtn').disabled`, what);
const dataAt = async (place) => {
  await until(`document.querySelector('#datalist .dv-row.sel')?.dataset.a === '${place}' && document.querySelector('#tabs [aria-selected=true]').dataset.tab === 'data'`, `the Data tab at ${place}`);
  await idle(`who uses ${place}`);
};
const fnShown = async (name) => {
  await until(`document.getElementById('vname').textContent === '${name}'`, `${name} open`);
  await idle(name);
};
const back = () => page.key('ArrowLeft', { modifiers: 1 });
const goTo = async (where) => {
  await page.key('g');
  await until(`!document.getElementById('d2pop').hidden`, 'the Go to dialog');
  await page.type(where);
  await page.key('Enter');
};
const bytesAt = async (place) => {
  await page.click('#databar [data-act=dv-bytes]');
  await until(`document.querySelector('#hexdump .hb.ed')?.dataset.a === '${place}'`, `the bytes at ${place}`);
  await idle(`bytes at ${place}`);
  return page.evaluate(`[...document.querySelectorAll('#hexdump .hb[data-a]')].map((b) => b.textContent).join(' ')`);
};

// What a student who had typed 0x10a, and tried a byte patch, would come back to.
const hash = createHash('sha256').update(readFileSync(fixture('words.abs'))).digest('hex');
const saved = {
  v: 1, bytes: [], rawSeq: 1, records: [
    ['proto:0x10a', { kind: 'proto', addr: '0x10a', decl: 'short *locate(void)' }],
    ['raw:1', { kind: 'raw', text: 'bytes 0x100 000000' }],
  ],
};

try {
  page = await openPage(chrome.port);
  await page.viewport(1440, 900);
  await page.navigate(`${server.base}/decompile/`);
  await ready();
  await page.call((key, value) => { localStorage.clear(); localStorage.setItem(key, value); return true; }, `kuna.d2.session.sha256:${hash}`, JSON.stringify(saved));
  await openSample(page, 'words.abs');
  await until(`[...document.querySelectorAll('#fnlist .fn')].some((r) => r.textContent === 'begin')`, 'the functions');
  await idle('open');

  await goTo('begin');
  await fnShown('begin');
  await page.key('2');
  await until(`document.querySelector('#a-0x100 a.xt')`, 'the call');
  assert.equal(await page.evaluate(`document.querySelector('#a-0x100 a.xt').dataset.goto`), '0x10a', 'a call links its CODE word');
  await shot('assembly');
  await page.click('#a-0x100 a.xt');
  await until(`document.getElementById('vname').title === '0x10a'`, 'the callee');
  await idle('the callee');
  await back();
  await fnShown('begin');
  await page.key('3');
  await page.click('#hexdump .hb[data-a="0x101+2"]');
  await until(`document.querySelectorAll('#hexdump .hb.in').length === 6`, 'the two-word instruction holding the byte');
  assert.ok(await page.evaluate(`!!document.querySelector('#hexdump .hb.in[data-a="0x100"]')`));
  await page.key('9');
  await until(`/cannot change the bytes/.test(document.getElementById('d2toasts').textContent)`, 'why a byte cannot be typed');
  const patch = await page.evaluate(`[...document.querySelectorAll('#sesslist li')].find((li) => /bytes 0x100/.test(li.textContent + li.innerHTML))?.innerHTML || ''`);
  assert.match(patch, /does not support byte overlays/, 'and the engine says so of a bytes directive');
  await page.key('Escape');
  step('a call opens its CODE word, Back returns, and a byte selects its instruction');

  await goTo('CODE:0x10a');
  await until(`document.getElementById('vname').title === '0x10a'`, 'CODE by name');
  await idle('CODE by name');
  await page.key('1');
  await until(`document.querySelector('#ccode .t[data-gaddr="DATA:0x20"]')`, 'the global in the code');
  await page.click('#ccode .t[data-gaddr="DATA:0x20"]', { count: 2 });
  await dataAt('DATA:0x20');
  assert.match(await text('#datalist .dv-sec'), /^DATA a memory of its own/);
  assert.match(await text('#datalist .dv-row.sel .dv-v'), /0x1234$/);
  await page.click('#databar [data-act=dv-retype]');
  await until(`!document.getElementById('d2pop').hidden`, 'the type dialog');
  await page.evaluate(`document.querySelector('#d2pop input').select(); true`);
  await page.type('unsigned short');
  await page.key('Enter');
  // A Carmel int is one DATA word, and the engine spells every two-byte unsigned type with it.
  await until(`document.querySelector('#datalist .dv-row[data-key="DATA:0x20"] .dv-t')?.textContent === 'unsigned int'`, 'the type applied');
  await idle('retype');
  const typed = await page.evaluate(`(() => { const li = [...document.querySelectorAll('#sesslist li')].find((x) => /DATA/.test(x.innerHTML)); return [li.querySelector('.tx').title.split('\\n')[0], li.querySelector('.mk').title]; })()`);
  assert.deepEqual(typed, ['data [DATA,0x20] unsigned short cell', 'applied']);
  await shot('data');
  step('a global in the code opens its DATA word, and its type is applied there');

  await goTo('DATA:24');
  await dataAt('DATA:0x24');
  assert.equal(await bytesAt('DATA:0x24'), 'bc 9a', 'past a gap');
  await goTo('EXT:0x20');
  await dataAt('EXT:0x20');
  assert.equal(await text('#datalist .dv-row.sel .dv-nm'), 'port', 'the same number in another memory');
  await goTo('IO:0x20');
  await dataAt('IO:0x20');
  assert.equal(await bytesAt('IO:0x20'), '01 02 03');
  step('Go to tells the memories apart, past gaps too');

  await page.click('#sidetabs [data-side=strs]');
  await until(`document.querySelector('#strlist .str[data-addr="0x248+1"]')`, 'the strings');
  await page.evaluate(`[...document.querySelectorAll('#strlist details')].forEach((d) => { d.open = true; }); true`);
  await page.click('#strlist .str[data-addr="0x248+1"] .sx');
  await dataAt('0x248+1');
  assert.equal(await text('#datalist .dv-row.sel .dv-v'), '"world"');
  await bytesAt('0x248+1');
  assert.equal(await text('#hexdump .hb.ed'), '77');
  await shot('bytes');
  step('text that starts inside a word opens at its byte');

  clearTimeout(guard);
  console.log(`DECOMPILE WORDS BROWSER OK — ${done.join(' · ')}`);
} catch (e) {
  console.error('DECOMPILE WORDS BROWSER FAIL —', e.message);
  if (page?.exceptions?.length) console.error('page exceptions:', page.exceptions);
  await shot('fail').catch(() => {});
  process.exitCode = 1;
} finally {
  clearTimeout(guard);
  chrome.close();
  server.close();
}

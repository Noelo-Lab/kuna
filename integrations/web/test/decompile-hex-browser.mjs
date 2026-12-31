// decompile-hex-browser.mjs — an Intel HEX file of AVR flash (fixtures/flash.hex,
// source flash.S) in the real /decompile/ page in headless Chrome: opening it
// asks for the processor and offers only those its flash fits in; cancelling
// or a damaged file keeps the program that was open, and a good file then
// opens without a reload; a call goes from word to word; a data address goes
// to data memory the file does not hold, with the code that uses it; text in
// flash and the gap between its two parts read as they are; a mode change
// keeps the processor; dropping and pasting a file ask too; and an ELF opens
// with no question. Any uncaught page exception fails the run.
//
// Skips (exit 0) when there is no Chrome or no global WebSocket (Node < 22).
//
// Usage:  integrations/web/build.sh && node integrations/web/test/decompile-hex-browser.mjs [--shots DIR]
import assert from 'node:assert/strict';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { findChrome, launchChrome, openPage } from './cdp-client.mjs';
import { fixture, openSample, requireDist, serveStatic } from './worker-harness.mjs';

const chromePath = findChrome();
if (!chromePath || typeof WebSocket !== 'function') {
  console.log(`DECOMPILE HEX BROWSER SKIPPED — ${chromePath ? 'this Node has no global WebSocket (need 22+)' : 'no Chrome found (set CHROME=...)'}`);
  process.exit(0);
}
requireDist();
const shotsAt = process.argv.indexOf('--shots');
const shots = shotsAt > 0 ? process.argv[shotsAt + 1] : null;
if (shots) mkdirSync(shots, { recursive: true });

const SMALL = 'avr8:LE:16:default';
const KB32 = 'avr8:LE:16:default@32';
const LARGE = 'avr8:LE:16:atmega256';
const flash = readFileSync(fixture('flash.hex'), 'utf8');
/** One data record, its checksum included. */
const record = (kind, address, bytes) => {
  const all = [bytes.length, address >> 8, address & 0xff, kind, ...bytes];
  all.push(-all.reduce((n, b) => n + b, 0) & 0xff);
  return `:${all.map((b) => b.toString(16).padStart(2, '0')).join('').toUpperCase()}\n`;
};
/** RET at flash byte 0x20100, past 128 KB. */
const high = record(4, 0, [0, 2]) + record(0, 0x100, [0x08, 0x95]) + record(1, 0, []);
/** RJMP to itself at word 0x3800, in the last quarter of 32 KB. */
const relative = record(0, 0x7000, [0xff, 0xcf]) + record(1, 0, []);
const damaged = flash.replace(/^(:.*)(.)(\r?)$/m, (_, head, last, cr) => head + (last === '0' ? '1' : '0') + cr);
assert.notEqual(damaged, flash);

const server = await serveStatic();
const chrome = await launchChrome(chromePath);
const guard = setTimeout(() => { console.error('DECOMPILE HEX BROWSER FAIL — timed out'); chrome.close(); process.exit(1); }, 300000);
const done = [];
let page;

function step(what) {
  assert.deepEqual(page.exceptions, [], `no page exception after: ${what}`);
  done.push(what);
}
const idle = (what) => page.waitFor(`document.getElementById('cancelbtn').disabled`, { what, timeout: 60000 });
const text = (sel) => page.call((s) => document.querySelector(s)?.textContent ?? '', sel);
const shot = async (name) => {
  if (shots) writeFileSync(join(shots, `hex-${name}.png`), Buffer.from(await page.screenshot(), 'base64'));
};
/** Give the page a file by the file input (`pick`), a drop or a paste of its base64. */
const give = (how, name, content) => page.call((way, n, body) => {
  const dt = new DataTransfer();
  if (way === 'paste') {
    dt.setData('text/plain', btoa(body));
    document.body.dispatchEvent(new ClipboardEvent('paste', { bubbles: true, cancelable: true, clipboardData: dt }));
    return true;
  }
  dt.items.add(new File([body], n));
  if (way === 'drop') {
    window.dispatchEvent(new DragEvent('drop', { bubbles: true, cancelable: true, dataTransfer: dt }));
    return true;
  }
  const input = document.getElementById('file');
  input.files = dt.files;
  input.dispatchEvent(new Event('change', { bubbles: true }));
  return true;
}, how, name, content);
const asked = (name) => page.waitFor(`!document.getElementById('d2pop').hidden && document.querySelector('#d2pop h3').textContent === ${JSON.stringify(`Open ${name}`)}`, { what: `the processor is asked for ${name}`, timeout: 60000 });
const choose = async (id) => {
  await page.call((v) => {
    const menu = document.querySelector('#d2pop select');
    menu.value = v;
    menu.dispatchEvent(new Event('input', { bubbles: true }));
    return true;
  }, id);
  await page.click('#d2pop button[type=submit]');
};
const opened = async (name, fn) => {
  await page.waitFor(`document.getElementById('crumbname').textContent === ${JSON.stringify(name)} && document.getElementById('vname').textContent === ${JSON.stringify(fn)}`, { what: `${fn} of ${name}`, timeout: 60000 });
  await idle(name);
};
const goTo = async (place) => {
  await page.key('g');
  await page.waitFor(`!document.getElementById('d2pop').hidden`, { what: 'Go to' });
  await page.type(place);
  await page.key('Enter');
};
const row = (hex) => page.waitFor(`document.querySelector('#datalist .dv-row.sel[data-a="${hex}"]')`, { what: `the data at ${hex}`, timeout: 60000 });

try {
  page = await openPage(chrome.port);
  await page.viewport(1440, 900);
  await page.navigate(`${server.base}/decompile/`);
  await page.waitFor(`document.getElementById('pick').getAttribute('aria-disabled') === null`, { what: 'page ready', timeout: 60000 });
  await page.evaluate(`localStorage.clear(); window.notReloaded = true`);

  await give('pick', 'flash.hex', flash);
  await asked('flash.hex');
  const menu = await page.evaluate(`[...document.querySelectorAll('#d2pop option')].map((o) => [o.value, o.disabled])`);
  assert.deepEqual(menu.slice(0, 2), [['', false], [SMALL, false]]);
  assert.ok(menu.some(([id, disabled]) => id === KB32 && !disabled) && menu.some(([id, disabled]) => id === LARGE && !disabled));
  assert.equal(await page.evaluate(`document.querySelector('#d2pop select').value`), '', 'nothing is chosen for the reader');
  assert.match(await text('#d2pop .pre'), /2 separate blocks/, 'the gap is not counted as flash');
  await shot('processor');
  await page.click('#d2pop button[type=submit]');
  assert.match(await text('#d2pop .err'), /Choose the processor/);
  await page.key('Escape');
  await page.waitFor(`document.getElementById('d2pop').hidden`, { what: 'cancelled' });
  assert.match(await text('#status'), /flash\.hex was not opened/);
  assert.equal(await page.evaluate(`document.getElementById('empty').hidden`), false, 'nothing opened');
  step('opening a HEX file asks for the processor; Escape opens nothing');

  await give('pick', 'flash.hex', flash);
  await asked('flash.hex');
  await choose(SMALL);
  await page.waitFor(`document.getElementById('crumbname').textContent === 'flash.hex' && document.getElementById('vname').textContent !== ''`, { what: 'flash.hex open', timeout: 60000 });
  await idle('flash.hex');
  assert.equal(await text('#vname'), 'sub_0', 'the reset vector comes first');
  await page.key('2');
  await page.waitFor(`document.querySelector('#a-0x0 a[data-goto="0x100"]')`, { what: 'the reset vector links word 0x100', timeout: 30000 });
  const operands = (hex) => text(`#a-${hex} .ao`);
  assert.equal(await operands('0x0'), '0x200 → word 0x100', 'an absolute jump: the byte offset the assembler prints, then the word');
  await page.click('#a-0x0 a[data-goto="0x100"]');
  await opened('flash.hex', 'sub_100');
  await page.waitFor(`document.querySelector('#asmcode a[data-goto="0x107"]')`, { what: 'the call at word 0x100 links to word 0x107', timeout: 30000 });
  assert.equal(await operands('0x100'), '0x20e → word 0x107 <sub_107>', 'an absolute call');
  assert.equal(await operands('0x106'), '0x20c → word 0x106', 'and for a relative jump');
  await page.waitFor(`document.querySelector('#a-0x102 a[data-goto="mem:0x200"]')`, { what: 'LDS links data memory', timeout: 60000 });
  assert.equal(await operands('0x102'), 'R24, 0x200 <mem:200>', 'a data address is not a word of code');
  await shot('assembly');
  await page.click('#a-0x106 a[data-goto="0x106"]');
  assert.equal(await text('#vname'), 'sub_100', 'a jump inside the function stays in it');
  await page.click('#asmcode a[data-goto="0x107"]');
  await opened('flash.hex', 'sub_107');
  assert.ok(await page.evaluate(`!!document.getElementById('a-0x107')`), 'and its first row is that word');
  step('flash byte 0x200 is word 0x100, and its call opens word 0x107');

  await goTo('mem:0x200');
  await row('mem:0x200');
  await page.waitFor(`document.querySelectorAll('#databar .dv-used a[data-act=dv-use]').length >= 2`, { what: 'who uses mem:0x200', timeout: 60000 });
  assert.match(await text('#databar .dv-what'), /mem:200 is not in the file/, 'data memory is not made up');
  assert.match(await text('#datalist .dv-row.sel .dv-v'), /not in the file/);
  await idle('uses');
  assert.ok(await page.evaluate(`!!document.querySelector('#datalist .dv-row[data-a="mem:0x201"]')`), 'the byte main stores to has a row of its own');
  await shot('data-memory');
  await page.click('#databar .dv-used a[data-act=dv-use]');
  await page.waitFor(`document.querySelector('#tabs [aria-selected=true]').dataset.tab !== 'data'`, { what: 'a use opens its function', timeout: 60000 });
  await idle('use');
  step('a data address is data memory: not in the file, with the code that uses it');

  await goTo('0x110+1');
  await page.waitFor(`document.querySelector('#datalist .dv-row.sel .dv-v')?.textContent === '"hello, flash"'`, { what: 'the text at the second byte of word 0x110', timeout: 60000 });
  await idle('text');
  await goTo('0x80');
  await row('0x80');
  await idle('gap');
  const gap = await page.evaluate(`[...document.querySelectorAll('#datalist .dv-row .dv-v')].map((v) => v.textContent)`);
  assert.ok(gap.length > 0 && gap.every((v) => v === 'not in the file'), `the gap is not flash: ${JSON.stringify(gap)}`);
  step('text at an odd flash byte reads as text; the gap is not in the file');

  await page.call(() => {
    const mode = document.getElementById('mode');
    mode.value = 'fast';
    mode.dispatchEvent(new Event('change', { bubbles: true }));
    return true;
  });
  await page.waitFor(`!document.getElementById('cancelbtn').disabled`, { what: 'the mode change starts', timeout: 10000 });
  await idle('mode change');
  assert.equal(await page.evaluate(`document.getElementById('d2pop').hidden`), true, 'the processor is not asked again');
  await goTo('0x107');
  await opened('flash.hex', 'sub_107');
  step('a mode change keeps the processor');

  await give('pick', 'damaged.hex', damaged);
  await page.waitFor(`/Could not open damaged\\.hex/.test(document.querySelector('.d2-toast.err')?.textContent || '')`, { what: 'the damaged file is refused', timeout: 60000 });
  assert.match(await text('.d2-toast.err'), /line 1: checksum mismatch/, 'with the line that is wrong');
  await idle('refused');
  assert.equal(await text('#crumbname'), 'flash.hex', 'the open program stays open');
  await shot('damaged');
  for (const [name, content, why] of [
    ['odd.hex', record(0, 0x11, [1]) + record(1, 0, []), /leaves out flash byte 0x10/],
    ['entry.hex', record(0, 0x10, [1, 2]) + record(5, 0, [0, 0, 0, 0x20]) + record(1, 0, []), /does not hold the word there/],
    ['large.hex', record(4, 0, [0, 0x10]) + record(0, 0, [1, 2]) + record(1, 0, []), /no supported AVR has more than 392 KB/],
  ]) {
    await give('pick', name, content);
    await page.waitFor(`[...document.querySelectorAll('.d2-toast.err')].some((t) => t.textContent.includes(${JSON.stringify(`Could not open ${name}`)}))`, { what: `${name} is refused`, timeout: 60000 });
    assert.match(await page.evaluate(`[...document.querySelectorAll('.d2-toast.err')].pop().textContent`), why);
    await idle(name);
    assert.equal(await page.evaluate(`document.getElementById('d2pop').hidden`), true, `${name} asks nothing`);
    assert.equal(await text('#crumbname'), 'flash.hex', `${name} leaves the open program open`);
  }
  step('a file no processor can run is refused before anything is asked or closed');

  await page.call((body) => {
    const give = (name, wait) => {
      const file = new File([body], name);
      file.arrayBuffer = () => new Promise((done) => setTimeout(() => done(new TextEncoder().encode(body).buffer), wait));
      const dt = { types: ['Files'], files: [file] };
      const e = new Event('drop', { bubbles: true, cancelable: true });
      Object.defineProperty(e, 'dataTransfer', { value: dt });
      window.dispatchEvent(e);
    };
    give('slow.hex', 1500);
    give('fast.hex', 0);
    return true;
  }, flash);
  await asked('fast.hex');
  await new Promise((done) => setTimeout(done, 2500));
  assert.equal(await text('#d2pop h3'), 'Open fast.hex', 'an earlier file that reads slowly does not replace a later one');
  await page.viewport(360, 740);
  await page.key('Escape');
  await give('pick', 'flash.hex', flash);
  await asked('flash.hex');
  const box = await page.evaluate(`(() => { const p = document.getElementById('d2pop').getBoundingClientRect(); const s = document.querySelector('#d2pop select').getBoundingClientRect(); return [p.left, p.right, s.left - p.left, p.right - s.right, innerWidth]; })()`);
  assert.equal(await page.evaluate(`document.querySelectorAll('.d2-toast.err').length`), 0, 'no error of an earlier file covers the dialog');
  assert.ok(box[0] >= 0 && box[1] <= box[4] && box[4] <= 360 && box[2] >= 0 && box[3] >= 0, `the processor dialog fits a 360 px screen: ${box}`);
  await shot('narrow');
  await page.key('Escape');
  await page.viewport(1440, 900);
  step('the latest file wins, and the dialog fits a narrow screen');
  await give('drop', 'high.hex', high);
  await asked('high.hex');
  assert.equal(await page.evaluate(`document.querySelector('#d2pop option[value="${SMALL}"]').disabled`), true, 'flash past 128 KB does not fit the small target');
  await page.click('#d2pop [data-act=cancel]');
  await idle('cancelled');
  await goTo('0x0');
  await opened('flash.hex', 'sub_0');
  await give('drop', 'high.hex', high);
  await asked('high.hex');
  await choose(LARGE);
  await opened('high.hex', 'sub_10080');
  step('a damaged file and a cancelled drop keep the program open; a dropped file past 128 KB then opens');

  await give('paste', '', flash);
  await asked('pasted.hex');
  await choose(LARGE);
  await page.waitFor(`document.getElementById('crumbname').textContent === 'pasted.hex' && document.getElementById('vname').textContent !== ''`, { what: 'pasted.hex open', timeout: 60000 });
  await idle('pasted');
  await openSample(page, 'sample.elf');
  await opened('sample.elf', 'main');
  assert.equal(await page.evaluate(`document.getElementById('d2pop').hidden`), true);
  assert.equal(await page.evaluate(`window.notReloaded`), true, 'all in one page load');
  step('a pasted HEX file asks too, and an ELF opens with no question');

  await page.navigate(`${server.base}/decompile/`);
  await page.waitFor(`document.getElementById('pick').getAttribute('aria-disabled') === null`, { what: 'page ready again', timeout: 60000 });
  await give('pick', 'flash.hex', flash);
  await asked('flash.hex');
  await choose(SMALL);
  await page.waitFor(`document.getElementById('crumbname').textContent === 'flash.hex' && document.getElementById('vname').textContent !== ''`, { what: 'flash.hex after a reload', timeout: 60000 });
  await idle('reloaded');
  step('after a reload the file opens again');

  await page.key('n');
  await page.waitFor(`!document.getElementById('d2pop').hidden`, { what: 'Rename' });
  await page.call(() => { document.querySelector('#d2pop input').select(); return true; });
  await page.type('reset');
  await page.key('Enter');
  await page.waitFor(`document.getElementById('vname').textContent === 'reset'`, { what: 'renamed', timeout: 60000 });
  await idle('rename');
  for (const [target, name] of [[LARGE, 'sub_0'], [SMALL, 'reset']]) {
    await give('pick', 'flash.hex', flash);
    await asked('flash.hex');
    await choose(target);
    await page.waitFor(`document.getElementById('status').textContent.includes('Showing ${name}')`, { what: `${name} on ${target}`, timeout: 60000 });
    await idle(target);
    assert.equal(await text('#vname'), name);
  }
  step('changes made for one processor are not applied to another, and come back with theirs');

  await give('pick', 'relative.hex', relative);
  await asked('relative.hex');
  assert.equal(await page.evaluate(`document.querySelector('#d2pop option[value="${SMALL}"]').disabled`), true, '32 KB do not fit in 8');
  await choose(KB32);
  await opened('relative.hex', 'sub_3800');
  await page.key('2');
  await page.waitFor(`document.querySelector('#a-0x3800 a[data-goto="0x3800"]')`, { what: 'the relative jump', timeout: 30000 });
  assert.equal(await text('#a-0x3800 .ao'), '0x7000 → word 0x3800 <sub_3800>', 'a relative jump past 8 KB does not wrap');
  await shot('relative');
  step('a relative jump goes by the flash of the processor chosen');

  clearTimeout(guard);
  console.log(`DECOMPILE HEX BROWSER OK — ${done.join(' · ')}`);
} catch (e) {
  console.error('DECOMPILE HEX BROWSER FAIL —', e.message);
  if (page) console.error('status:', await text('#status').catch(() => ''), '· toasts:', await text('.d2-toast').catch(() => ''), '· function:', await text('#vname').catch(() => ''));
  if (page?.exceptions?.length) console.error('page exceptions:', page.exceptions);
  await shot('fail').catch(() => {});
  process.exitCode = 1;
} finally {
  clearTimeout(guard);
  chrome.close();
  server.close();
}

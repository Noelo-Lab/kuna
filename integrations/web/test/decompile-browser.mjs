// decompile-browser.mjs — drive the real /decompile/ page in headless Chrome
// over the DevTools protocol: the start screen, hints off by default and on
// with ?student=true (hover cards with them), load the fixture through the
// file input, open main, hover a line, switch to Assembly, rename a variable,
// patch a byte, reload to see the session restored, the Collaborate button,
// opening pasted base64 text (button and Ctrl+V),
// the layout at 1024 and 820 px, and the Strings
// list taking a search for "flag" to the code that uses it, kuna's notes
// (`// branch-flip`) kept out of the code and shown for a selected line, the
// Bytes view opening at the selected line's bytes, the type definitions above
// a function (folded until opened), and a rename far down a long function
// keeping the view where it was. Any uncaught page exception fails the run.
//
// Skips (exit 0) when there is no Chrome or no global WebSocket (Node < 22).
// Steps that need the engine's `inspect`/`--assert` surface assert the page's
// honest fallback instead when the built wasm predates it, and say so.
//
// Usage:  integrations/web/build.sh && node integrations/web/test/decompile-browser.mjs
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { findChrome, launchChrome, openPage } from './cdp-client.mjs';
import { requireDist, serveStatic, fixture, openSample } from './worker-harness.mjs';

const chromePath = findChrome();
if (!chromePath || typeof WebSocket !== 'function') {
  console.log(`DECOMPILE BROWSER SKIPPED — ${chromePath ? 'this Node has no global WebSocket (need 22+)' : 'no Chrome found (set CHROME=...)'}`);
  process.exit(0);
}
requireDist();

const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
const server = await serveStatic();
const chrome = await launchChrome(chromePath);
const guard = setTimeout(() => { console.error('DECOMPILE BROWSER FAIL — timed out'); chrome.close(); process.exit(1); }, 240000);
const done = [];
const skipped = [];
let page;

async function noExceptions(step) {
  assert.deepEqual(page.exceptions, [], `no page exception after: ${step}`);
  done.push(step);
}

const loadFixture = () => openSample(page);
const ready = (what = 'page ready') => page.waitFor(`document.getElementById('pick').getAttribute('aria-disabled') === null`, { what, timeout: 60000 });

const text = (sel) => page.call((s) => document.querySelector(s)?.textContent ?? '', sel);
const count = (sel) => page.call((s) => document.querySelectorAll(s).length, sel);
const idle = (what) => page.waitFor(`document.getElementById('cancelbtn').disabled`, { what, timeout: 60000 });
const toasts = () => page.evaluate(`[...document.querySelectorAll('.d2-toast')].map((t) => t.textContent)`);
const setSelect = (id, value) => page.call((i, v) => {
  const sel = document.getElementById(i);
  sel.value = v;
  sel.dispatchEvent(new Event('change'));
  return true;
}, id, value);
const sampleHash = 'sha256:' + createHash('sha256').update(readFileSync(fixture('sample.elf'))).digest('hex');

try {
  page = await openPage(chrome.port);
  await page.viewport(1280, 860);
  await page.navigate(`${server.base}/decompile/`);
  await ready('#pick enabled');
  await page.evaluate(`localStorage.clear(); true`);
  await page.navigate(`${server.base}/decompile/`);
  await ready();
  assert.ok(await page.call(() => {
    const zone = document.getElementById('dropzone');
    return zone.offsetParent !== null && getComputedStyle(document.getElementById('sidebar')).display === 'none';
  }), 'the welcome screen shows the drop zone, and no function list yet');
  assert.deepEqual(await page.call(() => [document.querySelector('.d2-welcomein h1').textContent, document.querySelector('.d2-welcomein .d2-lede').textContent]),
    ['Decompile a binary program', 'Open a program to generate source-like code for it running 100% in the web browser using WASM'], 'the start screen says what the page does');
  assert.equal(await count('#examplebtn, #welcomeexample, .d2-steps, .d2-formats, #tab-src'), 0, 'no example, steps, formats line or Original source');
  assert.equal(await text('#welcomeopen'), 'Open file');
  assert.deepEqual(await page.call(() => { const b = document.getElementById('collabbtn'); return [b.disabled, b.title, b.closest('.d2-top') !== null]; }),
    [true, 'Open a program first', true], 'Collaborate sits in the top bar, off until a program is open');
  assert.equal(await page.call(() => document.getElementById('moremenu').querySelector('#collabbtn, [id^=collab]')), null, 'and not in the ⋯ menu');
  assert.deepEqual(await page.call(() => [document.documentElement.dataset.hints, document.getElementById('hintsbox').checked]), ['off', false], 'hints start off');
  await noExceptions('page ready: the start screen, Collaborate off, hints off');

  await loadFixture();
  await page.waitFor(`document.querySelectorAll('#fnlist .fn').length > 5`, { what: 'inventory', timeout: 60000 });
  await page.waitFor(`/sum_to/.test(document.getElementById('ccode').textContent)`, { what: 'main opened without a click', timeout: 60000 });
  await idle('main open');
  assert.equal(await text('#vname'), 'main', 'main is the open function without a click');
  assert.equal((await text('.d2-fntitle')).trim(), 'main', 'the header shows only the function name');
  assert.equal(await count('#vmeta'), 0);
  assert.deepEqual(await page.evaluate(`[...document.querySelectorAll('#tabs [role=tab]')].map((t) => t.textContent)`),
    ['Code', 'Assembly', 'Side by side', 'Bytes', 'Stack', 'Data'], 'the views, in order');
  assert.equal(await count('#fnlist .fn.sel[data-addr="0x1198"]'), 1);
  assert.ok(await count('#ccode .t[data-kind=variable]') > 0, 'variables are tokens');
  await page.hover('#c-L5 .ct');
  await sleep(900);
  assert.equal(await page.evaluate(`document.getElementById('d2card').hidden`), true, 'with hints off, hovering a line shows no card');
  await page.hover('#c-L5 .t[data-sym="v1"]');
  await sleep(900);
  assert.equal(await page.evaluate(`document.getElementById('d2card').hidden`), true, 'nor a name');
  assert.equal(await count('#c-L5.hl-hover'), 1, 'but the line under the pointer is still highlighted, as its assembly is');
  await page.key('2');
  await page.waitFor(`document.getElementById('a-0x11a4')`, { what: 'the assembly', timeout: 30000 });
  await page.hover('#a-0x11a4');
  await sleep(900);
  assert.equal(await page.evaluate(`document.getElementById('d2card').hidden`), true, 'nor an instruction');
  await page.key('1');
  assert.equal(await page.call(() => { const t = document.getElementById('tip'); return t.hidden || t.getClientRects().length === 0; }), true, 'and no tip strip');
  const collab = await page.call(() => {
    const b = document.getElementById('collabbtn');
    const said = document.getElementById(b.getAttribute('aria-describedby'))?.textContent;
    return [b.disabled, b.title, said];
  });
  assert.equal(collab[0], false, 'Collaborate is on once a program is open');
  assert.match(collab[1], /^Work on this program with others in real time: share an invite link/, 'its tooltip says what it is');
  assert.equal(collab[2], collab[1], 'and so does its accessible description');
  await page.click('#collabbtn');
  await page.waitFor(`document.getElementById('d2collab')?.open`, { what: 'the collaboration dialog', timeout: 10000 });
  await page.key('Escape');
  await page.waitFor(`!document.getElementById('d2collab')?.open`, { what: 'dialog closed', timeout: 10000 });
  await noExceptions('open a program: the name alone in the header, the views in order, no hover card, Collaborate opens the dialog');

  await page.navigate(`${server.base}/decompile/?student=true`);
  await ready('?student=true ready');
  assert.deepEqual(await page.call(() => [document.documentElement.dataset.hints, document.getElementById('hintsbox').checked]), ['on', true], '?student=true turns hints on');
  await loadFixture();
  await page.waitFor(`/sum_to/.test(document.getElementById('ccode').textContent)`, { what: 'main again', timeout: 60000 });
  await idle('main open with hints');
  await noExceptions('?student=true turns hints on');

  assert.equal(await page.call(() => document.documentElement.dataset.theme), 'dark', 'the page opens in the dark theme');
  await page.click('#themebtn');
  assert.equal(await page.call(() => document.documentElement.dataset.theme), 'light', 'the toggle switches to light');
  await page.click('#themebtn');
  assert.equal(await page.call(() => document.documentElement.dataset.theme), 'dark', 'and back to dark');
  await noExceptions('the theme toggle sets data-theme');

  await page.hover('#c-L5 .ct');
  await sleep(700);
  assert.equal(await page.evaluate(`!document.getElementById('d2card').hidden`), true, 'with hints on, the hover card shows');
  assert.match(await text('#d2card'), /^Line 5/);
  const card = await text('#d2card');
  await page.key('Escape');
  await noExceptions('hover a line');

  await page.click('#ccode');
  await page.key(' ', { code: 'Space' });
  await sleep(300);
  const engineHasInspect = await count('#asmcode .d2-ar') > 0;
  if (engineHasInspect) {
    assert.match(await text('#asmcode .d2-as[data-line="5"]'), /^5v1 = sum_to\(add\(argc,3\)\);$/, 'each C line heads the instructions it became');
    assert.equal(await count('#asmcode .d2-as[data-role="prologue"]'), 1, 'the prologue has one "Function setup" heading');
    assert.deepEqual(await page.call(() => {
      const row = document.getElementById('a-0x11a4');
      return [row.querySelector('.am').textContent, row.querySelector('.ao').textContent, row.title];
    }), ['mov', 'dword ptr [rbp - 0x14], edi', 'MOV dword ptr [RBP + -0x14],EDI'], 'easy spelling on screen, the exact text in the title');
    assert.match(card, /Line 5 → 2 instructions \+6 that set it up/, 'the card counts the inferred set-up');
    assert.ok(await count('#asmcode .d2-ar[data-inferred="1"][data-band="5"]') === 6, 'the argument set-up rows share line 5\'s band, dashed');
    assert.ok(await count('#asmcode .d2-ar[data-role="prologue"]') === 6);
    await noExceptions('Space to Assembly (inferred attribution)');
  } else {
    assert.match(await text('#asmcode'), /inspect/, 'the Assembly tab explains what it waits for');
    skipped.push('Assembly rows (the built wasm has no inspect)');
  }
  await page.key(' ', { code: 'Space' });
  await sleep(150);

  await page.click('#c-L5 .t[data-sym="v1"]');
  await page.key('n');
  await page.waitFor(`!document.getElementById('d2pop').hidden`, { what: 'rename popover' });
  await page.type('total');
  await page.key('Enter');
  await page.waitFor(`document.getElementById('sesslist')?.children.length === 1`, { what: 'edit recorded', timeout: 60000 });
  await page.waitFor(`document.getElementById('cancelbtn').disabled`, { what: 'edit finished', timeout: 60000 });
  const mark = await page.evaluate(`document.querySelector('#sesslist .mk')?.title`);
  if (engineHasInspect && mark === 'applied') {
    assert.match(await text('#ccode'), /\btotal\b/, 'the renamed local is in the C');
    await noExceptions('rename v1 to total (applied)');

    await page.click('#c-L5 .t[data-sym="total"]');
    await page.key('ArrowDown');
    assert.equal(await count('#c-L6.hl-sel'), 1, 'ArrowDown from a selected variable steps to the next line');
    assert.equal(await count('#c-L1.hl-sel'), 0);
    await noExceptions('ArrowDown steps from the selected variable');

    await page.click('#c-L6 .ct');
    await page.key(';');
    await page.waitFor(`!document.getElementById('d2pop').hidden`, { what: 'comment popover' });
    await page.type('calls printf');
    await page.key('Enter');
    await page.waitFor(`/calls printf/.test(document.getElementById('ccode').textContent)`, { what: 'comment rendered', timeout: 60000 });
    await idle('comment applied');
    await page.click('#sesslist li:last-child [data-act=edit-edit]');
    await page.waitFor(`!document.getElementById('d2pop').hidden`, { what: 'rail edit popover' });
    await page.type('prints the sum');
    await page.key('Enter');
    await page.waitFor(`/prints the sum/.test(document.getElementById('ccode').textContent)`, { what: 'edited comment rendered', timeout: 60000 });
    await idle('rail edit applied');
    const rows = await page.evaluate(`[...document.querySelectorAll('#sesslist li')].map((li) => li.querySelector('.mk').title + ' ' + li.querySelector('.tx').textContent)`);
    assert.deepEqual(rows.filter((r) => /Note at/.test(r)), ['applied Note at 11e1: prints the sum'], 'editing a note from the panel keeps one typed, applied record');
    await noExceptions('edit a comment from the rail');

    await page.key('Escape');
    await page.key('x');
    await page.waitFor(`document.getElementById('xrefs').open && /_start/.test(document.getElementById('xrefs').textContent)`, { what: 'references', timeout: 60000 });
    assert.match(await text('#xrefstitle'), /^References to main$/, 'x with nothing selected asks about the open function');
    assert.deepEqual(await page.call(() => [...document.querySelectorAll('#xrefs .xr-name')].map((e) => e.textContent)), ['_start', 'add', 'sum_to', 'printf', 's_2004'],
      'who calls main, what it calls, the data it uses');
    await page.key('Escape');
    await page.waitFor(`!document.getElementById('xrefs').open`, { what: 'x dialog closed' });
    const sym = await page.call(() => document.querySelector('#ccode .t[data-kind="variable"][data-sym]').dataset.sym);
    await page.click(`#ccode .t[data-sym="${sym}"]`);
    await page.key('x');
    await page.waitFor(`document.getElementById('xrefs').open && document.querySelectorAll('#xrefs .xr-row').length > 0`, { what: 'variable uses' });
    assert.equal(await text('#xrefstitle'), `Uses of ${sym}`);
    const useLines = await page.call(() => [...document.querySelectorAll('#xrefs .xr-row')].map((e) => Number(e.dataset.line)));
    assert.ok(useLines.length >= 2 && useLines.every((n) => n > 0), 'one row per line that uses it');
    await page.key('ArrowDown');
    await page.key('Enter');
    await page.waitFor(`!document.getElementById('xrefs').open`, { what: 'x row opened' });
    assert.equal(await count(`#c-L${useLines[1]}.hl-sel`), 1, 'Enter on a row selects that line');
    await noExceptions('x: references of the function and the lines a variable is on');

    const railShown = () => page.call(() => !document.getElementById('rail').hidden);
    const before = await railShown();
    await page.key('e');
    assert.equal(await railShown(), !before, 'e toggles the Explain panel');
    await page.key('e');
    assert.equal(await railShown(), before);

    await page.key('s');
    await sleep(200);
    assert.equal(await count('#panes.split #asmcode.no-bytes'), 1, 'split view hides the bytes column by default');
    assert.ok(await count('#asmcode .ao[title]') > 0, 'operands keep their full text as a title');
    await page.key('b');
    assert.equal(await count('#asmcode.no-bytes'), 0, 'b shows it in split view');
    await page.key('b');
    await page.key('s');
    await sleep(150);
    assert.equal(await count('#asmcode.no-bytes'), 1, 'the single view keeps its own setting (off by default)');
    await noExceptions('side by side bytes column');
  } else {
    assert.match(await text('#sesslist'), /name main::v1 total/, 'the edit is kept in the session');
    assert.equal(mark, engineHasInspect ? 'applied' : 'not yet sent', 'the rail is honest about the outcome');
    skipped.push('rename applied by the engine (the built wasm has no --assert)');
  }

  await page.key('3');
  await sleep(200);
  if (await count('#hexdump .hb[data-a]') > 0) {
    await page.click('#hexdump .hb[data-a="0x11e1"]');
    await page.key('9');
    await page.key('0');
    await page.waitFor(`document.querySelectorAll('#hexdump .hb.pa').length > 0`, { what: 'patched byte' });
    await page.waitFor(`!document.getElementById('patchbtn').disabled`, { what: '#patchbtn enabled' });
    await page.key('Escape');
    await page.waitFor(`document.getElementById('cancelbtn').disabled`, { what: 'patch sent', timeout: 60000 });
    await noExceptions('type 90 in the Bytes tab');
  } else {
    assert.match(await text('#hexdump'), /inspect/);
    skipped.push('byte patching (the built wasm has no inspect)');
  }

  const shown = (sel) => page.call((s) => { const el = document.querySelector(s); return !!el && el.getClientRects().length > 0; }, sel);
  assert.ok(await page.call(() => document.getElementById('hintsbox').checked), '"Show hints" is on with ?student=true');
  assert.ok(await shown('#hint'), 'the status bar hint shows');
  await page.click('#hintsbox');
  assert.equal(await page.call(() => document.documentElement.dataset.hints), 'off', 'unticking turns hints off');
  assert.ok(!(await shown('#hint')), 'the status bar hint is hidden');
  assert.deepEqual(await page.call(() => { const p = JSON.parse(localStorage.getItem('kuna.d2.prefs')); return [p.hints, p.hintsSet]; }), [false, true], 'and the choice is kept');
  await page.key('4');
  await sleep(200);
  if (await count('#stackframe .d2frame') > 0) {
    assert.ok(!(await shown('.d2-stacklede')), 'the stack view drops its explanation');
    assert.ok(!(await shown('#stackframe tr.ret .sa')), 'and the slot notes that teach');
    assert.ok(await shown('#stackframe tr.ret .sz'), 'but keeps the facts');
  }
  await page.click('#hintsbox');
  assert.equal(await page.call(() => document.documentElement.dataset.hints), 'on', 'ticking turns them back on');
  assert.ok(await shown('#hint'), 'the status bar hint is back');
  if (await count('#stackframe .d2frame') > 0) assert.ok(await shown('.d2-stacklede'), 'so is the stack explanation');
  await page.key('3');
  await sleep(150);
  await noExceptions('"Show hints" hides and restores the teaching notes');

  for (const width of [1024, 820]) {
    await page.viewport(width, 860);
    await sleep(250);
    const overflow = await page.evaluate(`document.documentElement.scrollWidth - document.documentElement.clientWidth`);
    assert.ok(overflow <= 0, `no horizontal page overflow at ${width}px (got ${overflow})`);
  }
  await page.viewport(1280, 860);
  await noExceptions('layout at 1024 and 820 px');

  await page.navigate(`${server.base}/decompile/?student=true`);
  await ready('reload ready');
  await page.call(() => {
    window.restoredToasts = 0;
    new MutationObserver((changes) => {
      for (const c of changes) for (const n of c.addedNodes) if (/Restored/.test(n.textContent)) window.restoredToasts++;
    }).observe(document.getElementById('d2toasts'), { childList: true });
    return true;
  });
  await loadFixture();
  await page.waitFor(`document.querySelector('.d2banner')`, { what: 'restored-session banner', timeout: 60000 });
  assert.match(await text('.d2banner'), /Restored \d+ changes? from last time/);
  await noExceptions('reload restores the session');

  if (engineHasInspect) {
    await page.waitFor(`document.querySelector('#fnlist .fn.sel') && document.getElementById('cancelbtn').disabled`, { what: 'restored main', timeout: 60000 });
    await page.key('1');
    await page.waitFor(`/add\\(argc,3\\)/.test(document.getElementById('ccode').textContent)`, { what: 'restored main in C', timeout: 60000 });
    await setSelect('lang', 'rust');
    await page.waitFor(`/unsafe fn main/.test(document.getElementById('ccode').textContent)`, { what: 'Rust view', timeout: 60000 });
    await idle('Rust view idle');
    assert.equal(await page.call(() => window.restoredToasts), 1, 'a re-index does not toast the restore again');
    assert.equal(await count('.d2banner'), 0, 'nor show its banner');
    assert.match(await text('#railvars'), /argc\s*i32/, 'the rail reads the Rust signature');
    await page.click('#ccode .t[data-sym="argc"]');
    await page.key('y');
    await sleep(200);
    assert.ok((await toasts()).some((t) => /Retyping needs the C view/.test(t)), 'retyping in the Rust view says it needs C');
    assert.equal(await page.evaluate(`document.getElementById('d2pop').hidden`), true, 'and opens no dialog');
    await noExceptions('Rust view: no re-toast, C-only edits refused with a hint');
  }

  await page.navigate(`${server.base}/decompile/`);
  await ready('reload ready');
  await page.call((key, stored) => {
    localStorage.clear();
    localStorage.setItem('kuna.d2.prefs', JSON.stringify({ v: 1, tab: 'c' }));
    localStorage.setItem(key, stored);
    return true;
  }, 'kuna.d2.session.' + sampleHash, JSON.stringify({ v: 1, rawSeq: 1,
    records: [['raw:1', { kind: 'raw', text: 'bytes 0x10 zz' }]], bytes: [] }));
  await loadFixture();
  await page.waitFor(`document.querySelectorAll('#fnlist .fn').length > 5`, { what: 'inventory despite a bad stored directive', timeout: 60000 });
  if (engineHasInspect) {
    await page.waitFor(`/sum_to/.test(document.getElementById('ccode').textContent)`, { what: 'main despite a bad stored directive', timeout: 60000 });
    assert.match(await page.evaluate(`document.querySelector('#sesslist .mk')?.title || ''`), /could not read it/, 'the rail marks the refused directive');
    await page.click('#sesslist [data-act=edit-remove]');
    await page.waitFor(`document.querySelectorAll('#sesslist li').length === 0`, { what: 'refused directive removed', timeout: 60000 });
    await noExceptions('a stored directive the engine refuses does not lock the binary out');
  }

  await page.navigate(`${server.base}/decompile/`);
  await ready('no switch, no choice');
  assert.equal(await page.call(() => document.documentElement.dataset.hints), 'off', 'a version-1 record (hints on by default then) does not turn hints on');
  await page.click('#hintsbox');
  assert.equal(await page.call(() => document.documentElement.dataset.hints), 'on', 'ticking turns them on');
  await page.navigate(`${server.base}/decompile/`);
  await ready('reload after ticking');
  assert.deepEqual(await page.call(() => [document.documentElement.dataset.hints, document.getElementById('hintsbox').checked]), ['on', true], 'the choice is remembered without the parameter');
  await page.click('#hintsbox');
  await page.navigate(`${server.base}/decompile/?student=true`);
  await ready('the switch over a choice');
  assert.equal(await page.call(() => document.documentElement.dataset.hints), 'on', '?student=true wins over having turned them off');
  await page.navigate(`${server.base}/decompile/`);
  await ready('reload after unticking');
  assert.equal(await page.call(() => document.documentElement.dataset.hints), 'off', 'and turning them off is remembered too');
  await noExceptions('an explicit toggle is remembered across reloads; ?student=true wins for its load');

  await page.navigate(`${server.base}/decompile/`);
  await ready('#pick enabled before pasting');
  const b64 = readFileSync(fixture('sample.elf')).toString('base64');
  await page.click('#welcomepaste');
  await page.call((t) => {
    const ta = document.querySelector('#d2pop textarea');
    ta.value = t;
    ta.dispatchEvent(new Event('input', { bubbles: true }));
  }, b64.match(/.{1,76}/g).join('\n'));
  await page.click('#d2pop button[type=submit]');
  await page.waitFor(`document.getElementById('crumbname').textContent === 'pasted.elf' && document.getElementById('vname').textContent === 'main'`, { what: 'pasted base64 opened', timeout: 60000 });
  await page.navigate(`${server.base}/decompile/`);
  await ready('#pick enabled before Ctrl+V');
  const paste = (t) => page.call((text) => {
    const dt = new DataTransfer();
    dt.setData('text/plain', text);
    document.body.dispatchEvent(new ClipboardEvent('paste', { clipboardData: dt, bubbles: true, cancelable: true }));
    return true;
  }, t);
  await paste('main');
  await page.waitFor(`[...document.querySelectorAll('.d2-toast')].some((t) => t.textContent.includes('not a program in base64'))`, { what: 'stray paste warns', timeout: 5000 });
  assert.equal(await text('#crumbname'), '', 'a stray word opens nothing');
  await paste(`data:application/octet-stream;base64,${b64}`);
  await page.waitFor(`document.getElementById('crumbname').textContent === 'pasted.elf' && document.getElementById('vname').textContent === 'main'`, { what: 'Ctrl+V base64 opened', timeout: 60000 });
  await noExceptions('base64 text opens a program from Paste base64 and from Ctrl+V; a stray word only warns');

  for (const path of ['/', '/dev-viz/']) {
    const html = await (await fetch(`${server.base}${path}`)).text();
    assert.ok(/href="\.\.?\/decompile\/"/.test(html), `${path} links to /decompile/`);
  }
  assert.equal((await fetch(`${server.base}/decompile2/`)).status, 404, 'the old /decompile2/ address is gone');
  done.push('the nav links to /decompile/; /decompile2/ is gone');

  await page.navigate(`${server.base}/decompile/`);
  await ready('before the crackme');
  await openSample(page, 'crackme.elf');
  await page.waitFor(`/check/.test(document.getElementById('ccode').textContent)`, { what: 'crackme main', timeout: 60000 });
  await idle('crackme open');
  assert.doesNotMatch(await text('#ccode'), /return-dupe/, 'kuna\'s notes are not in the code');
  assert.match(await text('#ccode .d2-ty .ct'), /^typedef struct \w+ \w+;/, 'the types main uses are defined above it');
  const signature = '#ccode .d2-cl:not(.d2-ty) .ct';
  assert.equal(await text(signature), 'int main(void)', 'not even on the signature');
  await page.click(signature);
  assert.match(await text('#railsel'), /^int main\(void\)\/\/ return-dupe The machine code shares one return between several paths/,
    'selecting the line shows its note in the Explain panel, in words');
  await page.key('Escape');
  assert.deepEqual(await page.call(() => [document.getElementById('fnpanel').hidden, document.getElementById('strpanel').hidden]), [false, true],
    'the sidebar starts on the functions');
  await page.click('#side-strs');
  await page.waitFor(`document.querySelectorAll('#strlist .str').length > 0`, { what: 'the strings', timeout: 60000 });
  assert.equal(await page.call(() => document.getElementById('fnpanel').hidden), true, 'Strings replaces the function list');
  await page.click('#strfilter');
  await page.type('flag');
  await page.waitFor(`document.querySelectorAll('#strlist .str').length === 4`, { what: 'the search', timeout: 10000 });
  assert.deepEqual(await page.call(() => [...document.querySelectorAll('#strlist .str .sx')].map((b) => b.textContent)),
    ['flag{str1ngs_4re_3asy}', 'Nope, that is not the flag.', 'Enter the flag: ', 'Correct! You found the flag.'], 'what matches "flag", used strings first');
  assert.match(await text('#strlist .str[data-addr="0x2004"] .su'), /^Used in check ×2 through the pointer secret all uses$/);
  const flagLink = '#strlist .str[data-addr="0x2004"] a.xt';
  const sites = (await page.call((s) => document.querySelector(s).dataset.sites, flagLink)).split(' ');
  await page.click(flagLink);
  await page.waitFor(`document.getElementById('vname').textContent === 'check' && document.querySelector('#ccode .d2-cl.hl-sel') !== null`, { what: 'check, at the use', timeout: 60000 });
  assert.match(await text('#ccode .d2-cl.hl-sel'), /secret/, 'the selected line is the one reading the flag pointer');
  assert.equal(await page.call(() => document.getElementById('asmcode').getAttribute('aria-activedescendant')), `a-${sites[0]}`, 'at its first use');
  await page.click(flagLink);
  await page.waitFor(`document.getElementById('asmcode').getAttribute('aria-activedescendant') === 'a-${sites[1]}'`, { what: 'the next use', timeout: 10000 });
  assert.match(await text('#ccode .d2-cl.hl-sel'), /strcmp\(input,secret\)/, 'a second click goes to its next use');
  await page.click('#strlist .str[data-addr="0x2037"] .sx');
  await page.waitFor(`document.getElementById('vname').textContent === 'main' && /Enter the flag/.test(document.querySelector('#ccode .d2-cl.hl-sel')?.textContent || '')`, { what: 'main at the prompt', timeout: 60000 });
  const flip = await page.call(() => [...document.querySelectorAll('#ccode .d2-cl')].find((row) => /if \(check\(/.test(row.textContent)).dataset.line);
  assert.equal(await text(`#c-L${flip} .ct`), '  if (check(buf))', 'a flipped if reads as plain code');
  await page.click(`#c-L${flip} .ct`);
  assert.match(await text('#railsel .x-tag'), /^\/\/ branch-flip The decompiler flipped this if/, 'and says it was flipped once selected');
  await page.key('2');
  await page.waitFor(`/if \\(check\\(buf\\)\\)/.test(document.getElementById('asmcode').textContent)`, { what: 'the assembly heading of the flipped if', timeout: 30000 });
  assert.doesNotMatch(await text('#asmcode'), /branch-flip/, 'the assembly headings leave the note out too');
  await page.key('1');
  await page.call(() => document.querySelector('#strlist .str[data-addr="0x2004"] .sx').focus());
  await page.key(' ', { code: 'Space' });
  await page.waitFor(`document.getElementById('vname').textContent === 'check'`, { what: 'Space on a string', timeout: 60000 });
  assert.equal(await page.call(() => document.getElementById('tab-c').getAttribute('aria-selected')), 'true', 'Space opens the string, not the Assembly view');
  await page.key('x');
  await page.waitFor(`document.getElementById('xrefs').open && document.querySelectorAll('#xrefs .xr-row').length > 0`, { what: 'x on a string', timeout: 10000 });
  assert.equal(await text('#xrefstitle'), 'Uses of "flag{str1ngs_4re_3asy}"', 'x on a string asks about the string, not the open function');
  assert.deepEqual(await page.call(() => [...document.querySelectorAll('#xrefs .xr-row')].map((r) => [r.dataset.site, r.querySelector('.xr-name').textContent, r.querySelector('.xr-how').textContent])),
    sites.map((at) => [at, 'check', 'reads the pointer secret']), 'every use, with the pointer it reads');
  await page.key('ArrowDown');
  await page.key('Enter');
  await page.waitFor(`!document.getElementById('xrefs').open && document.getElementById('asmcode').getAttribute('aria-activedescendant') === 'a-${sites[1]}'`, { what: 'a string use from x', timeout: 30000 });
  await page.hover('#strlist .str[data-addr="0x201b"] .sx');
  await page.click('#strlist .str[data-addr="0x201b"] .sr');
  await page.waitFor(`document.getElementById('xrefs').open && document.querySelectorAll('#xrefs .xr-row').length === 2`, { what: 'all uses of a string', timeout: 10000 });
  assert.deepEqual(await page.call(() => [...document.querySelectorAll('#xrefs .xr-name')].map((e) => e.textContent)), ['check', 'main'], 'the button lists the uses too');
  await page.call(() => document.querySelectorAll('#xrefs .xr-row')[1].click());
  await page.waitFor(`document.getElementById('vname').textContent === 'main' && /Nope/.test(document.querySelector('#ccode .d2-cl.hl-sel')?.textContent || '')`, { what: 'main at the use', timeout: 60000 });
  await page.click('#ccode .d2-cl');
  await page.key('x');
  await page.waitFor(`document.getElementById('xrefs').open`, { what: 'x after the code was clicked', timeout: 10000 });
  assert.match(await text('#xrefstitle'), /^(References to|Uses of) (?!")/, 'once the code is clicked, x asks about the code again');
  await page.key('Escape');
  await page.waitFor(`!document.getElementById('xrefs').open`, { what: 'x dialog closed', timeout: 10000 });
  await page.call(() => document.querySelector('#strlist .str[data-addr="0x2004"] .sx').focus());
  await page.key(' ', { code: 'Space' });
  await page.waitFor(`document.getElementById('vname').textContent === 'check'`, { what: 'back in check', timeout: 60000 });
  await page.key('/');
  assert.equal(await page.call(() => document.activeElement.id), 'strfilter', '/ searches the list that is open');
  await page.call(() => { const i = document.getElementById('strfilter'); i.value = 'ld-linux'; i.dispatchEvent(new Event('input')); return true; });
  await page.waitFor(`document.querySelectorAll('#strlist .str').length === 1`, { what: 'an unused string', timeout: 10000 });
  await page.click('#strlist .str .sx');
  await page.waitFor(`document.getElementById('tab-data').getAttribute('aria-selected') === 'true' && /ld-linux/.test(document.querySelector('#datalist .dv-row.sel .dv-v')?.textContent || '')`, { what: 'it in the Data tab', timeout: 30000 });
  await page.click('#side-fns');
  assert.equal(await page.call(() => document.getElementById('fnpanel').hidden), false, 'back to the functions');
  await setSelect('mode', 'fast');
  await page.waitFor(`document.querySelectorAll('#fnlist .fn').length > 3 && document.getElementById('vname').textContent === 'check'`, { what: 'reopened in Fast', timeout: 60000 });
  await idle('before Cancel');
  await page.call(() => {
    [...document.querySelectorAll('#fnlist .fn')].find((row) => row.textContent === 'main').click();
    document.getElementById('side-strs').click();
    document.getElementById('cancelbtn').click();
    return true;
  });
  assert.match(await text('#strnone'), /^Stopped\. Find the strings$/, 'Cancel while the strings wait their turn says so');
  await page.click('#strnone [data-act=strings-load]');
  await page.waitFor(`document.querySelectorAll('#strlist .str').length > 0`, { what: 'the strings again', timeout: 60000 });
  await noExceptions('Strings: search "flag", go to each use, show an unused string in the Data tab');

  await setSelect('mode', 'auto');
  await page.waitFor(`[...document.querySelectorAll('#fnlist .fn')].some((row) => row.textContent === 'main')`, { what: 'crackme in Auto', timeout: 60000 });
  await idle('crackme in Auto');
  await page.call(() => { [...document.querySelectorAll('#fnlist .fn')].find((row) => row.textContent === 'check').click(); return true; });
  await page.click('#tab-c');
  await page.waitFor(`document.getElementById('vname').textContent === 'check' && document.querySelector('#ccode .t[data-sym="len"]') !== null`, { what: 'check names strlen\'s result len', timeout: 60000 });
  assert.match(await text('#ccode'), /\blen = strlen\(input\);/, 'a local holding strlen\'s result is named len');
  assert.match(await text('#ccode'), / {2}int v1;/, 'the other local keeps its number');
  const renameOnPage = async (from, to, what) => {
    await page.click(`#ccode .t[data-sym="${from}"]`);
    await page.key('n');
    await page.waitFor(`!document.getElementById('d2pop').hidden`, { what: `rename popover for ${from}` });
    await page.type(to);
    await page.key('Enter');
    await page.waitFor(`new RegExp('\\\\b${to}\\\\b').test(document.getElementById('ccode').textContent)`, { what, timeout: 60000 });
    await idle(what);
  };
  const allApplied = () => page.evaluate(`[...document.querySelectorAll('#sesslist .mk')].every((m) => m.title === 'applied')`);
  await renameOnPage('v1', 'len', 'v1 renamed onto the library name len');
  assert.match(await text('#ccode'), /\bv2 = strlen\(input\);/, 'strlen\'s local gives the name up and prints its number');
  assert.match(await text('#ccode'), / {2}int len;/, 'the renamed local takes len');
  await renameOnPage('v2', 'size', 'the displaced local renamed by its number');
  assert.match(await text('#ccode'), /\bsize = strlen\(input\);/, 'the next rename reaches it');
  assert.match(await text('#ccode'), / {2}int len;/, 'and the first rename holds');
  assert.ok(await allApplied(), 'every edit applied');
  await setSelect('mode', 'reliable');
  await page.waitFor(`document.getElementById('vname').textContent === 'check' && document.getElementById('cancelbtn').disabled && /strlen\\(input\\)/.test(document.getElementById('ccode').textContent)`, { what: 'check in Reliable', timeout: 60000 });
  await idle('check in Reliable');
  assert.match(await text('#ccode'), /\bsize = strlen\(input\);/, 'after a switch to Reliable the rename is on the same local');
  assert.match(await text('#ccode'), /\blen;/, 'and so is the other');
  assert.ok(await allApplied(), 'every edit still applies');
  assert.deepEqual((await toasts()).filter((t) => /No symbol|Ambiguous|not applied|rejected/i.test(t)), [], 'no edit is refused after the switch');
  await setSelect('mode', 'auto');
  await page.waitFor(`document.getElementById('vname').textContent === 'check' && document.getElementById('cancelbtn').disabled && /\\bsize = strlen/.test(document.getElementById('ccode').textContent)`, { what: 'check back in Auto', timeout: 60000 });
  await idle('check back in Auto');
  await noExceptions('rename onto a library name, rename the displaced local, switch modes');
  await page.call(() => { [...document.querySelectorAll('#fnlist .fn')].find((row) => row.textContent === 'main').click(); return true; });
  await page.click('#tab-c');
  await page.waitFor(`document.getElementById('vname').textContent === 'main' && /Enter the flag/.test(document.getElementById('ccode').textContent)`, { what: 'crackme main again', timeout: 60000 });
  await idle('crackme main for the bytes');
  await page.viewport(1280, 400);
  const inPane = (sel, pane) => page.call((s, p) => {
    const el = document.querySelector(s);
    const box = document.getElementById(p).getBoundingClientRect();
    const r = el?.getBoundingClientRect();
    return !!r && r.height > 0 && r.top >= box.top && r.bottom <= box.bottom;
  }, sel, pane);
  await page.key('3');
  await page.call(() => { const h = document.getElementById('hexdump'); h.scrollTop = h.scrollHeight; return true; });
  await page.key('1');
  const [firstLine, firstAddr] = await page.call(() => {
    const row = document.querySelector('#ccode .d2-cl[data-addrs]');
    return [row.dataset.line, row.dataset.addrs.split(' ')[0]];
  });
  await page.click(`#c-L${firstLine} .ct`);
  await page.key('3');
  assert.ok(await count(`#hexdump .hb.hl-sel[data-a="${firstAddr}"]`) === 1, 'a line selected in the code is marked in the bytes');
  assert.ok(await inPane(`#hexdump .hb[data-a="${firstAddr}"]`, 'hexdump'), 'and the bytes view scrolls to its first instruction');
  await page.key('2');
  const lastAddr = await page.call(() => [...document.querySelectorAll('#asmcode .d2-ar')].at(-1).dataset.addr);
  await page.click(`#a-${lastAddr}`);
  await page.click('#tab-bytes');
  assert.ok(await inPane(`#hexdump .hb[data-a="${lastAddr}"]`, 'hexdump'), 'an instruction selected in the assembly is in view in the bytes');
  assert.ok(await page.call((a) => document.querySelector(`#hexdump .hb[data-a="${a}"]`).classList.contains('hl-sel'), lastAddr), 'and marked');
  await page.call(() => { document.getElementById('hexdump').scrollTop = 0; return true; });
  await page.key('2');
  await page.call(() => { document.getElementById('asmcode').scrollTop = 0; return true; });
  await page.key('3');
  assert.ok(await inPane(`#hexdump .hb[data-a="${lastAddr}"]`, 'hexdump'), 'from the keyboard too');
  await page.click(`#hexdump .hb[data-a="${lastAddr}"]`);
  await page.key('Escape');
  await page.key('2');
  assert.ok(await inPane(`#a-${lastAddr}`, 'asmcode'), 'and back in the assembly, the instruction whose byte was picked is in view');
  await page.viewport(1280, 860);
  await noExceptions('the Bytes view opens at the selected line or instruction, and the Assembly at a picked byte');

  await setSelect('mode', 'auto');
  await openSample(page, 'structs.elf');
  await page.waitFor(`[...document.querySelectorAll('#fnlist .fn')].some((row) => row.textContent === 'make_item')`, { what: 'structs inventory', timeout: 60000 });
  await idle('structs open');
  await page.call(() => { [...document.querySelectorAll('#fnlist .fn')].find((row) => row.textContent === 'make_item').click(); return true; });
  await page.click('#tab-c');
  await page.waitFor(`document.getElementById('vname').textContent === 'make_item' && document.querySelector('#ccode .d2-tyhead')`, { what: 'make_item with its types', timeout: 60000 });
  assert.equal(await text('#ccode .d2-tyhead'), 'Types this function uses 1 type');
  const folded = () => page.call(() => [document.querySelector('.d2-tytoggle').getAttribute('aria-expanded'), getComputedStyle(document.getElementById('c-L1')).display]);
  assert.deepEqual(await folded(), ['false', 'none'], 'the definitions start folded');
  await page.click('.d2-tytoggle');
  assert.equal((await folded())[0], 'true', 'the heading unfolds them');
  const shaded = await page.call(() => [...document.querySelectorAll('#ccode .d2-cl.d2-ty')].map((row) => row.querySelector('.ct').textContent));
  assert.equal(shaded[0], 'typedef struct struct_0 struct_0;');
  assert.ok(shaded.includes('struct struct_0 {') && shaded.includes('    unsigned long field_0x8;'), 'struct_0 is defined above make_item');
  assert.match(await page.call((n) => document.getElementById(`c-L${n + 1}`).textContent, shaded.length), /make_item\(/, 'the function starts right after them');
  assert.equal(await count('#ccode .d2-ty .t'), 0, 'nothing in the definitions is a renamable name');
  await page.click('#c-L4 .ct');
  assert.match(await text('#railbody .x-card'), /Part of the definition of struct_0, a type this function uses\..*field_0x8 is the field 0x8 bytes from the start/s,
    'a definition line explains itself');
  await page.call(() => { [...document.querySelectorAll('#fnlist .fn')].find((row) => row.textContent === 'main').click(); return true; });
  await page.waitFor(`document.getElementById('vname').textContent === 'main' && /make_item/.test(document.getElementById('ccode').textContent)`, { what: 'main', timeout: 60000 });
  await page.call(() => { [...document.querySelectorAll('#fnlist .fn')].find((row) => row.textContent === 'make_item').click(); return true; });
  await page.waitFor(`document.getElementById('vname').textContent === 'make_item' && document.querySelector('#ccode .d2-tyhead')`, { what: 'make_item again', timeout: 60000 });
  assert.equal((await folded())[0], 'true', 'opened, the definitions stay open for the visit');
  await page.click('.d2-tytoggle');
  assert.deepEqual(await folded(), ['false', 'none'], 'the heading folds the definitions');
  await page.call(() => { document.getElementById('ccode').focus(); return true; });
  await page.key('ArrowDown');
  assert.equal(await page.call(() => document.getElementById('ccode').getAttribute('aria-activedescendant')), `c-L${shaded.length + 1}`,
    'folded, the keyboard starts at the function');
  await page.click('.d2-tytoggle');
  assert.notEqual(await page.call(() => getComputedStyle(document.getElementById('c-L1')).display), 'none', 'and unfolds them');
  await noExceptions('the struct the decompiler worked out is defined above the function, in a block that starts folded');

  await openSample(page, 'long.elf');
  await page.waitFor(`document.getElementById('vname').textContent === 'main' && /a few words/.test(document.getElementById('ccode').textContent)`, { what: 'the long main', timeout: 60000 });
  await idle('long main open');
  const view = () => page.call(() => {
    const cc = document.getElementById('ccode');
    const top = cc.getBoundingClientRect().top;
    const first = [...cc.querySelectorAll('.d2-cl')].find((row) => row.getBoundingClientRect().bottom > top + 1);
    const cur = cc.querySelector('.t.cur');
    return { top: cc.scrollTop, first: first.dataset.line, at: Math.round(first.getBoundingClientRect().top - top), cur: cur && `${cur.closest('.d2-cl').dataset.line}:${cur.textContent}` };
  });
  const [deep, deepSym] = await page.call(() => {
    const rows = [...document.querySelectorAll('#ccode .d2-cl')].filter((row) => row.querySelector('.t[data-kind=variable][data-sym^=v]'));
    const row = rows[rows.length - 1];
    return [Number(row.dataset.line), row.querySelector('.t[data-kind=variable][data-sym^=v]').dataset.sym];
  });
  assert.ok(deep > 60, 'a line far below the declarations');
  const editDeep = async (sym, key, value, after) => {
    await page.call((n) => {
      const cc = document.getElementById('ccode');
      cc.scrollTop += document.getElementById(`c-L${n}`).getBoundingClientRect().top - cc.getBoundingClientRect().top - cc.clientHeight / 2;
      return true;
    }, deep);
    await page.click(`#c-L${deep} .t[data-sym="${sym}"]`);
    const before = await view();
    assert.ok(before.top > 0 && Number(before.first) > 40, 'scrolled well down the function');
    await page.key(key);
    await page.waitFor(`!document.getElementById('d2pop').hidden`, { what: `${key} popover` });
    await page.call(() => { document.querySelector('#d2pop input').select(); return true; });
    await page.type(value);
    await page.key('Enter');
    await page.waitFor(after, { what: `${key} ${value} applied`, timeout: 60000 });
    await idle(`${key} ${value}`);
    const name = key === 'n' ? value : sym;
    const { top, ...shown } = await view();
    assert.deepEqual(shown, { first: before.first, at: before.at, cur: `${deep}:${name}` }, `${key} ${value} keeps the same lines in view, to the pixel, with the cursor where it was`);
    await page.key('ArrowDown');
    assert.equal(await count(`#c-L${deep + 1}.hl-sel`), 1, 'and the keyboard carries on from there');
    assert.equal((await view()).top, top);
  };
  await editDeep(deepSym, 'n', 'word_count', `document.querySelector('#ccode .t[data-sym="word_count"]')`);
  await page.key('s');
  await sleep(300);
  await editDeep('word_count', 'n', 'words_seen', `document.querySelector('#ccode .t[data-sym="words_seen"]')`);
  await editDeep('words_seen', 'y', 'unsigned int', `/unsigned int words_seen;/.test(document.getElementById('ccode').textContent)`);
  await page.key('s');
  await noExceptions('renaming a variable far down a long function keeps the view where it was (Code and Side by side)');

  const editShown = async (from, key, value, after) => {
    await page.call((s) => { document.querySelector(`#ccode .t[data-sym="${s}"]`).scrollIntoView({ block: 'center' }); return true; }, from);
    await page.click(`#ccode .t[data-sym="${from}"]`);
    await page.key(key);
    await page.waitFor(`!document.getElementById('d2pop').hidden`, { what: `${key} popover for ${from}` });
    await page.call(() => { document.querySelector('#d2pop input').select(); return true; });
    await page.type(value);
    await page.key('Enter');
    await page.waitFor(after, { what: `${key} ${from} ${value}`, timeout: 60000 });
    await idle(`${key} ${from} ${value}`);
  };
  const marks = () => page.evaluate(`[...document.querySelectorAll('#sesslist .mk')].map((m) => m.title)`);
  const declares = (re) => page.call((src) => new RegExp(src).test(document.getElementById('ccode').textContent), re);
  const local = await page.call(() => /\bint (v\d+); \/\/ rbp/.exec(document.getElementById('ccode').textContent)[1]);
  await editShown(local, 'n', 'score', `document.querySelector('#ccode .t[data-sym="score_1"]') && !document.querySelector('#ccode .t[data-sym="${local}"]')`);
  await editShown('score_1', 'n', 'points', `document.querySelector('#ccode .t[data-sym="points"]') && !document.querySelector('#ccode .t[data-sym="score_1"]')`);
  await editShown('points', 'n', 'tally', `document.querySelector('#ccode .t[data-sym="tally"]') && !document.querySelector('#ccode .t[data-sym="points"]')`);
  await editShown('tally', 'y', 'unsigned int', `/unsigned int tally;/.test(document.getElementById('ccode').textContent)`);
  assert.ok((await marks()).every((m) => m === 'applied'), `every edit by the shown name applied: ${await marks()}`);
  assert.deepEqual((await toasts()).filter((t) => /No symbol|not applied|could not|without one/i.test(t)), [], 'no edit by the shown name is refused');
  await page.click('[data-act="undo"]');
  await page.waitFor(`/\\bint tally;/.test(document.getElementById('ccode').textContent)`, { what: 'undo the retype', timeout: 60000 });
  await idle('undo the retype');
  await page.click('[data-act="undo"]');
  await page.waitFor(`/\\bint points;/.test(document.getElementById('ccode').textContent)`, { what: 'undo the second rename', timeout: 60000 });
  await idle('undo the second rename');
  await page.click('[data-act="undo"]');
  await page.waitFor(`/\\bint score_1;/.test(document.getElementById('ccode').textContent)`, { what: 'undo the rename by the shown name', timeout: 60000 });
  await idle('undo the rename by the shown name');
  assert.ok(await declares('\\bint score_1;') && (await marks()).every((m) => m === 'applied'), 'undo walks back to score_1, every edit applied');
  await noExceptions('a local the printer suffixed (score_1) is renamed, renamed again, retyped and undone by the name it shows');

  console.log(`DECOMPILE BROWSER OK — ${done.join('; ')}` + (skipped.length ? `; SKIPPED: ${skipped.join('; ')}` : ''));
} finally {
  clearTimeout(guard);
  page?.close();
  chrome.close();
  await server.close();
}

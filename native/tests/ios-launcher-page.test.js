import { expect, test } from 'bun:test';
import { Window } from 'happy-dom';
import { runInNewContext } from 'node:vm';

const source = await Bun.file(new URL('../scripts/smoke-ios.js', import.meta.url)).text();
const template = source.match(/return new Response\(`([^`]*)`, \{ headers/)[1];
const page = new Function('label', 'isIPad', `return \`${template}\``)('Restored fixture', 'true');
const script = page.match(/<script type="module">([^]*)<\/script>/)[1];
const copied = 'fixture clipboard text';

function fixture({ withPaste = true } = {}) {
  const window = new Window({ url: 'http://127.0.0.1:4000/mount/' });
  const { document } = window;
  const calls = [];
  const keyboard = { setSteerShortcutActive: (active) => calls.push(`steer ${active}`) };
  if (withPaste) keyboard.paste = () => calls.push('paste');
  window.__GARCON_NATIVE__ = {
    version: 1, keyboard, requestServerChooser: () => calls.push('chooser'),
    lifecycle: { requestReload: () => calls.push('reload') }, closeWindow: () => calls.push('close'),
  };
  document.body.innerHTML = page.replace(/<script type="module">[^]*<\/script>/, '');
  document.execCommand = () => {
    const field = document.querySelector('#paste-field');
    calls.push(`copy ${field.value.slice(field.selectionStart ?? 0, field.selectionEnd ?? field.value.length)}`);
    return true;
  };
  const timers = [];
  const field = () => document.querySelector('#paste-field');
  return {
    window, document, calls, timers, field,
    status: () => document.querySelector('#paste-status').textContent,
    run: () => runInNewContext(script, { window, document, setTimeout: (callback, delay) => timers.push({ callback, delay }) }),
    keydown: (key, init = {}) => field().dispatchEvent(new window.KeyboardEvent('keydown', {
      key, ctrlKey: true, bubbles: true, cancelable: true, ...init,
    })),
    paste: () => field().dispatchEvent(new window.Event('paste', { bubbles: true, cancelable: true })),
    steer: (action) => window.dispatchEvent(new window.CustomEvent('garcon-native-key', { detail: { action } })),
  };
}

test('launcher fixture page requires the native paste bridge function', async () => {
  const fixturePage = fixture({ withPaste: false });
  try {
    expect(fixturePage.run).toThrow('Invalid native bridge');
  } finally { await fixturePage.window.happyDOM.close(); }
});

test('launcher fixture page copies its own text on Ctrl+C and asks the app to paste on Ctrl+V', async () => {
  const fixturePage = fixture();
  try {
    fixturePage.run();
    expect(fixturePage.status()).toBe('Paste idle');
    expect(fixturePage.field().value).toBe(copied);
    fixturePage.keydown('v', { ctrlKey: false });
    fixturePage.keydown('v', { shiftKey: true, ctrlKey: false });
    fixturePage.keydown('v', { altKey: true });
    fixturePage.keydown('a');
    expect(fixturePage.calls).toEqual([]);
    expect(fixturePage.status()).toBe('Paste idle');

    fixturePage.keydown('c');
    expect(fixturePage.calls).toEqual([`copy ${copied}`]);
    expect(fixturePage.status()).toBe('Copied');
    expect(fixturePage.field().value).toBe('');
    fixturePage.keydown('x');
    expect(fixturePage.calls).toEqual([`copy ${copied}`]);

    fixturePage.keydown('v');
    expect(fixturePage.calls.slice(1)).toEqual(['paste']);
  } finally { await fixturePage.window.happyDOM.close(); }
});

test('launcher fixture page asks again at once and a moment after each paste event', async () => {
  const fixturePage = fixture();
  try {
    fixturePage.run();
    fixturePage.paste();
    expect(fixturePage.status()).toBe('Pasted 1');
    expect(fixturePage.calls).toEqual(['paste']);
    expect(fixturePage.timers.map(({ delay }) => delay)).toEqual([1500]);

    fixturePage.timers[0].callback();
    fixturePage.paste();
    expect(fixturePage.status()).toBe('Pasted 2');
    expect(fixturePage.calls).toEqual(['paste', 'paste', 'paste']);
    expect(fixturePage.timers).toHaveLength(2);
  } finally { await fixturePage.window.happyDOM.close(); }
});

test('launcher fixture page starts steering and asks to paste when the app reports a swallowed press', async () => {
  const fixturePage = fixture();
  try {
    fixturePage.run();
    fixturePage.document.querySelector('#steer-on').onclick();
    expect(fixturePage.calls).toEqual(['steer true']);

    fixturePage.steer('reload');
    expect(fixturePage.calls).toEqual(['steer true']);
    expect(fixturePage.status()).toBe('Paste idle');

    fixturePage.steer('steer-or-submit');
    expect(fixturePage.status()).toBe('Steered 1');
    expect(fixturePage.calls.slice(1)).toEqual(['paste']);
    fixturePage.steer('steer-or-submit');
    expect(fixturePage.status()).toBe('Steered 2');
  } finally { await fixturePage.window.happyDOM.close(); }
});

import { expect, test } from 'bun:test';
import { createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { createConnection } from 'node:net';
import { resolve } from 'node:path';
import { adb, checkSmokeLog, smokeUiNodes } from '../scripts/android-r8-smoke';
import { androidAdaptiveIcon } from '../scripts/mobile-icons';

const root = resolve(import.meta.dir, '..');
const workflow = Bun.YAML.parse(await readFile(resolve(root, '../.github/workflows/native-app.yml'), 'utf8'));

test('Android CI passes the Gradle mirror to every Gradle invocation', async () => {
  const { steps } = workflow.jobs.android;
  const invocations = steps.map(step => step.run ?? step.with?.script ?? '').filter(script => script.includes('android/gradlew'));
  expect(invocations.length).toBeGreaterThan(0);
  for (const invocation of invocations) {
    expect(invocation).toContain('--init-script "$GITHUB_WORKSPACE/native/scripts/android-ci.init.gradle"');
  }
  const expected = await readFile(resolve(root, 'scripts/android-ci.init.gradle'), 'utf8');
  expect(expected).toContain('maven-central.storage-download.googleapis.com');
  expect(expected).toContain('beforeSettings');
  expect(expected).toContain('pluginManagement.repositories');
  expect(expected).not.toMatch(/buildSrc|buildscript/);
});

test('R8 UI parsing uses bare Compose tags and visible saved-server state', () => {
  const initial = smokeUiNodes(`<hierarchy rotation="0">
    <node resource-id="address" enabled="true" content-desc="" bounds="[10,20][110,60]" />
    <node resource-id="connect" enabled="true" content-desc="" bounds="[20,80][120,140]" />
  </hierarchy>`);
  expect(initial.map(node => node.id)).toEqual(['address', 'connect']);
  expect(initial.some(node => node.id.startsWith('row:'))).toBe(false);
  expect(initial[0]).toMatchObject({ x: 60, y: 40, enabled: true });
  const rounded = smokeUiNodes('<node resource-id="address" enabled="true" bounds="[0,0][5,5]" />');
  expect(rounded[0]).toMatchObject({ x: 3, y: 3 });
  const url = 'http://10.0.2.2:32123/mount/';
  const returned = smokeUiNodes(`<hierarchy rotation="0">
    <node resource-id="back" enabled="true" content-desc="Close" bounds="[0,0][48,48]" />
    <node resource-id="row:${url}" enabled="true" content-desc="" bounds="[0,100][240,180]">
      <node resource-id="" enabled="true" content-desc="Current server" bounds="[10,110][40,140]" />
    </node>
  </hierarchy>`);
  expect(returned.some(node => node.id === 'back')).toBe(true);
  expect(returned.some(node => node.id === 'row:' + url)).toBe(true);
  expect(returned.some(node => node.description === 'Current server')).toBe(true);
});

test('async adb leaves the Bun fixture responsive until the process exits', async () => {
  let finish;
  const child = {
    stdout: new ReadableStream({ start(controller) { controller.enqueue('dump'); controller.close(); } }),
    stderr: new ReadableStream({ start(controller) { controller.close(); } }),
    exited: new Promise(resolve => { finish = resolve; }),
  };
  const pending = adb(['shell', 'uiautomator', 'dump'], args => {
    expect(args).toEqual(['adb', 'shell', 'uiautomator', 'dump']);
    return child;
  });
  const fixture = Bun.serve({ hostname: '127.0.0.1', port: 0, fetch: () => new Response('served') });
  const socket = createConnection({ host: '127.0.0.1', port: fixture.port });
  try {
    socket.end('GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n');
    let response = '';
    for await (const chunk of socket) response += chunk;
    expect(response).toContain('served');
    finish(0);
    expect((await pending).toString()).toBe('dump');
  } finally {
    finish(0);
    socket.destroy();
    await fixture.stop(true);
  }
});

const fakeAdbChild = (exitCode, stdout = '', stderr = '') => ({
  stdout: new ReadableStream({ start(controller) { if (stdout) controller.enqueue(stdout); controller.close(); } }),
  stderr: new ReadableStream({ start(controller) { if (stderr) controller.enqueue(stderr); controller.close(); } }),
  exited: Promise.resolve(exitCode),
});

test('async adb does not repeat a failed input command and names it without the typed address', async () => {
  let calls = 0;
  let message = '';
  try {
    await adb(['shell', 'input', 'text', 'http://10.0.2.2:32123/mount/'], () => {
      calls++;
      return fakeAdbChild(13, '', 'device offline\n');
    });
  } catch (error) {
    message = error.message;
  }
  expect(message).toContain('Failed running adb');
  expect(message).toContain('shell input');
  expect(message).toContain('13');
  expect(message).toContain('device offline');
  expect(message).not.toContain('10.0.2.2');
  expect(calls).toBe(1);
});

test('async adb logcat read succeeds on the second read and keeps what the first one showed', async () => {
  let calls = 0;
  const output = await adb(['logcat', '-d'], () => {
    calls++;
    return calls === 1 ? fakeAdbChild(1, 'FATAL EXCEPTION: main\n', 'transient error') : fakeAdbChild(0, 'log line');
  });
  expect(calls).toBe(2);
  expect(output.toString()).toBe('FATAL EXCEPTION: main\nlog line');
  expect(() => checkSmokeLog(output.toString())).toThrow('FATAL EXCEPTION');
});

test('async adb logcat read fails after the third read with the last error', async () => {
  let calls = 0;
  let message = '';
  try {
    await adb(['logcat', '-d'], () => {
      calls++;
      return fakeAdbChild(4, '', 'logcat unavailable');
    });
  } catch (error) {
    message = error.message;
  }
  expect(calls).toBe(3);
  expect(message).toContain('logcat -d');
  expect(message).toContain('4');
  expect(message).toContain('logcat unavailable');
});

test('R8 ignores only crashes attributed to the screen recorder process', () => {
  const recorder = 'F libc: Fatal signal 6 in tid 41 (main), pid 41 (screenrecord)';
  checkSmokeLog(recorder);
  expect(() => checkSmokeLog(recorder + '\nFATAL EXCEPTION: main')).toThrow('FATAL EXCEPTION');
  expect(() => checkSmokeLog('Fatal signal 6 in tid 41 (screenrecord), pid 42 (garcon)')).toThrow('Fatal signal');
  expect(() => checkSmokeLog('Fatal signal 6 in pid 41 (screenrecord-app)')).toThrow('Fatal signal');
});

test('R8 log gate rejects crashes and linkage failures', () => {
  checkSmokeLog('I/Garcon: page loaded\nD/WebView: request finished');
  for (const marker of ['FATAL EXCEPTION', 'NoClassDefFoundError', 'NoSuchMethodError',
    'ClassNotFoundException', 'UnsatisfiedLinkError', 'Fatal signal']) {
    expect(() => checkSmokeLog(`E/AndroidRuntime: ${marker}: synthetic`)).toThrow(marker);
  }
});
test('Android adaptive icons keep one v26 resource with a monochrome layer', () => {
  expect(androidAdaptiveIcon.path).toBe('mipmap-anydpi-v26/ic_launcher.xml');
  expect([...androidAdaptiveIcon.xml.matchAll(/<(background|foreground|monochrome)\b/g)].map(match => match[1]))
    .toEqual(['background', 'foreground', 'monochrome']);
  expect(androidAdaptiveIcon.xml).toContain('<monochrome android:drawable="@mipmap/ic_launcher_monochrome" />');
});

const androidRoot = resolve(root, 'android');

test('standalone Android pins the official Gradle 9.6.1 wrapper and distribution', async () => {
  const wrapper = resolve(androidRoot, 'gradle/wrapper');
  const jar = await readFile(resolve(wrapper, 'gradle-wrapper.jar'));
  expect(createHash('sha256').update(jar).digest('hex')).toBe('497c8c2a7e5031f6aa847f88104aa80a93532ec32ee17bdb8d1d2f67a194a9c7');
  const properties = await readFile(resolve(wrapper, 'gradle-wrapper.properties'), 'utf8');
  expect(properties.match(/^distributionUrl=.*$/gm)).toEqual(['distributionUrl=https\\://services.gradle.org/distributions/gradle-9.6.1-bin.zip']);
  expect(properties.match(/^distributionSha256Sum=.*$/gm)).toEqual(['distributionSha256Sum=9c0f7faeeb306cb14e4279a3e084ca6b596894089a0638e68a07c945a32c9e14']);
});

test('Android core runs without platform URL or Android types and sources are comment-free', async () => {
  const files = new Bun.Glob('**/*.{kt,kts,xml,properties,toml,bat}');
  const core = new Set();
  for (const path of ['gradlew', ...files.scanSync({ cwd: androidRoot })]) {
    const relative = path.replaceAll('\\', '/');
    if (relative.split('/').some(dir => dir === '.gradle' || dir === '.kotlin')) continue;
    if (relative === 'local.properties' || relative.startsWith('app/build/') || relative.startsWith('build/')) continue;
    const source = await readFile(resolve(androidRoot, path), 'utf8');
    expect(source, path).not.toMatch(/tauri/i);
    const code = source.replace(/"(?:\\.|[^"\\])*"/g, '');
    expect(code, path).not.toMatch(/<!--|\/\*|^\s*(?:#(?!\!)|@?rem\s|::)|(?:^|\s)\/\//im);
    if (/\/(policy|store)\/.*\.kt$|\/(?:session\/(?:ConnectionState|AcceptTypes)|chooser\/ChooserModel)\.kt$/.test(relative)) {
      core.add(relative.split('/').at(-2));
      expect(source, path).not.toMatch(/\b(?:android|java\.net)\./);
    }
  }
  expect([...core].sort()).toEqual(['chooser', 'policy', 'session', 'store']);
});

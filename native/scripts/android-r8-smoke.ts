import { recordSmoke } from './smoke-recording.js';
import { mkdirSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { AndroidReleaseError, artifact, buildTool, run, scratch } from './verify-android-release';

const app = 'com.garconcode.garcon';

export async function adb(args: string[], spawn: typeof Bun.spawn = Bun.spawn) {
  const command = args.slice(0, 2).join(' ');
  const attempts = args[0] === 'logcat' && args[1] === '-d' ? 3 : 1;
  let detail = '';
  let read = '';
  for (let attempt = 1; attempt <= attempts; attempt++) {
    try {
      const child = spawn(['adb', ...args], { stdout: 'pipe', stderr: 'pipe' });
      const [output, stderr, exitCode] = await Promise.all([
        new Response(child.stdout).text(),
        new Response(child.stderr).text(),
        child.exited,
      ]);
      read += output;
      if (exitCode === 0) return Buffer.from(read);
      const text = stderr.trim();
      detail = `exit code ${exitCode}${text ? ': ' + text : ''}`;
    } catch (error) {
      detail = error instanceof Error ? error.message : String(error);
    }
    if (attempt < attempts) await Bun.sleep(250);
  }
  throw new AndroidReleaseError(`Failed running adb ${command} (${detail})`);
}

export function checkSmokeLog(log: string) {
  for (const line of log.split('\n')) {
    if (/\bpid \d+ \((?:\/system\/bin\/)?screenrecord\)/.test(line)) continue;
    const failure = line.match(/FATAL EXCEPTION|NoClassDefFoundError|NoSuchMethodError|ClassNotFoundException|UnsatisfiedLinkError|Fatal signal/);
    if (failure) throw new AndroidReleaseError('Android crash or linkage failure in logcat: ' + failure[0]);
  }
}

export type SmokeUiNode = { id: string; enabled: boolean; description: string; x: number; y: number };

export function smokeUiNodes(xml: string): SmokeUiNode[] {
  const nodes = [];
  for (const source of xml.match(/<node\b[^>]*>/g) ?? []) {
    const attribute = (name: string) => source.match(new RegExp('\\b' + name + '="([^"]*)"'))?.[1] ?? '';
    const id = attribute('resource-id');
    const bounds = attribute('bounds').match(/^\[(\d+),(\d+)\]\[(\d+),(\d+)\]$/);
    if (!bounds) continue;
    const [left, top, right, bottom] = bounds.slice(1).map(Number);
    nodes.push({ id, enabled: attribute('enabled') === 'true', description: attribute('content-desc'),
      x: Math.round((left + right) / 2), y: Math.round((top + bottom) / 2) });
  }
  return nodes;
}

async function smoke() {
  process.umask(0o077);
  if (!/^emulator-\d+$/.test(run(['adb', 'get-serialno']).toString().trim())) {
    throw new AndroidReleaseError('Select a disposable Android emulator');
  }
  process.chdir(resolve(import.meta.dir, '..'));
  await scratch(async dir => {
    const signed = join(dir, 'smoke.apk');
    let installed = false;
    let lastUi = '';
    let fixture: ReturnType<typeof Bun.serve> | undefined;
    try {
      console.log('R8 smoke: sign and install');
      try { run(['adb', 'uninstall', app]); } catch {}
      const keystore = join(dir, 'smoke.p12');
      run(['keytool', '-genkeypair', '-keystore', keystore, '-storepass', 'throwaway', '-alias', 'smoke',
        '-keyalg', 'RSA', '-dname', 'CN=smoke', '-validity', '2']);
      run([buildTool('apksigner'), 'sign', '--ks', keystore, '--ks-pass', 'pass:throwaway', '--out', signed, artifact('apk')]);
      run(['adb', 'install', signed]);
      installed = true;
      fixture = Bun.serve({
        hostname: '127.0.0.1', port: 0,
        fetch(request) {
          if (request.method === 'GET' && new URL(request.url).pathname === '/mount/') {
            return new Response(`<link rel="icon" href="data:,"><script>
              window.addEventListener('load', () => {
                if (window.garconAppearance?.postMessage) {
                  setTimeout(() => window.__GARCON_NATIVE__.requestServerChooser(), 750);
                }
              });
            </script>`, { headers: { 'Content-Type': 'text/html' } });
          }
          return new Response(null, { status: 204 });
        },
      });
      const url = `http://10.0.2.2:${fixture.port}/mount/`;
      const dump = async () => {
        await adb(['shell', 'uiautomator', 'dump', '/sdcard/r8-ui.xml']);
        const xml = (await adb(['shell', 'cat', '/sdcard/r8-ui.xml'])).toString();
        if (xml.includes('<hierarchy')) lastUi = xml;
        return smokeUiNodes(lastUi);
      };
      const ready = async (stage: string, predicate: (nodes: SmokeUiNode[]) => boolean) => {
        lastUi = '';
        for (let attempt = 0; attempt < 15; attempt++) {
          try {
            if (/Update Android System WebView|WebView stopped unexpectedly/.test(lastUi)) break;
            const current = await dump();
            if (predicate(current)) return current;
          } catch {}
          await Bun.sleep(1000);
        }
        throw new AndroidReleaseError('R8 smoke readiness failed during ' + stage);
      };
      await recordSmoke('android', async () => {
        console.log('R8 smoke: launch');
        await adb(['logcat', '-c']);
        await adb(['shell', 'am', 'start', '-W', '-n', app + '/.MainActivity']);
        const nodes = await ready('initial', current => {
          const address = current.find(node => node.id === 'address');
          const connect = current.find(node => node.id === 'connect');
          return Boolean(address?.enabled && connect?.enabled && !current.some(node => node.id.startsWith('row:')));
        });
        console.log('R8 smoke: connect and return');
        const address = nodes.find(node => node.id === 'address')!;
        await adb(['shell', 'input', 'tap', String(address.x), String(address.y)]);
        await adb(['shell', 'input', 'text', url]);
        await adb(['shell', 'input', 'keyevent', 'KEYCODE_ENTER']);
        await ready('returned', current => current.some(node => node.id === 'back')
          && current.some(node => node.id === 'row:' + url)
          && current.some(node => node.description === 'Current server'));
        checkSmokeLog((await adb(['logcat', '-d'])).toString());
        console.log('R8 smoke: passed');
      });
    } catch (error) {
      const reports = 'android/app/build/reports';
      mkdirSync(reports, { recursive: true });
      try { writeFileSync(join(reports, 'r8-logcat.txt'), await adb(['logcat', '-d'])); } catch {}
      if (lastUi) writeFileSync(join(reports, 'r8-ui.xml'), lastUi);
      throw error;
    } finally {
      try { await fixture?.stop(true); } catch {}
      try { run(['adb', 'shell', 'rm', '-f', '/sdcard/r8-ui.xml']); } catch {}
      if (installed) try { run(['adb', 'uninstall', app]); } catch {}
    }
  });
}

if (import.meta.main) {
  try { await smoke(); } catch (error) {
    console.error(error instanceof Error ? error.message : 'R8 smoke failed');
    process.exitCode = 1;
  }
}

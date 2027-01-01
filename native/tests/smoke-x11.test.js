import { expect, test } from 'bun:test';
import { copyFile, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const displayRefused = 'Failed to open the display from the DISPLAY environment variable.';

async function runSmoke(mode, { startupMs = 10_000 } = {}) {
  const root = await mkdtemp(join(tmpdir(), 'smoke-x11-'));
  const trace = join(root, 'trace');
  try {
    await copyFile(new URL('../scripts/smoke-x11.js', import.meta.url), join(root, 'smoke-x11.js'));
    await copyFile(new URL('../scripts/smoke-recording.js', import.meta.url), join(root, 'smoke-recording.js'));
    await writeFile(trace, '');
    await writeFile(join(root, 'smoke.js'), 'console.log("smoke ran");');
    const xdotool = `#!/bin/sh
case "$1" in
  getmouselocation)
    if [ "$MODE" = 'no display' ]; then
      echo 'display refused' >> "$TRACE"
      exit 1
    fi
    if ! grep -qx 'display refused' "$TRACE"; then
      echo 'display refused' >> "$TRACE"
      exit 1
    fi
    echo 'display ready' >> "$TRACE"
    ;;
  get_desktop)
    if [ "$MODE" = 'existing manager' ] && grep -qx 'display ready' "$TRACE"; then
      exit 0
    fi
    grep -qx 'manager ready' "$TRACE"
    ;;
  *) exit 2 ;;
esac
`;
    const openbox = `#!/bin/sh
if ! grep -qx 'display ready' "$TRACE"; then
  echo 'manager started too early' >> "$TRACE"
  exit 1
fi
if [ "$MODE" = 'refuse always' ] ||
   { [ "$MODE" = 'refuse once' ] && ! grep -qx 'manager refused' "$TRACE"; }; then
  echo 'manager refused' >> "$TRACE"
  echo '${displayRefused}' >&2
  exit 1
fi
if [ "$MODE" = 'fatal' ]; then
  echo 'manager failed' >> "$TRACE"
  echo 'Other manager startup failure' >&2
  exit 1
fi
if [ "$MODE" = 'signalled' ]; then
  echo 'manager signalled' >> "$TRACE"
  ulimit -c 0
  kill -ABRT $$
fi
echo 'manager ready' >> "$TRACE"
exec cat "$HOLD"
`;
    await writeFile(join(root, 'xdotool'), xdotool, { mode: 0o755 });
    await writeFile(join(root, 'openbox'), openbox, { mode: 0o755 });
    const hold = join(root, 'hold');
    expect(Bun.spawnSync(['mkfifo', hold]).exitCode).toBe(0);
    const preload = join(root, 'deadline.js');
    await writeFile(preload, `
      const timeout = AbortSignal.timeout;
      AbortSignal.timeout = milliseconds => timeout(milliseconds === 10_000 ? ${startupMs} : milliseconds);
    `);
    const child = Bun.spawn([process.execPath, '--preload', preload, join(root, 'smoke-x11.js')], {
      env: { ...process.env, PATH: `${root}:${process.env.PATH}`, DISPLAY: ':fixture', GARCON_NATIVE_RECORD_DIR: '', TRACE: trace, HOLD: hold, MODE: mode },
      stdout: 'pipe', stderr: 'pipe', signal: AbortSignal.timeout(15_000),
    });
    const [status, stdout, stderr] = await Promise.all([
      child.exited,
      new Response(child.stdout).text(),
      new Response(child.stderr).text(),
    ]);
    return { status, stdout, stderr, events: (await readFile(trace, 'utf8')).trim().split('\n') };
  } finally {
    await rm(root, { recursive: true, force: true });
  }
}

test.skipIf(process.platform !== 'linux')('waits for the display before starting Openbox', async () => {
  const result = await runSmoke('ready');
  expect(result.status, result.stderr).toBe(0);
  expect(result.stdout).toContain('smoke ran');
  expect(result.events).toEqual(['display refused', 'display ready', 'manager ready']);
});

test.skipIf(process.platform !== 'linux')('rechecks the display and retries Openbox on display refusal', async () => {
  const result = await runSmoke('refuse once');
  expect(result.status, result.stderr).toBe(0);
  expect(result.stdout).toContain('smoke ran');
  expect(result.events).toEqual(['display refused', 'display ready', 'manager refused', 'display ready', 'manager ready']);
});

test.skipIf(process.platform !== 'linux')('does not retry Openbox more than once', async () => {
  const result = await runSmoke('refuse always');
  expect(result.status).toBe(1);
  expect(result.stderr).toContain(displayRefused);
  expect(result.events).toEqual(['display refused', 'display ready', 'manager refused', 'display ready', 'manager refused']);
});

test.skipIf(process.platform !== 'linux')('does not retry an unrelated Openbox failure', async () => {
  const result = await runSmoke('fatal');
  expect(result.status).toBe(1);
  expect(result.stderr).toContain('Other manager startup failure');
  expect(result.events).toEqual(['display refused', 'display ready', 'manager failed']);
});

test.skipIf(process.platform !== 'linux')('reports a signalled Openbox as an exit, not a timeout', async () => {
  const result = await runSmoke('signalled');
  expect(result.status).toBe(1);
  expect(result.stderr).toContain('Openbox exited before becoming ready (SIGABRT)');
  expect(result.stderr).not.toContain('Openbox did not become ready');
  expect(result.events).toEqual(['display refused', 'display ready', 'manager signalled']);
});

test.skipIf(process.platform !== 'linux')('paces probes for a display that never becomes ready', async () => {
  const result = await runSmoke('no display', { startupMs: 350 });
  expect(result.status).toBe(1);
  expect(result.stderr).toContain('The smoke display did not accept an X connection');
  expect(result.events.every(event => event === 'display refused')).toBe(true);
  expect(result.events.length).toBeLessThanOrEqual(8);
});

test.skipIf(process.platform !== 'linux')('does not launch Openbox if the ready display already has a manager', async () => {
  const result = await runSmoke('existing manager');
  expect(result.status).toBe(1);
  expect(result.stderr).toContain('The smoke display must not already have a window manager');
  expect(result.events).toEqual(['display refused', 'display ready']);
});

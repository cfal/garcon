import { expect, test } from 'bun:test';
import { copyFile, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const displayRefused = 'Failed to open the display from the DISPLAY environment variable.';

async function runSmoke(mode) {
  const root = await mkdtemp(join(tmpdir(), 'smoke-x11-'));
  const trace = join(root, 'trace');
  try {
    await copyFile(new URL('../scripts/smoke-x11.js', import.meta.url), join(root, 'smoke-x11.js'));
    await writeFile(trace, '');
    await writeFile(join(root, 'smoke.js'), 'console.log("smoke ran");');
    const xdotool = `#!/bin/sh
case "$1" in
  getmouselocation)
    if ! grep -qx 'display refused' "$TRACE"; then
      echo 'display refused' >> "$TRACE"
      exit 1
    fi
    echo 'display ready' >> "$TRACE"
    ;;
  get_desktop)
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
echo 'manager ready' >> "$TRACE"
exec cat "$HOLD"
`;
    await writeFile(join(root, 'xdotool'), xdotool, { mode: 0o755 });
    await writeFile(join(root, 'openbox'), openbox, { mode: 0o755 });
    const hold = join(root, 'hold');
    expect(Bun.spawnSync(['mkfifo', hold]).exitCode).toBe(0);
    const child = Bun.spawn([process.execPath, join(root, 'smoke-x11.js')], {
      env: { ...process.env, PATH: `${root}:${process.env.PATH}`, DISPLAY: ':fixture', TRACE: trace, HOLD: hold, MODE: mode },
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

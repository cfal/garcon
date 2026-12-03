import assert from 'node:assert/strict';
import { setTimeout as delay } from 'node:timers/promises';

assert.ok(process.env.DISPLAY, 'Run inside a dedicated X server with xvfb-run -a');
const startup = AbortSignal.timeout(10_000);
const probeIntervalMs = 50;

async function probe(command, signal = startup) {
  if (signal.aborted) return false;
  const child = Bun.spawn(['xdotool', command], {
    stdout: 'ignore', stderr: 'ignore', signal,
  });
  return await child.exited === 0;
}

async function waitForDisplay() {
  // A pointer query uses the authenticated X connection without needing a window manager.
  while (!await probe('getmouselocation')) {
    assert.ok(!startup.aborted, 'The smoke display did not accept an X connection');
    await nextProbe(startup);
  }
}

async function nextProbe(signal) {
  try {
    await delay(probeIntervalMs, undefined, { signal });
  } catch (error) {
    if (error.code !== 'ABORT_ERR') throw error;
  }
}

async function runSmoke() {
  for (let attempt = 0; ; attempt++) {
    await waitForDisplay();
    assert.ok(!await probe('get_desktop'), 'The smoke display must not already have a window manager');
    assert.ok(!startup.aborted, 'The smoke display did not become ready');

    const manager = Bun.spawn(['openbox', '--sm-disable'], { stdout: 'inherit', stderr: 'pipe' });
    const diagnostics = new Response(manager.stderr).text();
    const exited = new AbortController();
    void manager.exited.then(() => exited.abort());
    const probing = AbortSignal.any([startup, exited.signal]);
    try {
      while (!await probe('get_desktop', probing)) {
        if (exited.signal.aborted) break;
        assert.ok(!startup.aborted, 'Openbox did not become ready');
        await nextProbe(probing);
      }
      if (exited.signal.aborted) {
        const error = await diagnostics;
        // Xvfb can reset after the last probe disconnects.
        if (attempt === 0 && !startup.aborted && manager.exitCode === 1
            && error.includes('Failed to open the display from the DISPLAY environment variable.')) {
          continue;
        }
        assert.fail(`Openbox exited before becoming ready (${manager.signalCode ?? `status ${manager.exitCode}`})`);
      }
      const smoke = Bun.spawn(['bun', `${import.meta.dir}/smoke.js`], { stdout: 'inherit', stderr: 'inherit' });
      return await smoke.exited;
    } finally {
      if (!exited.signal.aborted) manager.kill();
      await manager.exited;
      process.stderr.write(await diagnostics);
    }
  }
}

process.exitCode = await runSmoke();

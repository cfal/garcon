import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { rm } from 'node:fs/promises';
import { resolve } from 'node:path';
import { chooseSimulator } from './ios-app.js';

export const artifacts = resolve(import.meta.dir, '../artifacts');

const log = [];

const simctlTimeout = 15 * 60_000;

export async function simctl(...args) {
  return simctlWithTimeout(simctlTimeout, ...args);
}

export async function simctlWithTimeout(timeout, ...args) {
  const child = Bun.spawn(['xcrun', 'simctl', ...args], { stdout: 'pipe', stderr: 'pipe', timeout, killSignal: 'SIGKILL' });
  const output = new Response(child.stdout).text();
  const errors = new Response(child.stderr).text();
  const code = await child.exited;
  const text = await output;
  const stderr = (await errors).trim();
  const timedOut = child.exitCode === null && child.signalCode === 'SIGKILL';
  log.push(timedOut ? `simctl ${args[0]} timed out after ${timeout}ms` : `simctl ${args[0]} exited ${code} ${stderr}`.trim());
  if (timedOut) throw new Error(`simctl ${args[0]} timed out after ${timeout}ms${stderr ? ': ' + stderr : ''}`);
  if (code !== 0) throw new Error(`simctl ${args[0]} failed (${code}): ${stderr}`);
  return text.trim();
}

export async function run(cwd, ...cmd) {
  const child = Bun.spawn(cmd, { cwd, stdout: 'inherit', stderr: 'inherit' });
  assert.equal(await child.exited, 0, cmd.join(' '));
}

async function warmUpWebKit(device, timeout = 240_000) {
  const started = Date.now();
  let loaded = false;
  const server = Bun.serve({
    hostname: '127.0.0.1', port: 0,
    fetch(request) {
      if (new URL(request.url).pathname === '/loaded') loaded = true;
      return new Response('<script>fetch("/loaded")</script>', { headers: { 'Content-Type': 'text/html' } });
    },
  });
  try {
    const deadline = started + timeout;
    while (!loaded) {
      assert.ok(Date.now() < deadline, 'Simulator WebKit did not load a page');
      await simctlWithTimeout(Math.max(1, deadline - Date.now()), 'openurl', device, `http://127.0.0.1:${server.port}/`).catch(() => {});
      for (let tick = 0; tick < 60 && !loaded && Date.now() < deadline; tick++) {
        await Bun.sleep(Math.min(1000, Math.max(0, deadline - Date.now())));
      }
    }
    await simctl('terminate', device, 'com.apple.mobilesafari').catch(() => {});
  } finally {
    log.push(`WebKit warm-up took ${Date.now() - started}ms`);
    server.stop(true);
  }
}

export async function withSimulator(catalog, family, label, exercise, warmUpTimeout = 240_000, cleanupTimeout = 60_000) {
  const { runtime, deviceType } = chooseSimulator(catalog, family);
  const device = await simctl('create', label, deviceType, runtime);
  try {
    await simctl('boot', device);
    await simctl('bootstatus', device, '-b');
    await warmUpWebKit(device, warmUpTimeout);
    await exercise(device);
  } catch (error) {
    await simctlWithTimeout(cleanupTimeout, 'io', device, 'screenshot', resolve(artifacts, `${label}-failure.png`)).catch(() => {});
    throw error;
  } finally {
    await simctlWithTimeout(cleanupTimeout, 'shutdown', device).catch(() => {});
    await simctlWithTimeout(cleanupTimeout, 'delete', device).catch(() => {});
    await Bun.write(resolve(artifacts, `${label}.log`), log.splice(0).join('\n')).catch(() => {});
  }
}

export async function runUITest(cwd, device, test, result) {
  await rm(result, { recursive: true, force: true });
  await run(cwd, 'xcodebuild', 'test', '-project', 'Launcher.xcodeproj', '-scheme', 'Harness',
    '-destination', `platform=iOS Simulator,id=${device}`, '-parallel-testing-enabled', 'NO',
    `-only-testing:LauncherTests/${test}`, '-resultBundlePath', result);
  const summary = JSON.parse(execFileSync('xcrun',
    ['xcresulttool', 'get', 'test-results', 'summary', '--path', result], { encoding: 'utf8' }));
  assert.ok(summary.passedTests > 0, `${test} did not pass any tests`);
}

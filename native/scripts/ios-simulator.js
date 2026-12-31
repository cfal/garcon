import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { rm } from 'node:fs/promises';
import { resolve } from 'node:path';
import { chooseSimulator } from './ios-app.js';

export const artifacts = resolve(import.meta.dir, '../artifacts');

const simctlTimeout = 15 * 60_000;
const cleanupTimeout = 60_000;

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
  const result = `simctl ${args[0]} ${timedOut ? `killed by SIGKILL (limit ${timeout}ms)` : `exited ${code}`} ${stderr}`.trim();
  console.log(result);
  if (timedOut) throw new Error(result);
  if (code !== 0) throw new Error(result);
  return text.trim();
}

export async function run(cwd, ...cmd) {
  const child = Bun.spawn(cmd, { cwd, stdout: 'inherit', stderr: 'inherit' });
  assert.equal(await child.exited, 0, cmd.join(' '));
}

async function warmUpWebKit(device) {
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
    await simctl('openurl', device, `http://127.0.0.1:${server.port}/`);
    for (let second = 0; second < 240 && !loaded; second++) await Bun.sleep(1000);
    await simctl('terminate', device, 'com.apple.mobilesafari').catch(() => {});
    assert.ok(loaded, 'Simulator WebKit did not load a page');
  } finally {
    console.log(`WebKit warm-up took ${Date.now() - started}ms`);
    server.stop(true);
  }
}

export async function withSimulator(catalog, family, label, exercise) {
  const { runtime, deviceType } = chooseSimulator(catalog, family);
  const device = await simctl('create', label, deviceType, runtime);
  try {
    await simctl('boot', device);
    await simctl('bootstatus', device, '-b');
    await warmUpWebKit(device);
    await exercise(device);
  } catch (error) {
    await simctlWithTimeout(cleanupTimeout, 'io', device, 'screenshot', resolve(artifacts, `${label}-failure.png`)).catch(() => {});
    throw error;
  } finally {
    await simctlWithTimeout(cleanupTimeout, 'shutdown', device).catch(() => {});
    await simctlWithTimeout(cleanupTimeout, 'delete', device).catch(() => {});
  }
}

export function requirePassedTests(result, test) {
  const summary = JSON.parse(execFileSync('xcrun',
    ['xcresulttool', 'get', 'test-results', 'summary', '--path', result], { encoding: 'utf8' }));
  assert.ok(Number.isFinite(summary.passedTests) && summary.passedTests > 0, `${test} did not pass any tests`);
}

export async function runUITest(cwd, device, test, result, environment = {}) {
  await rm(result, { recursive: true, force: true });
  const variables = Object.entries(environment).map(([name, value]) => `TEST_RUNNER_${name}=${value}`);
  await run(cwd, 'xcodebuild', 'test', '-project', 'Launcher.xcodeproj', '-scheme', 'Harness',
    '-destination', `platform=iOS Simulator,id=${device}`, '-parallel-testing-enabled', 'NO',
    `-only-testing:LauncherTests/${test}`, '-resultBundlePath', result, ...variables);
  requirePassedTests(result, test);
}

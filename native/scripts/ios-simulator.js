import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdir, rm } from 'node:fs/promises';
import { resolve } from 'node:path';
import { chooseSimulator } from './ios-app.js';

export const artifacts = resolve(process.env.GARCON_IOS_ARTIFACTS ?? resolve(import.meta.dir, '../artifacts'));

const simctlTimeout = 15 * 60_000;
const cleanupTimeout = 60_000;

function remaining(deadline) {
  return Math.max(1, deadline - Date.now());
}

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
  if (timedOut || code !== 0) throw new Error(result);
  return text.trim();
}

export async function run(cwd, ...cmd) {
  const child = Bun.spawn(cmd, { cwd, stdout: 'inherit', stderr: 'inherit' });
  assert.equal(await child.exited, 0, cmd.join(' '));
}

async function warmUpWebKit(device) {
  const started = Date.now();
  let loaded = false;
  let markLoaded;
  const loadedPromise = new Promise(resolve => { markLoaded = resolve; });
  const server = Bun.serve({
    hostname: '127.0.0.1', port: 0,
    fetch(request) {
      if (new URL(request.url).pathname === '/loaded') {
        loaded = true;
        markLoaded();
      }
      return new Response('<script>fetch("/loaded")</script>', { headers: { 'Content-Type': 'text/html' } });
    },
  });
  const deadline = started + 480_000;
  const running = new Map();
  const stopAll = async () => {
    for (const [child, done] of [...running]) {
      try { child.kill('SIGKILL'); } catch {}
      await done;
    }
  };
  try {
    let openError;
    let nextOpen = started;
    while (!loaded && Date.now() < deadline) {
      if (Date.now() >= nextOpen) {
        const timeout = Math.min(180_000, remaining(deadline));
        const child = Bun.spawn(['xcrun', 'simctl', 'openurl', device, `http://127.0.0.1:${server.port}/`], {
          stdout: 'pipe', stderr: 'pipe', timeout, killSignal: 'SIGKILL',
        });
        const errors = new Response(child.stderr).text().catch(() => '');
        const output = new Response(child.stdout).text().catch(() => '');
        const done = Promise.all([child.exited, output, errors]).then(([code, , stderr]) => {
          running.delete(child);
          const timedOut = child.exitCode === null && child.signalCode === 'SIGKILL';
          const message = `simctl openurl ${timedOut ? `killed by SIGKILL (limit ${timeout}ms)` : `exited ${code}`} ${stderr}`.trim();
          return { failed: timedOut || code !== 0, message, stderr };
        });
        running.set(child, done);
        const result = await Promise.race([done, loadedPromise.then(() => null)]);
        if (result) {
          if (result.failed) {
            if (result.stderr || !openError) openError = new Error(result.message);
          } else {
            openError = undefined;
          }
          nextOpen = Date.now() + 60_000;
        }
      }
      if (!loaded && Date.now() < deadline && Date.now() < nextOpen) {
        await Promise.race([loadedPromise, Bun.sleep(Math.min(1000, nextOpen - Date.now(), deadline - Date.now()))]);
      }
    }
    assert.ok(loaded, `Simulator WebKit did not load a page${openError ? `: ${openError.message}` : ''}`);
  } finally {
    await stopAll();
    await simctlWithTimeout(cleanupTimeout, 'terminate', device, 'com.apple.mobilesafari').catch(() => {});
    console.log(`WebKit warm-up took ${Date.now() - started}ms`);
    server.stop(true);
  }
}

async function retire(device) {
  await simctlWithTimeout(cleanupTimeout, 'shutdown', device).catch(() => {});
  await simctlWithTimeout(cleanupTimeout, 'delete', device).catch(() => {});
}

export async function withSimulator(family, label, exercise) {
  await mkdir(artifacts, { recursive: true });
  const catalog = JSON.parse(await simctl('list', '--json'));
  const { runtime, deviceType } = chooseSimulator(catalog, family);
  let device = await simctl('create', label, deviceType, runtime);
  try {
    try {
      await simctl('boot', device);
    } catch (firstError) {
      await retire(device);
      device = null;
      try {
        device = await simctl('create', label, deviceType, runtime);
        await simctl('boot', device);
      } catch (secondError) {
        throw new Error(`${firstError.message}; ${secondError.message}`);
      }
    }
    await simctl('bootstatus', device, '-b');
    await warmUpWebKit(device);
    await exercise(device);
  } catch (error) {
    if (device) {
      await simctlWithTimeout(cleanupTimeout, 'io', device, 'screenshot', resolve(artifacts, `${label}-failure.png`)).catch(() => {});
    }
    throw error;
  } finally {
    if (device) await retire(device);
  }
}

export async function runSwiftTests(device, family) {
  const result = resolve(artifacts, `ios-swift-${family}.xcresult`);
  await rm(result, { recursive: true, force: true });
  const root = resolve(import.meta.dir, '..');
  await run(root, 'xcodebuild', 'test', '-project', 'ios/Garcon.xcodeproj', '-scheme', 'Garcon',
    '-configuration', 'debug', '-derivedDataPath', 'ios/build/Tests',
    '-destination', `platform=iOS Simulator,id=${device}`, '-resultBundlePath', result, 'CODE_SIGNING_ALLOWED=NO');
  requirePassedTests(result, `GarconTests ${family}`);
}

export async function withSimulators(exercise) {
  const failures = [];
  for (const family of ['iPhone', 'iPad']) {
    try {
      await withSimulator(family, `ios-${family}`, device => exercise(device, family));
    } catch (error) {
      failures.push(error);
      console.error(`${family}: ${error}`);
    }
  }
  if (failures.length > 0) throw new AggregateError(failures, 'iOS simulator checks failed');
}

export function requirePassedTests(result, test) {
  const summary = JSON.parse(execFileSync('xcrun',
    ['xcresulttool', 'get', 'test-results', 'summary', '--path', result], { encoding: 'utf8' }));
  assert.ok(Number.isFinite(summary.passedTests) && summary.passedTests > 0, `${test} did not pass any tests`);
}

export async function runUITest(cwd, device, test, result, environment = {}) {
  await rm(result, { recursive: true, force: true });
  const variables = Object.fromEntries(Object.entries(environment).map(([name, value]) => [`TEST_RUNNER_${name}`, value]));
  const child = Bun.spawn(['xcodebuild', 'test', '-project', 'Launcher.xcodeproj', '-scheme', 'Harness',
    '-destination', `platform=iOS Simulator,id=${device}`, '-parallel-testing-enabled', 'NO',
    `-only-testing:LauncherTests/${test}`, '-resultBundlePath', result], {
    cwd,
    env: { ...process.env, ...variables },
    stdout: 'inherit',
    stderr: 'inherit',
  });
  assert.equal(await child.exited, 0, `xcodebuild ${test}`);
  requirePassedTests(result, test);
}

if (import.meta.main) {
  await withSimulators(runSwiftTests);
}

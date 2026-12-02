import { describe, expect, test } from 'bun:test';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import {
  classifyStrays,
  configDirMarker,
  failingStrays,
  findFixtureStrays,
  linuxUptimeTicks,
  reapFixtureStrays,
  recordStrays,
  strayLine,
  type FixtureStray,
  type StrayAttribution,
} from '../../support/fixture-strays.js';

const linux = process.platform === 'linux';

function marked(configDir: string, command: string[]): Bun.Subprocess {
  return Bun.spawn(command, {
    env: { PATH: '/usr/bin:/bin', GARCON_CONFIG_DIR: configDir },
    stdin: 'ignore',
    stdout: 'ignore',
    stderr: 'ignore',
  });
}

describe.skipIf(!linux)('fixture stray reaping', () => {
  test('finds only processes that carry the exact marker', async () => {
    const configDir = `/tmp/garcon-stray-${crypto.randomUUID()}`;
    const child = marked(configDir, ['sleep', '30']);
    const neighbour = marked(`${configDir}-other`, ['sleep', '30']);
    try {
      const strays = findFixtureStrays([configDirMarker(configDir)]);
      expect(strays.map(({ pid }) => pid)).toEqual([child.pid]);
      expect(strays[0]!.command).toBe('sleep 30');
      expect(strays[0]!.startTimeTicks).toBeLessThanOrEqual(linuxUptimeTicks()!);
    } finally {
      child.kill('SIGKILL');
      neighbour.kill('SIGKILL');
      await Promise.all([child.exited, neighbour.exited]);
    }
  });

  test('kills a marked process that outlives the grace period and reports it', async () => {
    const configDir = `/tmp/garcon-stray-${crypto.randomUUID()}`;
    const child = marked(configDir, ['sleep', '30']);
    const strays = await reapFixtureStrays([configDirMarker(configDir)], 100);
    expect(strays.map(({ pid, command }) => [pid, command])).toEqual([[child.pid, 'sleep 30']]);
    expect(await child.exited).not.toBe(0);
    expect(child.signalCode).toBe('SIGKILL');
    expect(findFixtureStrays([configDirMarker(configDir)])).toEqual([]);
  });

  test('leaves a marked process that exits within the grace period unreported', async () => {
    const configDir = `/tmp/garcon-stray-${crypto.randomUUID()}`;
    const child = marked(configDir, ['sleep', '0.2']);
    expect(await reapFixtureStrays([configDirMarker(configDir)], 5_000)).toEqual([]);
    expect(await child.exited).toBe(0);
  });
});

describe('fixture stray classification', () => {
  const controllerMarker = configDirMarker('/fixture/config');
  const workerMarker = configDirMarker('/fixture/worker-config');
  const stray = (marker: string, startTimeTicks = 500): FixtureStray => ({
    pid: 4242, startTimeTicks, command: 'opencode serve', marker,
  });
  const attribution = (overrides: Partial<StrayAttribution>): StrayAttribution => ({
    controllerMarker,
    workerMarker,
    inProcess: false,
    controllerRust: false,
    workerRust: false,
    crashBoundaryTicks: null,
    ...overrides,
  });

  test('attributes a stray to the side whose marker it carries', () => {
    const [controller, worker] = classifyStrays(
      [stray(controllerMarker), stray(workerMarker)],
      attribution({ workerRust: true }),
    );
    expect([controller!.side, controller!.rust]).toEqual(['controller', false]);
    expect([worker!.side, worker!.rust]).toEqual(['worker', true]);
  });

  test('counts a shared marker as Rust only when every side that exports it runs Rust', () => {
    const shared = { controllerMarker, workerMarker: controllerMarker };
    const sides = (overrides: Partial<StrayAttribution>) => classifyStrays(
      [stray(controllerMarker)], attribution({ ...shared, ...overrides }),
    ).map(({ side, rust }) => [side, rust]);
    expect(sides({ controllerRust: true })).toEqual([['shared', false]]);
    expect(sides({ controllerRust: true, workerRust: true })).toEqual([['shared', true]]);
    expect(sides({ inProcess: true, controllerRust: true })).toEqual([['controller', true]]);
    expect(sides({ inProcess: true, workerRust: true })).toEqual([['controller', false]]);
  });

  test('marks strays that started no later than the latest crash', () => {
    const classified = classifyStrays(
      [stray(workerMarker, 499), stray(workerMarker, 500), stray(workerMarker, 501)],
      attribution({ workerRust: true, crashBoundaryTicks: 500 }),
    );
    expect(classified.map(({ beforeCrash }) => beforeCrash)).toEqual([true, true, false]);
    expect(classifyStrays([stray(workerMarker)], attribution({})).map(({ beforeCrash }) => beforeCrash))
      .toEqual([false]);
  });

  test('fails only Rust-side strays after the crash boundary, and only when opted in', () => {
    const classified = classifyStrays(
      [stray(controllerMarker, 600), stray(workerMarker, 400), stray(workerMarker, 600)],
      attribution({ workerRust: true, crashBoundaryTicks: 500 }),
    );
    expect(failingStrays(classified, false)).toEqual([]);
    expect(failingStrays(classified, true).map(({ marker, startTimeTicks }) => [marker, startTimeTicks]))
      .toEqual([[workerMarker, 600]]);
  });

  test('describes a stray on one line and records it under the trace directory', async () => {
    const [classified] = classifyStrays(
      [stray(workerMarker, 400)],
      attribution({ workerRust: true, crashBoundaryTicks: 500 }),
    );
    const line = strayLine(classified!);
    expect(line).toBe('pid=4242 side=worker stack=rust before-crash command=opencode serve');
    const traceDir = await mkdtemp(join(tmpdir(), 'garcon-stray-trace-'));
    try {
      await recordStrays([line], traceDir);
      await recordStrays([line], traceDir);
      expect(await readFile(join(traceDir, 'diagnostics', 'strays.log'), 'utf8')).toBe(`${line}\n${line}\n`);
      await recordStrays([line], undefined);
    } finally {
      await rm(traceDir, { recursive: true, force: true });
    }
  });

  test('appends to the runner stray log when it names one, and writes nothing without strays', async () => {
    const directory = await mkdtemp(join(tmpdir(), 'garcon-stray-log-'));
    const strayLog = join(directory, 'suite.xml.strays');
    try {
      await recordStrays([], directory, strayLog);
      expect(await Bun.file(strayLog).exists()).toBe(false);
      expect(await Bun.file(join(directory, 'diagnostics', 'strays.log')).exists()).toBe(false);
      await recordStrays(['pid=1 side=controller stack=rust command=a'], undefined, strayLog);
      await recordStrays(['pid=2 side=worker stack=original command=b'], undefined, strayLog);
      expect(await readFile(strayLog, 'utf8')).toBe(
        'pid=1 side=controller stack=rust command=a\npid=2 side=worker stack=original command=b\n',
      );
    } finally {
      await rm(directory, { recursive: true, force: true });
    }
  });
});

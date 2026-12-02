import { describe, expect, test } from 'bun:test';
import {
  configDirMarker,
  findFixtureStrays,
  linuxUptimeTicks,
  reapFixtureStrays,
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

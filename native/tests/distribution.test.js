import { expect, test } from 'bun:test';
import { createHash } from 'node:crypto';
import { mkdir, mkdtemp, rm, symlink, writeFile } from 'node:fs/promises';
import { homedir } from 'node:os';
import { resolve } from 'node:path';
import { checkContainer, inspectArtifact, releaseBlockers, targets } from '../scripts/distribution.js';

const root = resolve(import.meta.dir, '..');

async function temporary(run) {
  const parent = process.env.TMPDIR ?? resolve(homedir(), 'tmp');
  await mkdir(parent, { recursive: true });
  const path = await mkdtemp(resolve(parent, 'native-gate-'));
  try { await run(path); } finally { await rm(path, { recursive: true, force: true }); }
}

test('every preview target remains explicitly blocked for end-user distribution', () => {
  for (const target of Object.keys(targets)) expect(releaseBlockers(target).length).toBeGreaterThan(1);
  expect(targets['ios-simulator'].runtime).toContain('Swift XCTest');
  expect(targets.android).toBeUndefined();
  expect(() => releaseBlockers('android')).toThrow('Unknown distribution target');
  expect(() => releaseBlockers('__proto__')).toThrow('Unknown distribution target');
  const result = Bun.spawnSync(['bun', 'scripts/distribution.js', 'release', 'android'], { cwd: root });
  expect(result.exitCode).not.toBe(0);
  expect(result.stderr.toString()).toContain('Unknown distribution target: android');
});

test('artifact preflight rejects empty, disguised, and symlinked artifacts and records exact SHA-256', async () => {
  await temporary(async directory => {
    const path = resolve(directory, 'synthetic.deb');
    await writeFile(path, '');
    await expect(inspectArtifact(path, 'deb')).rejects.toThrow('nonempty regular artifact');
    await writeFile(path, Buffer.alloc(1024));
    await expect(inspectArtifact(path, 'deb')).rejects.toThrow('Invalid deb container');
    const bytes = Buffer.alloc(1024);
    bytes.write('!<arch>\n');
    await writeFile(path, bytes);
    expect(await inspectArtifact(path, 'deb')).toEqual({ file: 'synthetic.deb', bytes: 1024, format: 'deb', sha256: createHash('sha256').update(bytes).digest('hex') });
    await expect(inspectArtifact(directory, 'deb')).rejects.toThrow('nonempty regular artifact');
    if (process.platform !== 'win32') {
      const link = resolve(directory, 'link.deb');
      await symlink(path, link);
      await expect(inspectArtifact(link, 'deb')).rejects.toThrow('nonempty regular artifact');
    }
  });
});

test('container checks distinguish AppImage from ELF and DMG from arbitrary content', () => {
  const head = Buffer.alloc(16);
  const tail = Buffer.alloc(512);
  head.set([0x7f, 0x45, 0x4c, 0x46]);
  expect(() => checkContainer('appimage', head, tail)).toThrow();
  head.set([0x41, 0x49, 2], 8);
  checkContainer('appimage', head, tail);
  expect(() => checkContainer('dmg', head, tail)).toThrow();
  tail.write('koly');
  checkContainer('dmg', head, tail);
  for (const format of ['nsis', 'apk', 'simulator', 'unknown']) expect(() => checkContainer(format, head, tail)).toThrow();
  head.write('MZ');
  checkContainer('nsis', head, tail);
  head.set([0x50, 0x4b, 3, 4]);
  for (const format of ['simulator']) checkContainer(format, head, tail);
});

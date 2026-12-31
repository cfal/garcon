import { expect, test } from 'bun:test';
import { createHash } from 'node:crypto';
import { mkdir, mkdtemp, rm, symlink, writeFile } from 'node:fs/promises';
import { homedir } from 'node:os';
import { resolve } from 'node:path';
import { apkSignerFingerprint, checkContainer, inspectArtifact, releaseBlockers, targets } from '../scripts/distribution.js';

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
  expect(releaseBlockers('android').join(' ')).toContain('Stable keystore');
  expect(() => releaseBlockers('__proto__')).toThrow('Unknown distribution target');
  const result = Bun.spawnSync(['bun', 'scripts/distribution.js', 'release', 'android'], { cwd: root });
  expect(result.exitCode).not.toBe(0);
  expect(result.stderr.toString()).toContain('Release blocked for android');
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
  for (const format of ['apk', 'simulator']) checkContainer(format, head, tail);
});

test('APK manifests read the pinned Build Tools 37 single-signer formats', () => {
  for (const scheme of ['V1', 'V2', 'V3.0']) {
    for (const newline of ['\n', '\r\n']) {
      const output = [
        'Verifies',
        'Number of signers: 1',
        `${scheme} Signer: certificate SHA-256 digest: ${'AB'.repeat(32)}`,
        `${scheme} Signer: public key SHA-256 digest: ${'CD'.repeat(32)}`,
        `Source Stamp Signer: certificate SHA-256 digest: ${'EF'.repeat(32)}`,
        '',
      ].join(newline);
      expect(apkSignerFingerprint(output)).toBe('ab'.repeat(32));
    }
  }
});

test('APK manifests reject incomplete, rotated, or ambiguous signer identities', () => {
  const certificate = `V3.0 Signer: certificate SHA-256 digest: ${'AB'.repeat(32)}`;
  const output = `Number of signers: 1\n${certificate}\n`;
  for (const invalid of [
    '', certificate, `${output}${certificate}\n`,
    output.replace('signers: 1', 'signers: 2'),
    `${output}Number of signers: 1\n`,
    output.replace('AB'.repeat(32), 'truncated'),
    output.replace('V3.0 Signer:', 'Signer #1'),
    output.replace('V3.0 Signer:', 'V2 Signer #1:'),
    output.replace('V3.0 Signer:', 'Source Stamp Signer:'),
    output.replace('certificate SHA-256', 'public key SHA-256'),
    `${output}V2 Signer #2: certificate SHA-256 digest: ${'CD'.repeat(32)}\n`,
    `${output}V3.1 Signer: (minSdkVersion=33, maxSdkVersion=2147483647) certificate SHA-256 digest: ${'CD'.repeat(32)}\n`,
    `${output}V3.2 Hybrid PQC Signer: (minSdkVersion=37, maxSdkVersion=2147483647) certificate SHA-256 digest: ${'CD'.repeat(32)}\n`,
    `${output}Unknown Signer: certificate SHA-256 digest: ${'CD'.repeat(32)}\n`,
  ]) {
    expect(() => apkSignerFingerprint(invalid)).toThrow('exactly one');
  }
});

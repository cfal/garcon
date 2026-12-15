import { expect, test } from 'bun:test';
import { copyFile, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { armExecutor, assertStaticArm64, verifyArmPackage } from '../verify-arm64-executor.ts';

const elf = '  Class: ELF64\n  Machine: AArch64\n  LOAD 0x00\n';

test('accepts static AArch64 ELF including static PIE', () => {
  expect(() => assertStaticArm64(elf + '  DYNAMIC 0x01\n')).not.toThrow();
});

test.each([
  elf.replace('ELF64', 'ELF32'),
  elf.replace('AArch64', 'Advanced Micro Devices X86-64'),
  elf + '  INTERP 0x02\n',
  elf + '  0x01 (NEEDED) Shared library: [libc.so]\n',
  elf.split('LOAD')[0],
])('rejects an incompatible executor header %s', headers => {
  expect(() => assertStaticArm64(headers)).toThrow();
});

test('rejects a missing executor, extra files and corrupt checksums before launch', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'arm package '));
  try {
    await copyFile(join(import.meta.dir, '../../LICENSE'), join(directory, 'LICENSE'));
    await writeFile(join(directory, armExecutor), 'fixture', { mode: 0o755 });
    await writeFile(join(directory, armExecutor + '.sha256'), 'incorrect\n');
    await expect(verifyArmPackage(directory)).rejects.toThrow('incorrect');
    const extra = join(directory, 'unexpected');
    await writeFile(extra, '');
    await expect(verifyArmPackage(directory)).rejects.toThrow('unexpected');
    await rm(extra);
    await rm(join(directory, armExecutor));
    await expect(verifyArmPackage(directory)).rejects.toThrow(armExecutor);
  } finally {
    await rm(directory, { force: true, recursive: true });
  }
});

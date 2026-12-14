import { lstat, readFile, readdir } from 'node:fs/promises';
import { join } from 'node:path';
import { linuxLibcs, sha256File } from './rust-packaging.js';

export const canaryRoles = ['controller', 'executor'];
export const checksumName = 'SHA256SUMS';

export function canaryArchive(commit, role, libc) {
  const prefix = role === 'controller' ? 'garcon' : 'garcon-executor';
  return `${prefix}-linux_x86_64-${commit.slice(0, 8)}-${libc}.tar.gz`;
}

export function canaryArchives(commit) {
  if (!/^[a-f0-9]{40}$/.test(commit ?? '')) throw new Error('Expected a full canary commit SHA');
  return linuxLibcs.flatMap(libc => canaryRoles.map(role => canaryArchive(commit, role, libc)));
}

export function canaryBinaryChecksum(binary) {
  return binary === 'bin/garcon-cli-only/garcon-cli' ? 'garcon-cli-only.sha256' : binary.slice(4) + '.sha256';
}

export function canaryRoleFiles(role, bundle) {
  if (!canaryRoles.includes(role)) throw new Error(`Unknown canary role: ${role}`);
  return [...canaryRoleBinaries(role), 'LICENSE', 'canary-manifest.json',
    ...canaryRoleBinaries(role).map(canaryBinaryChecksum),
    ...(role === 'executor' ? [] : bundle.filter(file => file.startsWith('web/build/')))].sort();
}

export function canaryRoleBinaries(role) {
  return [`bin/garcon-${role}`, ...(role === 'controller' ? ['bin/garcon-executor'] : []),
    'bin/garcon-cli', 'bin/garcon-cli-only/garcon-cli', 'bin/garcon-monty-worker'];
}

export async function canaryChecksums(directory, archives) {
  const lines = [];
  for (const name of archives) {
    const path = join(directory, name);
    const info = await lstat(path);
    if (!info.isFile() || info.size === 0) throw new Error(`Invalid canary archive: ${name}`);
    lines.push(`${await sha256File(path)}  ${name}\n`);
  }
  return lines.join('');
}

export async function verifyCanaryAssets(directory, archives) {
  const expected = [...archives, checksumName].sort();
  if (JSON.stringify((await readdir(directory)).sort()) !== JSON.stringify(expected)) {
    throw new Error('Canary asset directory does not match its expected inventory');
  }
  const manifest = join(directory, checksumName);
  if (!(await lstat(manifest)).isFile()
    || await readFile(manifest, 'utf8') !== await canaryChecksums(directory, archives)) {
    throw new Error(`Canary SHA256SUMS does not match the ${archives.length} archives`);
  }
}

import { createHash } from 'node:crypto';
import { constants, createReadStream } from 'node:fs';
import { access, chmod, mkdir, mkdtemp, rename, rm } from 'node:fs/promises';
import { homedir } from 'node:os';
import { join } from 'node:path';

export const ANTIGRAVITY_CLI_RELEASE = {
  version: '1.6.0',
  platform: 'linux-x64',
  url: 'https://storage.googleapis.com/antigravity-public/antigravity-cli/1.6.0-6289397793030144/linux-x64/cli_linux_x64.tar.gz',
  sha512: '213ec4765c6d34a570a65755ab67ffb3f64888be7481e2359873aaaa828a99bda23e8b982375a560d05026b52fa12a4750e791b129b78659a35a4fc0669ca843',
  member: 'antigravity',
  binarySha512: '69ea205aa3b196302d756750f13d616d65e4c8d3bad3a41cd50908bd33f8f862e2b2c448f24317c1b89cbf6cbcf158e8e61a4147d38293c308ef10436ce2f267',
} as const;

async function fileSha512(path: string): Promise<string> {
  const hash = createHash('sha512');
  for await (const chunk of createReadStream(path)) hash.update(chunk);
  return hash.digest('hex');
}

async function run(command: string[]): Promise<string> {
  const proc = Bun.spawn(command, { stdout: 'pipe', stderr: 'pipe' });
  const [stdout, stderr, exitCode] = await Promise.all([
    new Response(proc.stdout).text(),
    new Response(proc.stderr).text(),
    proc.exited,
  ]);
  if (exitCode !== 0) throw new Error(`${command.join(' ')} failed (${exitCode}): ${stderr.trim()}`);
  return stdout;
}

type CliRelease = Readonly<Record<keyof typeof ANTIGRAVITY_CLI_RELEASE, string>>;

export async function installAntigravityCli(cacheRoot: string, release: CliRelease = ANTIGRAVITY_CLI_RELEASE): Promise<string> {
  if (`${process.platform}-${process.arch}` !== release.platform) {
    throw new Error(`The pinned Antigravity CLI is only installed for ${release.platform}.`);
  }
  const directory = join(cacheRoot, release.version);
  const binary = join(directory, 'agy');
  if (await Bun.file(binary).exists() && await fileSha512(binary) === release.binarySha512) {
    await access(binary, constants.X_OK).catch(() => chmod(binary, 0o755));
    return binary;
  }

  await mkdir(directory, { recursive: true });
  const staging = await mkdtemp(join(directory, '.install-'));
  try {
    const archive = join(staging, 'cli.tar.gz');
    const response = await fetch(release.url);
    if (!response.ok) throw new Error(`Downloading ${release.url} failed with HTTP ${response.status}.`);
    await Bun.write(archive, response);
    const digest = await fileSha512(archive);
    if (digest !== release.sha512) {
      throw new Error(`Antigravity CLI archive SHA-512 mismatch: expected ${release.sha512}, received ${digest}.`);
    }
    const members = (await run(['tar', '-tzf', archive])).trim().split('\n');
    if (members.length !== 1 || members[0] !== release.member) {
      throw new Error(`Unexpected Antigravity CLI archive members: ${members.join(', ')}`);
    }
    const staged = join(staging, release.member);
    await run(['tar', '-xzf', archive, '-C', staging, release.member]);
    if (await fileSha512(staged) !== release.binarySha512) {
      throw new Error('The extracted Antigravity CLI does not match its pinned SHA-512.');
    }
    await chmod(staged, 0o755);
    await rename(staged, binary);
  } finally {
    await rm(staging, { recursive: true, force: true });
  }
  return binary;
}

if (import.meta.main) {
  const cacheRoot = process.argv[2] ?? join(homedir(), '.cache', 'garcon-antigravity-cli');
  console.log(await installAntigravityCli(cacheRoot));
}

import { createHash } from 'node:crypto';
import { constants, createReadStream } from 'node:fs';
import { access, chmod, mkdir, mkdtemp, rename, rm } from 'node:fs/promises';
import { homedir } from 'node:os';
import { dirname, join } from 'node:path';

export const FX_CLI_RELEASE = {
  version: '0.0.20',
  platform: 'linux-x64',
  url: 'https://github.com/vercel-labs/fx/releases/download/v0.0.20/fx-linux-x86_64.tar.gz',
  sha256: '20bd61ac3d0558344d540f114d05088fc9f9f4cfeacfed394e785c9ac5af684a',
  members: ['LICENSE', 'THIRD_PARTY_NOTICES.md', 'fx'],
  binarySha256: '8856f021ef2800962296f8771951b0582644b57d58dc7d32d4df8d0d2c66572d',
} as const;

export interface FxCliRelease {
  readonly version: string;
  readonly platform: string;
  readonly url: string;
  readonly sha256: string;
  readonly members: readonly string[];
  readonly binarySha256: string;
}

const DOWNLOAD_TIMEOUT_MS = 300_000;
const SYSTEM_PATH = '/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin';

async function fileSha256(path: string): Promise<string> {
  const hash = createHash('sha256');
  for await (const chunk of createReadStream(path)) hash.update(chunk);
  return hash.digest('hex');
}

async function run(command: string[], environment?: Record<string, string>): Promise<string> {
  const proc = Bun.spawn(command, { env: environment, stdout: 'pipe', stderr: 'pipe' });
  const [stdout, stderr, exitCode] = await Promise.all([
    new Response(proc.stdout).text(),
    new Response(proc.stderr).text(),
    proc.exited,
  ]);
  if (exitCode !== 0) throw new Error(`${command.join(' ')} failed (${exitCode}): ${stderr.trim()}`);
  return stdout;
}

export async function fxCliVersion(binary: string, home: string): Promise<string> {
  const version = await run([binary, '--version'], {
    HOME: home,
    PATH: SYSTEM_PATH,
    TMPDIR: home,
    FX_AUTO_UPGRADE: '0',
    FX_DISABLE_KEYCHAIN: '1',
    FX_SOUND: '0',
    NO_COLOR: '1',
  });
  return version.trim();
}

export async function installFxCli(cacheRoot: string, release: FxCliRelease = FX_CLI_RELEASE): Promise<string> {
  if (`${process.platform}-${process.arch}` !== release.platform) {
    throw new Error(`The pinned fx CLI is only installed for ${release.platform}.`);
  }
  const directory = join(cacheRoot, release.version);
  const binary = join(directory, 'fx');
  if (await Bun.file(binary).exists() && await fileSha256(binary) === release.binarySha256) {
    await access(binary, constants.X_OK).catch(() => chmod(binary, 0o755));
    await assertVersion(binary, release.version);
    return binary;
  }

  await mkdir(directory, { recursive: true });
  const staging = await mkdtemp(join(directory, '.install-'));
  try {
    const archive = join(staging, 'fx.tar.gz');
    const response = await fetch(release.url, { signal: AbortSignal.timeout(DOWNLOAD_TIMEOUT_MS) });
    if (!response.ok) throw new Error(`Downloading ${release.url} failed with HTTP ${response.status}.`);
    await Bun.write(archive, response);
    const digest = await fileSha256(archive);
    if (digest !== release.sha256) {
      throw new Error(`fx CLI archive SHA-256 mismatch: expected ${release.sha256}, received ${digest}.`);
    }
    const members = (await run(['tar', '-tzf', archive])).trim().split('\n').sort();
    const expected = [...release.members].sort();
    if (members.length !== expected.length || members.some((member, index) => member !== expected[index])) {
      throw new Error(`Unexpected fx CLI archive members: ${members.join(', ')}`);
    }
    const staged = join(staging, 'fx');
    await run(['tar', '-xzf', archive, '-C', staging, 'fx']);
    if (await fileSha256(staged) !== release.binarySha256) {
      throw new Error('The extracted fx CLI does not match its pinned SHA-256.');
    }
    await chmod(staged, 0o755);
    await assertVersion(staged, release.version);
    await rename(staged, binary);
  } finally {
    await rm(staging, { recursive: true, force: true });
  }
  return binary;
}

async function assertVersion(binary: string, expected: string): Promise<void> {
  const home = await mkdtemp(join(dirname(binary), '.version-'));
  try {
    const version = await fxCliVersion(binary, home);
    if (version !== expected) {
      throw new Error(`fx CLI at ${binary} reports version ${version}; the pin expects ${expected}.`);
    }
  } finally {
    await rm(home, { recursive: true, force: true });
  }
}

if (import.meta.main) {
  const cacheRoot = process.argv[2] ?? join(homedir(), '.cache', 'garcon-fx-cli');
  console.log(await installFxCli(cacheRoot));
}

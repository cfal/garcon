import { afterEach, describe, expect, test } from 'bun:test';
import { createHash } from 'node:crypto';
import { chmod, mkdir, mkdtemp, readdir, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { FX_CLI_RELEASE, fxCliVersion, installFxCli, type FxCliRelease } from '../install-fx-cli.ts';

const temporaryDirectories: string[] = [];
const servers: ReturnType<typeof Bun.serve>[] = [];

afterEach(async () => {
  for (const server of servers.splice(0)) server.stop(true);
  await Promise.all(
    temporaryDirectories.splice(0).map((directory) => rm(directory, { recursive: true, force: true })),
  );
});

async function sha256(path: string): Promise<string> {
  return createHash('sha256').update(await readFile(path)).digest('hex');
}

interface ReleaseFixture {
  readonly release: FxCliRelease;
  readonly cacheRoot: string;
  readonly versionDirectory: string;
  readonly binary: string;
  readonly script: string;
  downloads(): number;
}

async function releaseFixture(): Promise<ReleaseFixture> {
  const root = await mkdtemp(join(tmpdir(), 'garcon-install-fx-cli-'));
  temporaryDirectories.push(root);
  const source = join(root, 'source');
  const archive = join(root, 'fx.tar.gz');
  await mkdir(source);
  const script = join(source, 'fx');
  await writeFile(script, `#!/bin/sh\necho '${FX_CLI_RELEASE.version}'\n`);
  await chmod(script, 0o755);
  await writeFile(join(source, 'LICENSE'), 'Synthetic license\n');
  await writeFile(join(source, 'THIRD_PARTY_NOTICES.md'), 'Synthetic notices\n');
  const packed = Bun.spawnSync(['tar', '-czf', archive, '-C', source, ...FX_CLI_RELEASE.members]);
  if (packed.exitCode !== 0) throw new Error(`tar failed: ${packed.stderr.toString()}`);
  let downloads = 0;
  const server = Bun.serve({
    hostname: '127.0.0.1',
    port: 0,
    fetch: (request) => {
      if (new URL(request.url).pathname !== '/fx.tar.gz') return new Response('missing', { status: 404 });
      downloads += 1;
      return new Response(Bun.file(archive));
    },
  });
  servers.push(server);
  const release: FxCliRelease = {
    ...FX_CLI_RELEASE,
    platform: `${process.platform}-${process.arch}`,
    url: `http://127.0.0.1:${server.port}/fx.tar.gz`,
    sha256: await sha256(archive),
    binarySha256: await sha256(script),
  };
  const cacheRoot = join(root, 'cache');
  const versionDirectory = join(cacheRoot, release.version);
  return {
    release,
    cacheRoot,
    versionDirectory,
    binary: join(versionDirectory, 'fx'),
    script,
    downloads: () => downloads,
  };
}

describe('install-fx-cli', () => {
  test('installs the pinned archive and reuses a verified cache without downloading again', async () => {
    const fixture = await releaseFixture();
    const installed = await installFxCli(fixture.cacheRoot, fixture.release);
    expect(installed).toBe(fixture.binary);
    expect(await fxCliVersion(installed, fixture.cacheRoot)).toBe(FX_CLI_RELEASE.version);
    expect(await readFile(installed, 'utf8')).toBe(await readFile(fixture.script, 'utf8'));
    expect(await readdir(fixture.versionDirectory)).toEqual(['fx']);
    expect(fixture.downloads()).toBe(1);

    expect(await installFxCli(fixture.cacheRoot, fixture.release)).toBe(fixture.binary);
    expect(fixture.downloads()).toBe(1);
  });

  test('downloads again when the cached binary no longer matches the pin', async () => {
    const fixture = await releaseFixture();
    await mkdir(fixture.versionDirectory, { recursive: true });
    await writeFile(fixture.binary, '#!/bin/sh\necho tampered\n', { mode: 0o755 });

    await installFxCli(fixture.cacheRoot, fixture.release);

    expect(fixture.downloads()).toBe(1);
    expect(await readFile(fixture.binary, 'utf8')).toBe(await readFile(fixture.script, 'utf8'));
  });

  test('refuses an archive whose digest differs from the pin', async () => {
    const fixture = await releaseFixture();
    const release = { ...fixture.release, sha256: '0'.repeat(64) };

    await expect(installFxCli(fixture.cacheRoot, release)).rejects.toThrow('fx CLI archive SHA-256 mismatch');
    expect(await Bun.file(fixture.binary).exists()).toBe(false);
    expect(await readdir(fixture.versionDirectory)).toEqual([]);
  });

  test('refuses an archive whose members differ from the pin', async () => {
    const fixture = await releaseFixture();
    const release = { ...fixture.release, members: ['fx'] };

    await expect(installFxCli(fixture.cacheRoot, release)).rejects.toThrow(
      'Unexpected fx CLI archive members: LICENSE, THIRD_PARTY_NOTICES.md, fx',
    );
    expect(await Bun.file(fixture.binary).exists()).toBe(false);
    expect(await readdir(fixture.versionDirectory)).toEqual([]);
  });

  test('refuses an extracted binary that differs from its pin', async () => {
    const fixture = await releaseFixture();
    const release = { ...fixture.release, binarySha256: '0'.repeat(64) };

    await expect(installFxCli(fixture.cacheRoot, release)).rejects.toThrow('does not match its pinned SHA-256');
    expect(await Bun.file(fixture.binary).exists()).toBe(false);
    expect(await readdir(fixture.versionDirectory)).toEqual([]);
  });

  test('refuses a binary that reports a version other than the pin', async () => {
    const fixture = await releaseFixture();
    const release = { ...fixture.release, version: '0.0.19' };

    await expect(installFxCli(fixture.cacheRoot, release)).rejects.toThrow(
      `reports version ${FX_CLI_RELEASE.version}; the pin expects 0.0.19`,
    );
    expect(await readdir(join(fixture.cacheRoot, '0.0.19'))).toEqual([]);
  });

  test('refuses a platform the release is not published for', async () => {
    const fixture = await releaseFixture();

    await expect(installFxCli(fixture.cacheRoot, { ...fixture.release, platform: 'sunos-x64' })).rejects.toThrow(
      'The pinned fx CLI is only installed for sunos-x64.',
    );
    expect(fixture.downloads()).toBe(0);
  });

  test('fails when the release cannot be downloaded', async () => {
    const fixture = await releaseFixture();

    await expect(installFxCli(fixture.cacheRoot, { ...fixture.release, url: `${fixture.release.url}/missing` }))
      .rejects.toThrow('failed with HTTP 404');
    expect(await Bun.file(fixture.binary).exists()).toBe(false);
    expect(await readdir(fixture.versionDirectory)).toEqual([]);
  });
});

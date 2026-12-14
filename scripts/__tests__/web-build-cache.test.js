import { afterEach, describe, expect, it } from 'bun:test';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { RUNTIME_BASE_PATH_TOKEN } from '../../contract/runtime-shell.js';
import {
  assertWebBuildCurrent,
  assertWebBuildInputsUnchanged,
  computeWebBuildHash,
  isWebBuildCurrent,
  productionWebBuildEnvironment,
  publishWebBuild,
  repoRoot,
  webBuildInputs,
} from '../web-build-cache.js';

const shell = `<script src="${RUNTIME_BASE_PATH_TOKEN}/_app/app.js"></script>`;
const temporaryDirectories = [];

afterEach(async () => {
  await Promise.all(
    temporaryDirectories.splice(0).map((directory) =>
      fs.rm(directory, { recursive: true, force: true }),
    ),
  );
});

async function createFixture() {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'garcon-web-build-cache-'));
  temporaryDirectories.push(root);
  const input = path.join(root, 'input');
  const buildDir = path.join(root, 'web', 'build');
  const lockfile = path.join(root, 'bun.lock');
  const markerPath = path.join(buildDir, '.marker');
  const patches = path.join(root, 'patches');
  await fs.mkdir(input);
  await fs.mkdir(patches);
  await fs.mkdir(path.join(buildDir, '_app'), { recursive: true });
  await fs.writeFile(path.join(input, 'app.ts'), 'first');
  await fs.writeFile(lockfile, 'lockfile');
  await fs.writeFile(path.join(patches, 'dependency.patch'), 'patch');
  await fs.writeFile(path.join(buildDir, 'index.html'), shell);
  await fs.writeFile(path.join(buildDir, '_app', 'app.js'), 'compiled');
  await fs.writeFile(path.join(buildDir, 'site.webmanifest'), '{}');
  await fs.writeFile(path.join(buildDir, 'service-worker.js'), 'worker');
  return { root, archive: path.join(root, 'garcon-web.tar'), input, buildDir, lockfile, markerPath, patches };
}

describe('web build cache', () => {
  for (const tarCommand of ['tar', 'bsdtar']) {
    it.skipIf(!Bun.which(tarCommand))(`packs sorted staging bytes without the marker using ${tarCommand}`, async () => {
      const fixture = await createFixture();
      const { archive, buildDir, markerPath } = fixture;
      await fs.writeFile(markerPath, 'old');
      await fs.writeFile(path.join(buildDir, 'icon file.png'), Buffer.from([0, 255]));
      await publishWebBuild({ ...fixture, inputs: [fixture.input], tarCommand });
      const names = ['_app/app.js', 'icon file.png', 'index.html', 'service-worker.js', 'site.webmanifest'];
      const listing = execFileSync(tarCommand, ['-tf', archive], { encoding: 'utf8' });
      expect(listing.replaceAll('\r\n', '\n')).toBe(names.join('\n') + '\n');
      for (const name of names) {
        expect(execFileSync(tarCommand, ['-xOf', archive, name])).toEqual(await fs.readFile(path.join(buildDir, name)));
      }
    });
  }

  it('accepts a BOM and 3072 nested objects and preserves publication at 3073', async () => {
    const fixture = await createFixture();
    const options = { ...fixture, inputs: [fixture.input], sourcePath: fixture.input };
    const file = path.join(fixture.buildDir, 'site.webmanifest');
    const manifest = (depth) => '\uFEFF' + '{"child":'.repeat(depth) + '0' + '}'.repeat(depth);
    await fs.writeFile(file, manifest(3072));
    await publishWebBuild(options);
    expect(await isWebBuildCurrent(options)).toBe(true);
    const { archive } = fixture;
    const previous = await fs.readFile(archive);
    const marker = await fs.readFile(fixture.markerPath);

    await fs.writeFile(file, manifest(3073));
    await expect(publishWebBuild(options)).rejects.toThrow('JSON recursion limit exceeded');
    expect(await fs.readFile(archive)).toEqual(previous);
    expect(await fs.readFile(fixture.markerPath)).toEqual(marker);
  });

  it('preserves the published tar and marker when runtime assets are invalid', async () => {
    const fixture = await createFixture();
    const options = { ...fixture, inputs: [fixture.input] };
    await publishWebBuild(options);
    const { archive } = fixture;
    const previous = await fs.readFile(archive);
    const marker = await fs.readFile(fixture.markerPath);
    for (const [name, contents, error] of [
      ['index.html', '', 'Invalid web asset size'],
      ['index.html', shell.padEnd(1024 * 1024 + 1), 'Invalid web asset size'],
      ['index.html', '<main></main>', 'Missing runtime base path token'],
      ['index.html', `${shell}<script>import('${RUNTIME_BASE_PATH_TOKEN}/_app/missing.js')</script>`, '_app/missing.js'],
      ['_app/app.js', '', '_app/app.js'],
      ['site.webmanifest', '', 'Invalid web asset size'],
      ['site.webmanifest', '{}'.padEnd(256 * 1024 + 1), 'Invalid web asset size'],
      ['site.webmanifest', '{', SyntaxError],
      ['site.webmanifest', '\uFEFF\uFEFF{}', SyntaxError],
      ['site.webmanifest', '[]', 'Expected a JSON object'],
      ['site.webmanifest', 'null', 'Expected a JSON object'],
      ['service-worker.js', '', 'Invalid web asset size'],
    ]) {
      const file = path.join(fixture.buildDir, name);
      const original = await fs.readFile(file);
      await fs.writeFile(file, contents);
      await expect(publishWebBuild(options)).rejects.toThrow(error);
      expect(await fs.readFile(archive)).toEqual(previous);
      expect(await fs.readFile(fixture.markerPath)).toEqual(marker);
      await fs.writeFile(file, original);
    }
  });

  it.skipIf(process.platform === 'win32')('preserves publication for unsafe paths and duplicate hard links', async () => {
    const fixture = await createFixture();
    const options = { ...fixture, inputs: [fixture.input] };
    const { root, buildDir, archive, markerPath } = fixture;
    const empty = path.join(root, 'empty');
    await fs.writeFile(empty, '');
    await fs.link(empty, path.join(buildDir, 'empty'));
    await publishWebBuild(options);
    const previous = await fs.readFile(archive);
    const marker = await fs.readFile(markerPath);
    for (const [name, error] of [
      ['bad:name', 'Unsafe web asset path'],
      ['bad\\name', 'Unsafe web asset path'],
      ['duplicate', 'Duplicate web asset hard link'],
    ]) {
      const file = path.join(buildDir, '_app', name);
      if (name === 'duplicate') await fs.link(empty, file);
      else await fs.writeFile(file, 'asset');
      await expect(publishWebBuild(options)).rejects.toThrow(error);
      expect(await fs.readFile(archive)).toEqual(previous);
      expect(await fs.readFile(markerPath)).toEqual(marker);
      await fs.rm(file);
    }
  });

  it('removes the marker if the archive cannot be renamed', async () => {
    const fixture = await createFixture();
    await fs.mkdir(fixture.archive);
    await expect(publishWebBuild({ ...fixture, inputs: [fixture.input] })).rejects.toThrow();
    expect(await Bun.file(fixture.markerPath).exists()).toBe(false);
  });

  it('invalidates missing, truncated and same-size modified archives', async () => {
    const fixture = await createFixture();
    const options = { ...fixture, inputs: [fixture.input], sourcePath: fixture.input };
    await publishWebBuild(options);
    const { archive } = fixture;
    const bytes = await fs.readFile(archive);
    bytes[512] ^= 1;
    await fs.writeFile(archive, bytes);
    expect(await isWebBuildCurrent(options)).toBe(false);
    await fs.truncate(archive, 512);
    expect(await isWebBuildCurrent(options)).toBe(false);
    await fs.rm(archive);
    expect(await isWebBuildCurrent(options)).toBe(false);
  });

  it.skipIf(process.platform === 'win32')('preserves publication on failed or partial tar output and marker failure', async () => {
    const fixture = await createFixture();
    const options = { ...fixture, inputs: [fixture.input] };
    const { root } = fixture;
    const tarCommand = path.join(root, 'partial-tar');
    await publishWebBuild(options);
    const { archive } = fixture;
    const previous = await fs.readFile(archive);
    const marker = await fs.readFile(fixture.markerPath);
    await fs.writeFile(path.join(fixture.buildDir, 'index.html'), `${shell}<main>replacement</main>`);
    for (const status of [1, 0]) {
      await fs.writeFile(tarCommand, `#!/bin/sh\ncat > "$2"\nexit ${status}\n`, { mode: 0o755 });
      await expect(publishWebBuild({ ...options, tarCommand })).rejects.toThrow();
      expect(await fs.readFile(archive)).toEqual(previous);
      expect(await fs.readFile(fixture.markerPath)).toEqual(marker);
    }
    await expect(publishWebBuild({ ...options, markerPath: fixture.patches })).rejects.toThrow();
    expect(await fs.readFile(archive)).toEqual(previous);
    expect((await fs.readdir(root)).filter((name) => name.endsWith('.tmp'))).toEqual([]);
  });

  it('tracks language chunk configuration and the build-integrated eager asset guard', () => {
    for (const script of ['build-web.js', 'web-build-cache.js']) {
      expect(webBuildInputs).toContain(path.join(repoRoot, 'scripts', script));
    }
    for (const input of ['codemirror-chunks.ts', 'codemirror-packages.ts', 'scripts/eager-assets.ts', 'scripts/report-eager-assets.ts']) {
      expect(webBuildInputs).toContain(path.join(repoRoot, 'web', input));
    }
  });

  it('hashes file content and paths deterministically', async () => {
    const fixture = await createFixture();
    const first = await computeWebBuildHash([fixture.input]);
    const second = await computeWebBuildHash([fixture.input]);
    await fs.writeFile(path.join(fixture.input, 'app.ts'), 'second');

    expect(second).toBe(first);
    expect(await computeWebBuildHash([fixture.input])).not.toBe(first);
  });

  it('invalidates for standard client build environment changes', async () => {
    const fixture = await createFixture();
    const baseline = {
      NODE_ENV: 'production',
      PUBLIC_APP_NAME: 'Garcon',
      VITE_FEATURE: 'enabled',
      UNRELATED: 'first',
    };
    const first = await computeWebBuildHash([fixture.input], baseline);

    expect(await computeWebBuildHash([fixture.input], {
      ...baseline,
      VITE_FEATURE: 'disabled',
    })).not.toBe(first);
    expect(await computeWebBuildHash([fixture.input], {
      ...baseline,
      PUBLIC_APP_NAME: 'Garcon Dev',
    })).not.toBe(first);
    expect(await computeWebBuildHash([fixture.input], {
      ...baseline,
      NODE_ENV: 'development',
    })).not.toBe(first);
    expect(await computeWebBuildHash([fixture.input], {
      PUBLIC_APP_NAME: baseline.PUBLIC_APP_NAME,
      VITE_FEATURE: baseline.VITE_FEATURE,
    })).toBe(first);
    expect(await computeWebBuildHash([fixture.input], {
      ...baseline,
      UNRELATED: 'second',
    })).toBe(first);
  });

  it('normalizes production builds independently of the test process environment', async () => {
    const fixture = await createFixture();
    const production = productionWebBuildEnvironment({
      NODE_ENV: 'test',
      PUBLIC_APP_NAME: 'Garcon',
    });
    expect(production).toEqual({
      NODE_ENV: 'production',
      PUBLIC_APP_NAME: 'Garcon',
    });

    const options = {
      ...fixture,
      environment: production,
      inputs: [fixture.input],
      sourcePath: fixture.input,
    };
    await publishWebBuild(options);

    expect(await isWebBuildCurrent(options)).toBe(true);
  });

  it('invalidates when the root lockfile or a package patch changes', async () => {
    const fixture = await createFixture();
    const inputs = [fixture.input, fixture.lockfile, fixture.patches];
    const options = { ...fixture, inputs, sourcePath: fixture.input };
    await publishWebBuild(options);

    await fs.writeFile(fixture.lockfile, 'changed lockfile');
    expect(await isWebBuildCurrent(options)).toBe(false);

    await publishWebBuild(options);
    await fs.writeFile(path.join(fixture.patches, 'dependency.patch'), 'changed patch');
    expect(await isWebBuildCurrent(options)).toBe(false);
  });

  it('ignores generated input directories', async () => {
    const fixture = await createFixture();
    const generated = path.join(fixture.input, 'generated');
    await fs.mkdir(generated);
    await fs.writeFile(path.join(generated, 'messages.js'), 'first');
    const ignoredPaths = new Set([generated]);
    const first = await computeWebBuildHash([fixture.input], {}, ignoredPaths);

    await fs.writeFile(path.join(generated, 'messages.js'), 'second');

    expect(await computeWebBuildHash([fixture.input], {}, ignoredPaths)).toBe(first);
  });

  it('invalidates the marker when an input changes or output is missing', async () => {
    const fixture = await createFixture();
    const options = { ...fixture, inputs: [fixture.input], sourcePath: fixture.input };
    await publishWebBuild(options);
    expect(await isWebBuildCurrent(options)).toBe(true);

    await fs.writeFile(path.join(fixture.input, 'app.ts'), 'changed');
    expect(await isWebBuildCurrent(options)).toBe(false);

    await publishWebBuild(options);
    await fs.rm(path.join(fixture.buildDir, 'index.html'));
    expect(await isWebBuildCurrent(options)).toBe(false);
  });

  it('invalidates the marker when its content is corrupt or from another version', async () => {
    const fixture = await createFixture();
    const options = { ...fixture, inputs: [fixture.input], sourcePath: fixture.input };
    await publishWebBuild(options);
    expect(await isWebBuildCurrent(options)).toBe(true);
    const recorded = JSON.parse(await fs.readFile(fixture.markerPath, 'utf8'));

    await fs.writeFile(fixture.markerPath, '{not json');
    expect(await isWebBuildCurrent(options)).toBe(false);

    await fs.writeFile(
      fixture.markerPath,
      JSON.stringify({ ...recorded, version: recorded.version + 1 }),
    );
    expect(await isWebBuildCurrent(options)).toBe(false);
  });

  it('invalidates the marker when a recorded emitted asset is missing', async () => {
    const fixture = await createFixture();
    const options = { ...fixture, inputs: [fixture.input], sourcePath: fixture.input };
    await publishWebBuild(options);

    await fs.rm(path.join(fixture.buildDir, '_app', 'app.js'));

    expect(await isWebBuildCurrent(options)).toBe(false);
  });

  it('invalidates the marker when a recorded emitted asset is truncated', async () => {
    const fixture = await createFixture();
    const options = { ...fixture, inputs: [fixture.input], sourcePath: fixture.input };
    await publishWebBuild(options);

    await fs.writeFile(path.join(fixture.buildDir, '_app', 'app.js'), 'x');

    expect(await isWebBuildCurrent(options)).toBe(false);
  });

  it('uses the compiled client when a published package omits web sources', async () => {
    const fixture = await createFixture();
    await publishWebBuild({ ...fixture, inputs: [fixture.input] });
    await fs.rm(fixture.buildDir, { recursive: true });
    expect(await isWebBuildCurrent({
      ...fixture,
      sourcePath: path.join(fixture.input, 'missing'),
    })).toBe(true);
  });

  it('records the pre-build hash so concurrent source changes stay invalidated', async () => {
    const fixture = await createFixture();
    const environment = { NODE_ENV: 'production' };
    const options = {
      ...fixture,
      environment,
      inputs: [fixture.input],
      sourcePath: fixture.input,
    };
    const preBuildHash = await computeWebBuildHash(options.inputs, environment);
    await fs.writeFile(path.join(fixture.input, 'app.ts'), 'changed during build');
    await publishWebBuild({ ...options, hash: preBuildHash });

    expect(await isWebBuildCurrent(options)).toBe(false);
  });

  it('rejects a build whose inputs changed while compilation was running', () => {
    expect(() => assertWebBuildInputsUnchanged('before', 'before')).not.toThrow();
    expect(() => assertWebBuildInputsUnchanged('before', 'after')).toThrow(
      'Web build inputs changed while the client was compiling',
    );
  });

  it('asserts that the recorded build is current with actionable remediation', async () => {
    const fixture = await createFixture();
    const options = { ...fixture, inputs: [fixture.input], sourcePath: fixture.input };

    await expect(assertWebBuildCurrent(options)).rejects.toThrow('Run `bun run build`');

    await publishWebBuild(options);
    await expect(assertWebBuildCurrent(options)).resolves.toBeUndefined();

    await fs.writeFile(path.join(fixture.input, 'app.ts'), 'stale');
    await expect(assertWebBuildCurrent(options)).rejects.toThrow(
      'Do not use `bun run --cwd web build`',
    );
  });
});

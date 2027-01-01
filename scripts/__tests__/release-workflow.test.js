import { expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { chmod, cp, lstat, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import ts from 'typescript';
import { version } from '../../package.json';
import { canaryArchives, canaryChecksums, canaryRoleFiles, verifyCanaryAssets } from '../canary-assets.js';
import { extractCanaryRole, packageCanaryRole } from '../prepare-canary.js';
import { releaseInputs } from '../release-assets.js';

const workflow = name => Bun.YAML.parse(readFileSync(resolve(import.meta.dir, `../../.github/workflows/${name}.yml`), 'utf8'));

test('release assembly depends on same-run server and native gates, with distinct concurrency', () => {
  const build = workflow('build-exe');
  const native = workflow('native-app');
  expect(build.jobs.web.needs).toBe('version');
  expect(build.jobs['build-exe'].needs).toEqual(['version', 'web']);
  expect(build.jobs.native.uses).toBe('./.github/workflows/native-app.yml');
  expect(build.jobs.native.secrets).toBeUndefined();
  expect(build.jobs.assemble.needs).toEqual(['version', 'build-exe', 'darwin', 'native']);
  expect(build.jobs.release.needs).toEqual(['assemble', 'darwin-install']);
  expect(build.jobs.release.if).toBe("!cancelled() && needs.assemble.result == 'success' && needs.darwin-install.result == 'success' && github.event_name == 'push' && startsWith(github.ref, 'refs/tags/')");
  expect(Object.hasOwn(native.on, 'workflow_call')).toBe(true);
  expect(native.on.push.tags).toBeUndefined();
  expect(build.concurrency.group).toStartWith('build-exe-${{ github.ref }}');
  expect(native.concurrency.group).toBe('native-app-${{ github.ref }}');
  for (const value of [build, native]) {
    expect(value.permissions).toEqual({ contents: 'read' });
  }
  expect(native.concurrency['cancel-in-progress']).toBe("${{ github.event_name == 'pull_request' }}");
  const download = build.jobs.assemble.steps.find(step => step.name === 'Download same-run payloads');
  expect(download.with.pattern).toBe('garcon-*');
  expect(download.with['merge-multiple']).toBe(false);
  expect(download.with['run-id']).toBeUndefined();
});

test('Node 24 is pinned only for the release checks that run Vitest', () => {
  const { web } = workflow('build-exe').jobs;
  const setup = web.steps.find(step => step.uses?.startsWith('actions/setup-node@'));
  const vitest = web.steps.find(step => step.run === 'bun run --cwd web test');
  expect(setup.with['node-version']).toBe(24);
  expect(setup.if).toBe("startsWith(github.ref, 'refs/tags/v') || github.event_name == 'workflow_dispatch'");
  expect(vitest.if).toBe(setup.if);
  expect(web.steps.indexOf(setup)).toBeLessThan(web.steps.indexOf(vitest));
  expect(web.steps.find(step => step.run === 'bun run build').if).toBeUndefined();
});

test('build-exe requires success for every selected build and a skip for each exclusion', () => {
  const { jobs } = workflow('build-exe');
  const check = jobs['build-check'];
  expect(check.name).toBe('build-exe');
  expect(check.needs).toEqual(['version', 'web', 'build-exe', 'darwin']);
  expect(check.if).toBe("${{ !cancelled() && github.event_name == 'pull_request' }}");
  expect(check['continue-on-error']).toBeUndefined();
  const [step] = check.steps;
  expect(step.if).toBeUndefined();
  expect(step['continue-on-error']).toBeUndefined();
  expect(step.env).toEqual({
    VERSION: '${{ needs.version.result }}',
    WEB: '${{ needs.web.result }}',
    LINUX: '${{ needs.build-exe.result }}',
    DARWIN: '${{ needs.darwin.result }}',
    LINUX_SELECTED: '${{ needs.version.outputs.linux_dist }}',
    DARWIN_SELECTED: '${{ needs.version.outputs.darwin_dist }}',
  });
  for (const [linux, darwin] of [
    ['false', 'false'], ['true', 'false'], ['false', 'true'], ['true', 'true'], ['', ''], ['', 'false'], ['false', ''],
  ]) {
    const selection = { LINUX_SELECTED: linux, DARWIN_SELECTED: darwin };
    const expected = {
      VERSION: 'success',
      WEB: linux === 'false' && darwin === 'false' ? 'skipped' : 'success',
      LINUX: linux === 'false' ? 'skipped' : 'success',
      DARWIN: darwin === 'false' ? 'skipped' : 'success',
    };
    for (const [job, key] of [['web', 'WEB'], ['build-exe', 'LINUX'], ['darwin', 'DARWIN']]) {
      const condition = jobs[job].if.slice(3, -2)
        .replace('needs.version.outputs.linux_dist', '"$LINUX_SELECTED"')
        .replace('needs.version.outputs.darwin_dist', '"$DARWIN_SELECTED"');
      const run = Bun.spawnSync(['bash', '-c', '[[ ' + condition + ' ]]'], { env: selection });
      expect(run.exitCode, job).toBe(expected[key] === 'success' ? 0 : 1);
    }
    for (const [key, outcome] of Object.entries(expected)) {
      for (const result of ['success', 'failure', 'cancelled', 'skipped', '']) {
        const env = { ...selection, ...expected, [key]: result };
        const run = Bun.spawnSync(['bash', '-ec', step.run], { env });
        expect(run.exitCode, JSON.stringify(env)).toBe(result === outcome ? 0 : 1);
      }
    }
  }
});

test('the release job smokes and uploads exactly the Linux Rust release inputs', () => {
  const { web, 'build-exe': build } = workflow('build-exe').jobs;
  expect(web.steps.filter(step => step.run === 'bun run build')).toHaveLength(1);
  expect(web.steps.at(-1).with).toMatchObject({ name: 'web-build', path: 'garcon-web.tar' });
  expect(build.strategy.matrix.libc).toEqual(['glibc', 'musl']);
  const steps = build.steps;
  const uploads = build.strategy.matrix.libc.flatMap(libc => steps.filter(step => step.uses?.startsWith('actions/upload-artifact@'))
    .map(step => step.with.name.replace('${{ env.PACKAGE_VERSION }}', '0.4.0').replace('${{ matrix.libc }}', libc)));
  expect(uploads).toEqual(releaseInputs('0.4.0').filter(entry => !entry.target).map(entry => entry.artifact));
  const compile = steps.findIndex(step => step.run === 'bash scripts/build-linux.sh "${{ matrix.libc }}"');
  const smoke = steps.findIndex(step => step.run === 'bun run build-exe:smoke');
  const download = steps.findIndex(step => step.with?.name === 'web-build' && step.with.path === '.');
  expect(download).toBeGreaterThanOrEqual(0);
  expect(compile).toBeGreaterThan(download);
  const probe = steps.findIndex(step => step.run === 'bun scripts/packaged-worker-probe.js');
  const standalone = steps.findIndex(step => step.name === 'Verify and smoke-test the standalone executor');
  expect(probe).toBeGreaterThan(compile);
  expect(smoke).toBeGreaterThan(probe);
  expect(standalone).toBeGreaterThan(smoke);
  expect(steps[standalone]['working-directory']).toBe('dist/rust-static-executor');
  expect(steps[standalone].run).toContain('sha256sum --check --strict garcon-executor-linux-x86_64-${{ matrix.libc }}.sha256');
  expect(steps[standalone].run).toContain('bun ../../scripts/smoke-rust-processes.js ../rust/bin --static-executor ./garcon-executor-linux-x86_64-${{ matrix.libc }}');
  expect(steps.findIndex(step => step.uses?.startsWith('actions/upload-artifact@'))).toBeGreaterThan(standalone);
  const { scripts } = JSON.parse(readFileSync(resolve(import.meta.dir, '../../package.json'), 'utf8'));
  expect(scripts['build-exe:compile']).toBe('bash scripts/build-linux.sh && bun scripts/packaged-worker-probe.js');
  const bundleUpload = steps.find(step => step.with?.path === 'dist/rust/');
  expect(bundleUpload.with['include-hidden-files']).toBe(true);
  expect(bundleUpload.with['if-no-files-found']).toBe('error');
  const cache = steps.find(step => step.uses?.startsWith('Swatinem/rust-cache@'));
  expect(cache.if).toBe("${{ !startsWith(github.ref, 'refs/tags/') }}");
  expect(cache.with?.workspaces).toBeUndefined();
  expect(cache.with.key).toBe('dist-${{ matrix.libc }}');
  expect(steps.indexOf(cache)).toBeLessThan(compile);
});

test('Apple Silicon builds and installed archives gate both channels on native runners', () => {
  const { darwin, 'darwin-install': install } = workflow('build-exe').jobs;
  expect(darwin.needs).toEqual(['version', 'web']);
  expect(darwin['runs-on']).toBe('macos-15');
  const steps = darwin.steps;
  const compile = steps.findIndex(step => step.run === 'bash scripts/build-darwin.sh');
  const smoke = steps.findIndex(step => step.run?.includes('bun run build-exe:smoke'));
  const download = steps.findIndex(step => step.with?.name === 'web-build');
  expect(download).toBeGreaterThanOrEqual(0);
  expect(compile).toBeGreaterThan(download);
  expect(smoke).toBeGreaterThan(compile);
  const uploads = steps.filter(step => step.uses?.startsWith('actions/upload-artifact@'));
  expect(steps.indexOf(uploads[0])).toBeGreaterThan(smoke);
  expect(uploads.map(step => step.with.name.replace('${{ needs.version.outputs.version }}', version)))
    .toEqual(releaseInputs(version).filter(entry => entry.linkage === 'dynamic').map(entry => entry.artifact));
  expect(install.needs).toEqual(['assemble', 'canary-verify']);
  expect(install.if).toBe("!cancelled() && github.event_name != 'pull_request' && (needs.assemble.result == 'success' || needs.canary-verify.result == 'success')");
  expect(install['runs-on']).toBe('macos-15');
  expect(install.steps.at(-2).with.name).toBe("${{ needs.assemble.result == 'success' && 'release-candidate' || 'canary-verified-assets' }}");
  expect(install.steps.at(-1).run).toBe('bun scripts/smoke-darwin.ts downloads "$CHANNEL"');
});

test('only the publishers can mutate releases, and only the stable publisher can attest', () => {
  const build = workflow('build-exe');
  expect(build.jobs.release.permissions).toEqual({ contents: 'write', 'id-token': 'write', attestations: 'write' });
  for (const [name, job] of Object.entries(build.jobs)) {
    if (!['release', 'canary'].includes(name)) expect(job.permissions ?? build.permissions).toEqual({ contents: 'read' });
  }
  const steps = build.jobs.release.steps;
  expect(steps.at(-2).run).toBe('bun scripts/release-github.js draft-guard');
  expect(steps.at(-1).run).toContain('--draft');
  expect(steps.at(-1).run).toContain('--verify-tag');
  expect(steps.some(step => step.run === 'bun scripts/release-assets.js verify release')).toBe(true);
  expect(steps.some(step => step.uses?.startsWith('actions/attest-build-provenance@'))).toBe(true);
  const attestation = steps.findIndex(step => step.uses?.startsWith('actions/attest-build-provenance@'));
  expect(steps[attestation - 1].run).toBe('bun scripts/release-github.js draft-guard');
  for (const step of steps.filter(step => step.uses?.startsWith('actions/checkout@'))) {
    expect(step.with['persist-credentials']).toBe(false);
  }
});

test('only tested canonical main pushes update Canary, separate from release tags and dry runs', () => {
  const build = workflow('build-exe');
  const verify = build.jobs['canary-verify'];
  const publish = build.jobs.canary;
  const push = "github.event_name == 'push' && github.ref == 'refs/heads/main' && github.repository == 'cfal/garcon'";
  expect(Object.keys(build.on).sort()).toEqual(['pull_request', 'push', 'workflow_dispatch']);
  expect(build.on.push).toEqual({ branches: ['main', 'rust-server'], tags: ['v*'] });
  expect(build.on.workflow_dispatch.inputs.canary).toMatchObject({
    type: 'choice', options: ['none', 'dry-run'], default: 'none',
  });
  expect(build.concurrency).toEqual({
    group: 'build-exe-${{ github.ref }}-${{ github.event_name }}',
    'cancel-in-progress': "${{ github.event_name == 'pull_request' || (github.event_name == 'push' && github.ref == 'refs/heads/main') }}",
  });
  expect(build.jobs.native.if).toBe("(github.event_name == 'push' && startsWith(github.ref, 'refs/tags/')) || (github.event_name == 'workflow_dispatch' && inputs.canary == 'none')");
  expect(verify.needs).toEqual(['version', 'build-exe', 'darwin']);
  expect(verify.if).toBe("github.repository == 'cfal/garcon' && ((github.event_name == 'pull_request' && needs.version.outputs.linux_dist != 'false' && needs.version.outputs.darwin_dist != 'false') || (github.event_name == 'push' && github.ref == 'refs/heads/main') || (github.event_name == 'workflow_dispatch' && inputs.canary == 'dry-run'))");
  expect(publish.needs).toEqual(['canary-verify', 'darwin-install', 'rust-dist']);
  expect(publish.if).toBe("always() && needs.canary-verify.result == 'success' && needs.darwin-install.result == 'success' && needs.rust-dist.result == 'success' && " + push);
  expect(publish.steps.at(-2).id).toBe('assets');
  expect(publish.steps.at(-1).if).toBe("always() && steps.assets.outcome == 'success'");
  expect(publish.env).toBeUndefined();
  expect(publish.permissions).toEqual({ contents: 'write' });
  expect(verify.permissions).toEqual({ contents: 'read' });
  expect(verify.env).toBeUndefined();
  expect(publish.concurrency).toEqual({ group: 'garcon-canary-publish', 'cancel-in-progress': false });
  const plan = verify.steps.find(step => step.name === 'Print the publication plan');
  expect(plan.if).toBe("github.event_name == 'workflow_dispatch' && inputs.canary == 'dry-run'");
  expect(plan.env).toEqual({ GH_TOKEN: '${{ github.token }}' });
  const archiveUpload = verify.steps.at(-1);
  expect(archiveUpload.if).toBeUndefined();
  for (const job of [verify, publish]) {
    expect(job['continue-on-error']).toBeUndefined();
    for (const step of job.steps) {
      if (step !== plan && step !== publish.steps.at(-1)) expect(step.if).toBeUndefined();
      expect(step['continue-on-error']).toBeUndefined();
      expect(step.permissions).toBeUndefined();
      if (job === verify && step !== plan) expect(step.env).toBeUndefined();
    }
    expect(job.steps[0].with['persist-credentials']).toBe(false);
  }
  const downloads = job => job.steps.filter(step => step.uses?.startsWith('actions/download-artifact@')).map(step => step.with);
  expect(downloads(verify)).toEqual([
    { name: 'garcon-v${{ needs.version.outputs.version }}-linux-x86_64-glibc', path: 'canary-input/linux-x86_64-glibc' },
    { name: 'garcon-v${{ needs.version.outputs.version }}-linux-x86_64-musl', path: 'canary-input/linux-x86_64-musl' },
    { name: 'garcon-v${{ needs.version.outputs.version }}-darwin-arm64', path: 'canary-input/darwin-arm64' },
  ]);
  expect(verify.steps.filter(step => step.run).map(step => step.run)).toEqual([
    'bun install --frozen-lockfile',
    'bun scripts/prepare-canary.ts canary-input canary-assets',
    'bun scripts/release-canary.js dry-run canary-assets',
  ]);
  expect(archiveUpload.uses).toMatch(/^actions\/upload-artifact@/);
  expect(verify.steps.filter(step => step.uses?.startsWith('actions/upload-artifact@'))).toEqual([archiveUpload]);
  expect(archiveUpload.with).toMatchObject({ name: 'canary-verified-assets', path: 'canary-assets/' });
  expect(downloads(publish)).toEqual([{ name: 'canary-verified-assets', path: 'canary-assets' }]);
  expect(publish.steps.map(step => step.run ?? step.uses.split('@')[0])).toEqual([
    'actions/checkout', 'oven-sh/setup-bun', 'actions/download-artifact', 'bun scripts/release-canary.js publish canary-assets',
  ]);
});

test('publisher only updates the existing Canary, its tag and its assets after inspection', () => {
  const script = readFileSync(resolve(import.meta.dir, '../release-canary.js'), 'utf8');
  const inspected = script.indexOf('if (refusal) throw new Error(refusal);');
  expect(inspected).toBeGreaterThan(script.indexOf('await planCanary(github, options)'));
  const mutations = [...script.matchAll(/request\(\s*([^,\n]+),\s*\{\s*method:\s*'(POST|PATCH|PUT|DELETE)'|\bgithub\.upload\(/g)];
  expect([...script.matchAll(/\bfetch\(/g)]).toHaveLength(2);
  expect(script.indexOf('export function githubClient(')).toBeLessThan(script.indexOf('fetch('));
  expect(script.lastIndexOf('fetch(')).toBeLessThan(script.indexOf('async function listAll('));
  expect(mutations.every(match => match.index > inspected && match.index < script.indexOf('async function main('))).toBe(true);
  expect(mutations.map(([text, path, method]) => method ? `${method} ${path}` : text)).toEqual([
    'DELETE `releases/assets/${prior.id}`',
    'github.upload(',
    'PATCH `git/refs/tags/${tag}`',
    'DELETE `releases/assets/${current.id}`',
    'PATCH `releases/assets/${staged.id}`',
    'PATCH `releases/${releaseId}`',
    'DELETE `releases/assets/${asset.id}`',
  ]);
  expect(script.indexOf('const live = await inspectRelease')).toBeLessThan(mutations[2].index);
  expect(script.indexOf('await verifyCanaryAssets(directory, archives);')).toBeLessThan(script.indexOf('await inspectRelease('));
});

function expectPublisherProcesses(source) {
  const tree = ts.createSourceFile('release-canary.js', source, ts.ScriptTarget.Latest, true);
  expect(tree.statements.filter(ts.isImportDeclaration).map(node => node.getText(tree))).toEqual([
    "import { lstat } from 'node:fs/promises';",
    "import { join } from 'node:path';",
    "import { canaryArchives, checksumName, verifyCanaryAssets } from './canary-assets.js';",
    "import { sha256File } from './rust-packaging.js';",
  ]);
  const commands = [];
  const processPrimitives = [];
  function visit(node) {
    if (ts.isCallExpression(node)) {
      const callee = node.expression.getText(tree);
      if (callee === 'run') {
        expect(node.arguments).toHaveLength(1);
        expect(ts.isArrayLiteralExpression(node.arguments[0])).toBe(true);
        commands.push(node.arguments[0].elements.map(argument => argument.getText(tree)));
      }
      if (['require', 'import', 'process.getBuiltinModule'].includes(callee)) {
        throw new Error(`Unexpected module loader: ${callee}`);
      }
    }
    const property = ts.isPropertyAccessExpression(node) ? node.name.text
      : ts.isElementAccessExpression(node) && ts.isStringLiteral(node.argumentExpression) ? node.argumentExpression.text
        : '';
    if (/^(?:\$|spawn|spawnSync|fork|exec|execSync|execFile|execFileSync)$/.test(property)) {
      processPrimitives.push(node.getText(tree));
    }
    ts.forEachChild(node, visit);
  }
  visit(tree);
  expect(processPrimitives).toEqual(['Bun.spawnSync']);
  const wrapper = tree.statements.find(node => ts.isFunctionDeclaration(node) && node.name?.text === 'run');
  expect(wrapper.getText(tree)).toContain("Bun.spawnSync(args, { stdout: 'pipe', stderr: 'inherit' })");
  expect(commands).toEqual([["'git'", "'rev-parse'", "'HEAD'"]]);
}

test('publisher has exactly the Git process call and no artifact interpreter', () => {
  expectPublisherProcesses(readFileSync(resolve(import.meta.dir, '../release-canary.js'), 'utf8'));
});

test.each([
  ['artifact execution', 'run([join(directory, archives[0])]);'],
  ['tar extraction', 'run(["tar", "-xzf", join(directory, archives[0])]);'],
  ['direct spawnSync', 'Bun.spawnSync(["tar", "-xzf", join(directory, archives[0])]);'],
  ['direct spawn', 'Bun.spawn([join(directory, archives[0])]);'],
  ['Bun shell', 'await Bun.$`tar -xzf ${join(directory, archives[0])}`;'],
  ['bracketed Bun shell', 'await Bun["$"]`tar -xzf ${join(directory, archives[0])}`;'],
  ['smoke import', 'import { smokeCanaryRole } from "./smoke-canary.js";'],
  ['child process import', 'import { execFileSync } from "node:child_process";'],
])('publisher no-exec check rejects planted %s', (_case, plant) => {
  const source = readFileSync(resolve(import.meta.dir, '../release-canary.js'), 'utf8');
  const anchor = 'await verifyCanaryAssets(directory, archives);';
  const planted = plant.startsWith('import ') ? `${plant}\n${source}` : source.replace(anchor, `${anchor}\n  ${plant}`);
  expect(planted).not.toBe(source);
  expect(() => expectPublisherProcesses(planted)).toThrow();
});

test('canary names pin an eight-digit hash and each role has only its own files', () => {
  const archives = canaryArchives('0123456789abcdef0123456789abcdef01234567');
  expect(archives).toEqual([
    `garcon-v${version}-01234567-linux-x86_64-glibc.tar.gz`,
    `garcon-executor-v${version}-01234567-linux-x86_64-glibc.tar.gz`,
    `garcon-v${version}-01234567-linux-x86_64-musl.tar.gz`,
    `garcon-executor-v${version}-01234567-linux-x86_64-musl.tar.gz`,
    `garcon-v${version}-01234567-darwin-arm64.tar.gz`,
    `garcon-executor-v${version}-01234567-darwin-arm64.tar.gz`,
  ]);
  expect(() => canaryArchives('01234567')).toThrow('Expected a full canary commit SHA');
  expect(() => canaryRoleFiles('server')).toThrow('Unknown canary role: server');
  expect(canaryRoleFiles('controller')).toEqual(['LICENSE', 'bin/garcon-cli',
    'bin/garcon-controller', 'bin/garcon-executor',
    'bin/garcon-web.tar', 'canary-manifest.json', 'garcon-cli.sha256', 'garcon-controller.sha256',
    'garcon-executor.sha256']);
  expect(canaryRoleFiles('executor')).toEqual(['LICENSE', 'bin/garcon-cli',
    'bin/garcon-executor',
    'canary-manifest.json', 'garcon-cli.sha256', 'garcon-executor.sha256']);
});

test('the publishing verifier rejects missing, extra, or changed assets without opening archives', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'release-canary-assets-'));
  try {
    const archives = canaryArchives('0123456789abcdef0123456789abcdef01234567');
    for (const archive of archives) await writeFile(join(directory, archive), archive);
    await expect(verifyCanaryAssets(directory, archives)).rejects.toThrow('expected inventory');
    await writeFile(join(directory, 'SHA256SUMS'), await canaryChecksums(directory, archives));
    await verifyCanaryAssets(directory, archives);
    await writeFile(join(directory, 'stale.tar.gz'), 'obsolete');
    await expect(verifyCanaryAssets(directory, archives)).rejects.toThrow('expected inventory');
    await rm(join(directory, 'stale.tar.gz'));
    await writeFile(join(directory, archives[0]), 'changed');
    await expect(verifyCanaryAssets(directory, archives)).rejects.toThrow('does not match the 6 archives');
  } finally { await rm(directory, { recursive: true, force: true }); }
});

test('canary staging and extraction enforce all role files and their metadata', async () => {
  const dir = await mkdtemp(join(tmpdir(), 'canary-role-assets-'));
  try {
    const commit = '0123456789abcdef0123456789abcdef01234567';
    const bundle = join(dir, 'bundle');
    const bin = join(bundle, 'bin');
    await mkdir(bin, { recursive: true });
    await writeFile(join(bundle, 'bin/garcon-web.tar'), 'archive');
    for (const role of ['controller', 'executor', 'cli']) await writeFile(join(bin, `garcon-${role}`), role);

    for (const [platform, target, linkage] of [
      ['linux-x86_64-glibc', 'x86_64-unknown-linux-gnu', 'static'],
      ['linux-x86_64-musl', 'x86_64-unknown-linux-musl', 'static'],
      ['darwin-arm64', 'aarch64-apple-darwin', 'dynamic'],
    ]) {
      for (const role of ['controller', 'executor']) {
        const archive = join(dir, `${platform}-${role}.tar.gz`);
        const extracted = await packageCanaryRole({ role, commit, bundle, platform, archive, scratch: dir });
        if (role === 'controller') {
          const web = join(extracted, 'bin/garcon-web.tar');
          expect(await readFile(web, 'utf8')).toBe('archive');
          expect((await lstat(web)).mode & 0o111).toBe(0);
        }
        const manifest = JSON.parse(await readFile(join(extracted, 'canary-manifest.json'), 'utf8'));
        expect(manifest).toMatchObject({ version, commit, role, target, linkage });
        const sums = canaryRoleFiles(role).filter(file => file.endsWith('.sha256'));
        const check = Bun.spawnSync(['sha256sum', '--check', '--strict', ...sums], { cwd: extracted });
        expect(check.exitCode, check.stderr.toString()).toBe(0);
        const list = Bun.spawnSync(['tar', '-tzf', archive], { stdout: 'pipe' });
        expect(list.exitCode).toBe(0);
        expect(list.stdout.toString().trim().split('\n')).toEqual(canaryRoleFiles(role));
      }
    }

    for (const [name, plant, error] of [
      ['missing-executor', stage => rm(join(stage, 'bin/garcon-executor')), 'inventory differs'],
      ['missing-license', stage => rm(join(stage, 'LICENSE')), 'inventory differs'],
      ['missing-web-file', stage => rm(join(stage, 'bin/garcon-web.tar')), 'inventory differs'],
      ['extra-role-binary', stage => writeFile(join(stage, 'bin/garcon-stray'), 'stray'), 'inventory differs'],
      ['empty-web-file', stage => writeFile(join(stage, 'bin/garcon-web.tar'), ''), 'Invalid extracted controller entry'],
      ['wrong-license', stage => writeFile(join(stage, 'LICENSE'), 'wrong license'), 'Invalid controller LICENSE'],
      ['wrong-manifest', async stage => {
        const path = join(stage, 'canary-manifest.json');
        const manifest = JSON.parse(await readFile(path, 'utf8'));
        await writeFile(path, JSON.stringify({ ...manifest, role: 'executor' }));
      }, 'Invalid controller canary manifest'],
    ]) {
      const stage = join(dir, name);
      const archive = join(dir, `${name}.tar.gz`);
      await cp(join(dir, 'linux-x86_64-glibc-controller-extracted'), stage, { recursive: true });
      await plant(stage);
      const tar = Bun.spawnSync(['tar', '-czf', archive, '-C', stage, '.']);
      expect(tar.exitCode).toBe(0);
      await expect(extractCanaryRole(archive, join(dir, `${name}-extracted`), 'controller', commit, 'linux-x86_64-glibc')).rejects.toThrow(error);
    }
  } finally { await rm(dir, { recursive: true, force: true }); }
});

test('canary preparation refuses the wrong checkout before opening build inputs', () => {
  const result = Bun.spawnSync([process.execPath, resolve(import.meta.dir, '../prepare-canary.ts'),
    'absent-input', 'unused-output'], {
    env: { ...process.env, GITHUB_SHA: '0123456789abcdef0123456789abcdef01234567' }, stderr: 'pipe',
  });
  expect(result.exitCode).not.toBe(0);
  expect(result.stderr.toString()).toContain('Checkout does not match the canary build');
});

test('both workflow version boundaries propagate validator failure before publishing outputs', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'release-version-shell-'));
  try {
    const executable = join(directory, 'bun');
    await writeFile(executable, '#!/bin/sh\nprintf "%s\\n" "$@" > "$VALIDATOR_ARGS"\nif [ "$VALIDATOR_EXIT" != 0 ]; then exit "$VALIDATOR_EXIT"; fi\nprintf "0.4.0\\n"\n');
    await chmod(executable, 0o755);
    for (const job of [workflow('build-exe').jobs.version, workflow('docker-publish').jobs.source]) {
      for (const [code, event] of [[0, 'release'], [37, 'release'], [0, 'push'], [37, 'push']]) {
        const output = join(directory, 'output');
        const args = join(directory, 'args');
        await writeFile(output, '');
        const result = Bun.spawnSync(['bash', '-c', job.steps.find(step => step.id === 'version').run], {
          env: { PATH: `${directory}:/usr/bin:/bin`, GITHUB_OUTPUT: output, VALIDATOR_EXIT: String(code),
            VALIDATOR_ARGS: args, GITHUB_REF_TYPE: event === 'release' ? 'tag' : 'branch',
            GITHUB_REF_NAME: event === 'release' ? 'v0.4.0' : 'main', GITHUB_EVENT_NAME: event, RELEASE_TAG: 'v0.4.0' },
          stdout: 'pipe', stderr: 'pipe',
        });
        expect(result.exitCode).toBe(code);
        expect(await readFile(output, 'utf8')).toBe(code ? '' : 'version=0.4.0\n');
        expect(await readFile(args, 'utf8')).toBe(`scripts/release-version.js\n${event === 'release' ? 'v0.4.0\n' : ''}`);
      }
    }
  } finally { await rm(directory, { recursive: true, force: true }); }
});

test('publication workflows pin actions, including source and artifact producers', () => {
  for (const job of [...Object.values(workflow('build-exe').jobs), ...Object.values(workflow('docker-publish').jobs)]) {
    for (const step of (job.steps ?? []).filter(step => step.uses)) {
      if (step.uses === './.github/actions/ci-plan') {
        const action = Bun.YAML.parse(readFileSync(resolve(import.meta.dir, '../../.github/actions/ci-plan/action.yml'), 'utf8'));
        for (const nested of action.runs.steps.filter(item => item.uses)) expect(nested.uses).toMatch(/@[a-f0-9]{40}$/);
      } else expect(step.uses).toMatch(/@[a-f0-9]{40}$/);
    }
  }
});

test('untrusted event values are passed through environment variables, not shell interpolation', () => {
  for (const name of ['build-exe', 'native-app', 'docker-publish']) {
    for (const job of Object.values(workflow(name).jobs)) {
      for (const step of job.steps ?? []) {
        expect(step.run ?? '').not.toMatch(/\$\{\{\s*github\.(?:event\.|ref_name|head_ref)/);
      }
    }
  }
});

test('release inputs exclude the ARM smoke archive', () => {
  const upload = workflow('rust-windows').jobs['linux-aarch64-musl'].steps.at(-1).with;
  for (const input of releaseInputs('0.4.0')) {
    expect(input.artifact).not.toBe(upload.name);
    expect(input.archive).not.toBe(upload.path.split('/').at(-1));
    if (input.kind === 'static-executor') expect(input.archive).toContain('-linux-x86_64-');
  }
});

test('Windows dist smoke is absent from the release allowlist', () => {
  const upload = workflow('rust-windows').jobs['windows-x64-dist'].steps.at(-1).with;
  for (const input of releaseInputs('0.4.0')) {
    expect(input.artifact).not.toBe(upload.name);
    expect(input.archive).not.toBe(upload.path.split('/').at(-1));
    if (input.kind === 'server-bundle') expect(input.archive).toMatch(/-(linux-x86_64-(glibc|musl)|darwin-arm64)\.tar\.gz$/);
  }
});

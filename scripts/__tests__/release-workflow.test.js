import { expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { chmod, cp, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import ts from 'typescript';
import { canaryArchives, canaryChecksums, canaryRoleFiles, verifyCanaryAssets } from '../canary-assets.js';
import { extractCanaryRole, packageCanaryRole } from '../prepare-canary.js';
import { releaseInputs } from '../release-assets.js';

const workflow = name => Bun.YAML.parse(readFileSync(resolve(import.meta.dir, `../../.github/workflows/${name}.yml`), 'utf8'));

test('release assembly depends on same-run server and native gates, with distinct concurrency', () => {
  const build = workflow('build-exe');
  const native = workflow('native-app');
  expect(build.jobs['build-exe'].needs).toEqual(['version', 'canary-gate']);
  expect(build.jobs.native.uses).toBe('./.github/workflows/native-app.yml');
  expect(build.jobs.native.secrets).toBeUndefined();
  expect(build.jobs.assemble.needs).toEqual(['version', 'build-exe', 'native']);
  expect(build.jobs.release.needs).toBe('assemble');
  expect(build.jobs.release.if).toBe("github.event_name == 'push' && startsWith(github.ref, 'refs/tags/')");
  expect(Object.hasOwn(native.on, 'workflow_call')).toBe(true);
  expect(native.on.push.tags).toBeUndefined();
  expect(build.concurrency.group).toStartWith('build-exe-${{ github.ref }}');
  expect(native.concurrency.group).toBe('native-app-${{ github.ref }}');
  for (const value of [build, native]) {
    expect(value.permissions).toEqual({ contents: 'read' });
    expect(value.concurrency['cancel-in-progress']).toBe("${{ github.event_name == 'pull_request' }}");
  }
  const download = build.jobs.assemble.steps.find(step => step.name === 'Download same-run payloads');
  expect(download.with.pattern).toBe('garcon-*');
  expect(download.with['merge-multiple']).toBe(false);
  expect(download.with['run-id']).toBeUndefined();
});

test('the release job smokes and uploads exactly the Linux Rust release inputs', () => {
  const steps = workflow('build-exe').jobs['build-exe'].steps;
  const uploads = steps.filter(step => step.uses?.startsWith('actions/upload-artifact@'))
    .map(step => step.with.name.replace('${{ env.PACKAGE_VERSION }}', '0.4.0'));
  expect(uploads).toEqual(releaseInputs('0.4.0').filter(entry => !entry.target).map(entry => entry.artifact));
  const commands = steps.map(step => step.run ?? '');
  expect(commands.join('\n')).not.toMatch(/--original|smoke-exe|windows/i);
  const index = command => commands.indexOf(command);
  const verify = steps.find(step => step.name === 'Verify the static Linux executor');
  expect(verify['working-directory']).toBe('dist/rust-static-executor');
  expect(verify.run).toContain('sha256sum --check --strict garcon-executor-linux-x86_64-musl.sha256');
  expect(verify.run).toContain('readelf -lW -dW garcon-executor-linux-x86_64-musl');
  const order = [index('bun run build-exe:compile'), index('bun run build-exe:smoke'),
    index('bun scripts/build-exe.js --static-executor'), steps.indexOf(verify)];
  expect(order.every(value => value >= 0)).toBe(true);
  expect([...order].sort((a, b) => a - b)).toEqual(order);
  const firstUpload = steps.findIndex(step => step.uses?.startsWith('actions/upload-artifact@'));
  expect(Math.max(...order)).toBeLessThan(firstUpload);
  const bundleUpload = steps.find(step => step.with?.path === 'dist/rust/');
  expect(bundleUpload.with['include-hidden-files']).toBe(true);
  expect(bundleUpload.with['if-no-files-found']).toBe('error');
  const cache = steps.find(step => step.uses?.startsWith('Swatinem/rust-cache@'));
  expect(cache.if).toBe("${{ !startsWith(github.ref, 'refs/tags/') }}");
  expect(cache.with?.workspaces).toBeUndefined();
  expect(steps.indexOf(cache)).toBeGreaterThan(steps.findIndex(step => step.run?.includes('rustup toolchain install')));
  expect(steps.indexOf(cache)).toBeLessThan(steps.findIndex(step => step.run === 'bun run build-exe:compile'));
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

const publishEvents = "(github.event_name == 'schedule' || (github.event_name == 'workflow_dispatch' && inputs.canary == 'publish'))";

function topLevelConjuncts(expression) {
  const parts = [];
  let depth = 0;
  let start = 0;
  for (let index = 0; index < expression.length; index++) {
    if (expression[index] === '(') depth++;
    else if (expression[index] === ')') depth--;
    else if (depth === 0 && expression.startsWith('&&', index)) {
      parts.push(expression.slice(start, index).trim());
      start = index + 2;
    }
  }
  return [...parts, expression.slice(start).trim()];
}

function expectPublisherCondition(condition) {
  expect(topLevelConjuncts(condition).sort()).toEqual([
    "needs.canary-gate.outputs.canary == 'publish'",
    publishEvents,
    "github.ref == 'refs/heads/main'",
    "github.repository == 'cfal/garcon'",
  ].sort());
}

test.each([
  ['the event predicate removed', condition => condition.replace(`&& ${publishEvents}`, '')],
  ['the event predicate widened to push', condition => condition.replace("'schedule'", "'push'")],
  ['the gate output as an alternative', condition => condition.replace("'publish' &&", "'publish' ||")],
])('publisher condition check rejects %s', (_case, plant) => {
  const condition = workflow('build-exe').jobs.canary.if;
  expectPublisherCondition(condition);
  const planted = plant(condition);
  expect(planted).not.toBe(condition);
  expect(() => expectPublisherCondition(planted)).toThrow();
});

test('canary publication runs only on the schedule or a publish dispatch, behind a read-only gate', () => {
  const build = workflow('build-exe');
  const gate = build.jobs['canary-gate'];
  const musl = build.jobs['canary-musl'];
  const verify = build.jobs['canary-verify'];
  const publish = build.jobs.canary;
  expect(Object.keys(build.on).sort()).toEqual(['pull_request', 'push', 'schedule', 'workflow_dispatch']);
  expect(build.on.push).toEqual({ branches: ['main'], tags: ['v*'] });
  expect(build.on.schedule).toEqual([{ cron: '17 6 * * *' }]);
  expect(Object.keys(build.on.workflow_dispatch.inputs)).toEqual(['canary']);
  expect(build.on.workflow_dispatch.inputs.canary).toMatchObject({
    type: 'choice', options: ['none', 'dry-run', 'publish'], default: 'none',
  });
  expect(build.concurrency).toEqual({
    group: "build-exe-${{ github.ref }}${{ (github.event_name == 'schedule' || inputs.canary == 'publish') && '-canary' || '' }}",
    'cancel-in-progress': '${{ github.event_name == \'pull_request\' }}',
  });
  expect(gate.needs).toBeUndefined();
  expect(gate.if).toBeUndefined();
  expect(gate.permissions).toEqual({ contents: 'read' });
  expect(gate.outputs).toEqual({ build: '${{ steps.decide.outputs.build }}', canary: '${{ steps.decide.outputs.canary }}' });
  expect(gate.steps.map(step => step.run ?? step.uses.split('@')[0])).toEqual([
    'actions/checkout', 'oven-sh/setup-bun', 'bun scripts/release-canary.js gate',
  ]);
  expect(gate.steps.at(-1)).toMatchObject({ id: 'decide', env: { GH_TOKEN: '${{ github.token }}', CANARY_MODE: '${{ inputs.canary }}' } });
  expect(build.jobs.version.needs).toBeUndefined();
  expect(build.jobs['build-exe'].needs).toEqual(['version', 'canary-gate']);
  expect(build.jobs['build-exe'].if).toBe("needs.canary-gate.outputs.build == 'true'");
  expect(build.jobs.native.if).toBe("(github.event_name == 'push' && startsWith(github.ref, 'refs/tags/')) || (github.event_name == 'workflow_dispatch' && inputs.canary == 'none')");
  expect(build.jobs.assemble.needs).toEqual(['version', 'build-exe', 'native']);
  expect(musl.needs).toBe('canary-gate');
  expect(musl.if).toBe("needs.canary-gate.outputs.canary != 'none'");
  expect(verify.needs).toEqual(['version', 'build-exe', 'canary-gate', 'canary-musl']);
  expect(verify.if).toBe(musl.if);
  expect(publish.needs).toEqual(['canary-gate', 'canary-verify']);
  expectPublisherCondition(publish.if);
  for (const job of Object.values(build.jobs)) expect(JSON.stringify(job)).not.toContain("github.event_name == 'push' && github.ref == 'refs/heads/main'");
  expect(publish.permissions).toEqual({ contents: 'write' });
  expect(musl.permissions).toEqual({ contents: 'read' });
  expect(verify.permissions).toEqual({ contents: 'read' });
  expect(musl.env).toBeUndefined();
  expect(verify.env).toBeUndefined();
  expect(publish.concurrency).toEqual({ group: 'garcon-canary-publish', 'cancel-in-progress': false });
  const plan = verify.steps.find(step => step.name === 'Print the publication plan');
  expect(plan.if).toBe("github.event_name == 'workflow_dispatch' && inputs.canary == 'dry-run'");
  expect(plan.env).toEqual({ GH_TOKEN: '${{ github.token }}' });
  const archiveUpload = verify.steps.at(-1);
  expect(archiveUpload.if).toBe("needs.canary-gate.outputs.canary == 'publish'");
  for (const job of [gate, musl, verify, publish]) {
    expect(job['continue-on-error']).toBeUndefined();
    for (const step of job.steps) {
      if (step !== plan && step !== archiveUpload) expect(step.if).toBeUndefined();
      expect(step['continue-on-error']).toBeUndefined();
      expect(step.permissions).toBeUndefined();
      if (job === verify && step !== plan) expect(step.env).toBeUndefined();
    }
    expect(job.steps[0].with['persist-credentials']).toBe(false);
  }
  const downloads = job => job.steps.filter(step => step.uses?.startsWith('actions/download-artifact@')).map(step => step.with);
  expect(downloads(verify)).toEqual([
    { name: 'garcon-v${{ needs.version.outputs.version }}-linux-x64', path: 'canary-input/bundle' },
    { name: 'canary-musl-binaries', path: 'canary-input/musl' },
  ]);
  const muslBuild = musl.steps.find(step => step.name === 'Build the four static binaries');
  expect(muslBuild.run).toBe('cargo +1.99.1 build --locked --profile dist --target x86_64-unknown-linux-musl --bin garcon-server --bin garcon-controller --bin garcon-executor --bin garcon-cli');
  expect(musl.steps.some(step => step.uses?.startsWith('Swatinem/rust-cache@'))).toBe(true);
  expect(musl.steps.at(-1).with.name).toBe('canary-musl-binaries');
  expect(musl.steps.at(-1).with.path.trimEnd().split('\n')).toEqual(['server', 'controller', 'executor', 'cli']
    .map(role => `target/x86_64-unknown-linux-musl/dist/garcon-${role}`));
  expect(verify.steps.filter(step => step.run).map(step => step.run)).toEqual([
    'bun install --frozen-lockfile',
    'bun scripts/prepare-canary.ts canary-input/bundle canary-input/musl canary-assets',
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

test('canary inspects before any mutation and replaces the release in the pinned order', () => {
  const script = readFileSync(resolve(import.meta.dir, '../release-canary.js'), 'utf8');
  const start = script.indexOf('export async function publishCanary(');
  const end = script.indexOf('async function main(');
  const inspected = /const \{ published, previous, drafts, refusal \} = await inspectCanary\(github, commit\);\s*if \(refusal\) throw new Error\(refusal\);/.exec(script);
  expect(inspected.index).toBeGreaterThan(start);
  const mutations = [...script.matchAll(/request\(\s*([^,\n]+),\s*\{\s*method:\s*'(POST|PATCH|PUT|DELETE)'|\bgithub\.upload\(/g)];
  expect([...script.matchAll(/\bfetch\(/g)]).toHaveLength(2);
  expect(script.indexOf('export function githubClient(')).toBeLessThan(script.indexOf('fetch('));
  expect(script.lastIndexOf('fetch(')).toBeLessThan(script.indexOf('async function listAll('));
  expect(mutations.every(match => match.index > inspected.index + inspected[0].length && match.index < end)).toBe(true);
  expect(mutations.map(([text, path, method]) => method ? `${method} ${path}` : text)).toEqual([
    'DELETE `releases/${leftover.id}`',
    "POST 'releases'",
    'github.upload(',
    'DELETE `releases/${published.id}`',
    "POST 'git/refs'",
    'PATCH `git/refs/tags/${tag}`',
    'PATCH `releases/${draft.id}`',
  ]);
  expect(script.slice(mutations[1].index, mutations[2].index)).toContain('...metadata, draft: true, target_commitish: commit,');
  const verified = script.indexOf('await verifyUploads(github, draft, directory, expected);');
  expect(verified).toBeGreaterThan(mutations[2].index);
  expect(verified).toBeLessThan(mutations[3].index);
  expect(script.slice(mutations.at(-1).index)).toContain('...metadata, draft: false, body: releaseBody(commit, runId, now().toISOString()),');
  expect(script.slice(start).indexOf('await verifyCanaryAssets(directory, archives);'))
    .toBeLessThan(script.slice(start).indexOf('await inspectCanary('));
  expect(script).toContain("const metadata = { tag_name: tag, name: 'Canary', prerelease: true, make_latest: 'false' };");
});

function expectPublisherProcesses(source) {
  const tree = ts.createSourceFile('release-canary.js', source, ts.ScriptTarget.Latest, true);
  expect(tree.statements.filter(ts.isImportDeclaration).map(node => node.getText(tree))).toEqual([
    "import { appendFile, lstat } from 'node:fs/promises';",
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
    'garcon-server-linux_x86_64-01234567-musl.tar.gz',
    'garcon-controller-linux_x86_64-01234567-musl.tar.gz',
    'garcon-executor-linux_x86_64-01234567-musl.tar.gz',
  ]);
  expect(() => canaryArchives('01234567')).toThrow('Expected a full canary commit SHA');
  const bundle = ['bin/garcon-server', 'bin/garcon-controller', 'bin/garcon-executor', 'bin/garcon-cli', 'SHA256SUMS',
    'web/build/index.html', 'web/build/_app/build.js', 'orphan'];
  expect(canaryRoleFiles('server', bundle)).toEqual(['LICENSE', 'bin/garcon-cli', 'bin/garcon-server',
    'canary-manifest.json', 'web/build/_app/build.js', 'web/build/index.html']);
  expect(canaryRoleFiles('controller', bundle)).toEqual(['LICENSE', 'bin/garcon-cli', 'bin/garcon-controller',
    'bin/garcon-executor', 'canary-manifest.json', 'web/build/_app/build.js', 'web/build/index.html']);
  expect(canaryRoleFiles('executor', bundle)).toEqual(['LICENSE', 'bin/garcon-cli', 'bin/garcon-executor',
    'canary-manifest.json', 'garcon-executor.sha256']);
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
    await expect(verifyCanaryAssets(directory, archives)).rejects.toThrow('does not match the three archives');
  } finally { await rm(directory, { recursive: true, force: true }); }
});

test('canary staging and extraction enforce all role files and their metadata', async () => {
  const dir = await mkdtemp(join(tmpdir(), 'canary-role-assets-'));
  try {
    const commit = '0123456789abcdef0123456789abcdef01234567';
    const bundle = join(dir, 'bundle');
    const musl = join(dir, 'musl');
    const inputs = ['web/build/index.html', 'web/build/app.js', 'web/build/other.css'];
    await mkdir(join(bundle, 'web/build'), { recursive: true });
    await mkdir(musl);
    for (const file of inputs) await writeFile(join(bundle, file), file);
    for (const role of ['server', 'controller', 'executor', 'cli']) await writeFile(join(musl, `garcon-${role}`), role);

    for (const role of ['server', 'controller', 'executor']) {
      const archive = join(dir, `${role}.tar.gz`);
      await packageCanaryRole({ role, commit, bundle, musl, inputs, archive, scratch: dir });
      const list = Bun.spawnSync(['tar', '-tzf', archive], { stdout: 'pipe' });
      expect(list.exitCode).toBe(0);
      expect(list.stdout.toString().trim().split('\n')).toEqual(canaryRoleFiles(role, inputs));
    }

    for (const [name, plant, error] of [
      ['missing-license', stage => rm(join(stage, 'LICENSE')), 'inventory differs'],
      ['missing-web-file', stage => rm(join(stage, 'web/build/other.css')), 'inventory differs'],
      ['extra-role-binary', stage => writeFile(join(stage, 'bin/garcon-server'), 'server'), 'inventory differs'],
      ['empty-web-file', stage => writeFile(join(stage, 'web/build/other.css'), ''), 'Invalid extracted controller entry'],
      ['wrong-license', stage => writeFile(join(stage, 'LICENSE'), 'wrong license'), 'Invalid controller LICENSE'],
      ['wrong-manifest', async stage => {
        const path = join(stage, 'canary-manifest.json');
        const manifest = JSON.parse(await readFile(path, 'utf8'));
        await writeFile(path, JSON.stringify({ ...manifest, role: 'executor' }));
      }, 'Invalid controller canary manifest'],
    ]) {
      const stage = join(dir, name);
      const archive = join(dir, `${name}.tar.gz`);
      await cp(join(dir, 'controller-extracted'), stage, { recursive: true });
      await plant(stage);
      const tar = Bun.spawnSync(['tar', '-czf', archive, '-C', stage, '.']);
      expect(tar.exitCode).toBe(0);
      await expect(extractCanaryRole(archive, join(dir, `${name}-extracted`), 'controller', inputs, commit)).rejects.toThrow(error);
    }
  } finally { await rm(dir, { recursive: true, force: true }); }
});

test('canary preparation refuses the wrong checkout before opening build inputs', () => {
  const result = Bun.spawnSync([process.execPath, resolve(import.meta.dir, '../prepare-canary.ts'),
    'absent-input-bundle', 'absent-input-musl', 'unused-output'], {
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
    for (const step of (job.steps ?? []).filter(step => step.uses)) expect(step.uses).toMatch(/@[a-f0-9]{40}$/);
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

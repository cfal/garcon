import { expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { chmod, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { releaseInputs } from '../release-assets.js';

const workflow = name => Bun.YAML.parse(readFileSync(resolve(import.meta.dir, `../../.github/workflows/${name}.yml`), 'utf8'));

test('release assembly depends on same-run server and native gates, with distinct concurrency', () => {
  const build = workflow('build-exe');
  const native = workflow('native-app');
  expect(build.jobs['build-exe'].needs).toBe('version');
  expect(build.jobs.native.uses).toBe('./.github/workflows/native-app.yml');
  expect(build.jobs.native.secrets).toBeUndefined();
  expect(build.jobs.assemble.needs).toEqual(['version', 'build-exe', 'native']);
  expect(build.jobs.release.needs).toBe('assemble');
  expect(build.jobs.release.if).toBe("github.event_name == 'push' && startsWith(github.ref, 'refs/tags/')");
  expect(Object.hasOwn(native.on, 'workflow_call')).toBe(true);
  expect(native.on.push.tags).toBeUndefined();
  expect(build.concurrency.group).toBe('build-exe-${{ github.ref }}');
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

test('canary publication is serialized and limited to a successful canonical main build', () => {
  const build = workflow('build-exe');
  const publish = build.jobs.canary;
  const plan = build.jobs['canary-dry-run'];
  expect(Object.keys(build.on).sort()).toEqual(['pull_request', 'push', 'workflow_dispatch']);
  expect(build.on.push).toEqual({ branches: ['main'], tags: ['v*'] });
  expect(publish.if).toBe("github.event_name == 'push' && github.ref == 'refs/heads/main' && github.repository == 'cfal/garcon'");
  expect(publish.permissions).toEqual({ contents: 'write' });
  expect(publish.concurrency).toEqual({ group: 'garcon-canary-publish', 'cancel-in-progress': false });
  expect(plan.if).toBe("github.event_name == 'workflow_dispatch' && inputs.canary_dry_run && github.repository == 'cfal/garcon'");
  expect(plan.permissions).toEqual({ contents: 'read' });
  expect(build.on.workflow_dispatch.inputs.canary_dry_run).toMatchObject({ type: 'boolean', default: false });
  for (const job of [publish, plan]) {
    expect(job.needs).toEqual(['version', 'build-exe']);
    expect(job['continue-on-error']).toBeUndefined();
    for (const step of job.steps) {
      expect(step.if).toBeUndefined();
      expect(step['continue-on-error']).toBeUndefined();
      expect(step.permissions).toBeUndefined();
    }
    expect(job.steps[0].with['persist-credentials']).toBe(false);
    const inputs = job.steps.filter(step => step.uses?.startsWith('actions/download-artifact@'));
    expect(inputs.map(step => step.with)).toEqual([
      { name: 'garcon-v${{ needs.version.outputs.version }}-linux-x64', path: 'canary-input/bundle' },
      { name: 'garcon-executor-v${{ needs.version.outputs.version }}-linux-x86_64-musl', path: 'canary-input/executor' },
    ]);
  }
  expect(publish.steps.at(-1).run).toBe('bun scripts/release-canary.js publish canary-input/bundle canary-input/executor');
  expect(plan.steps.at(-1).run).toBe('bun scripts/release-canary.js dry-run canary-input/bundle canary-input/executor');
});

test('canary checks main before any mutation and moves the tag only after the assets', () => {
  const script = readFileSync(resolve(import.meta.dir, '../release-canary.js'), 'utf8');
  const guard = /const main = await api\('git\/ref\/heads\/main'\);[\s\S]*?if \(main\.object\.sha !== GITHUB_SHA\) \{\s*console\.log\([^\n]+\);\s*return;\s*\}/.exec(script);
  expect(guard).not.toBeNull();
  // Bind both REST operations and the CLI uploader, including its invocation sites.
  const mutations = [...script.matchAll(/api\(\s*([^,\n]+),\s*\{\s*method:\s*'(POST|PATCH|PUT|DELETE)'|run\(\s*\[\s*'gh'\s*,\s*'release'\s*,\s*'([^']+)'|\bupload\(([^)]*)\)/g)];
  expect(mutations.filter(match => match[2]).length).toBe([...script.matchAll(/method:\s*['"](?:POST|PATCH|PUT|DELETE)['"]/g)].length);
  expect(mutations.every(match => match.index >= guard.index + guard[0].length)).toBe(true);
  expect(mutations.map(([, path, method, command, inputs]) =>
    method ? `${method} ${path}` : command ? `gh release ${command}` : `upload ${inputs}`)).toEqual([
    "POST 'releases'",
    'PATCH `releases/${current.id}`',
    'gh release upload',
    'upload bundleName, executorName',
    'upload checksumName',
    'DELETE `releases/assets/${asset.id}`',
    "POST 'git/refs'",
    'PATCH `git/refs/tags/${tag}`',
    'PATCH `releases/${current.id}`',
  ]);
  expect(script.slice(mutations[0].index, mutations[1].index)).toContain('body: pendingNotice, draft: true');
  expect(script.slice(mutations[1].index, mutations[2].index)).toContain('[pendingNotice, current.body]');
  expect(script.slice(mutations.at(-1).index)).toContain('draft: false, body: releaseBody(new Date().toISOString())');
  const inventory = script.indexOf("throw new Error('Canary release is missing an expected asset");
  expect(inventory).toBeGreaterThan(mutations[5].index);
  expect(inventory).toBeLessThan(mutations[6].index);
  expect(script).toContain("prerelease: true,\n      make_latest: 'false'");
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

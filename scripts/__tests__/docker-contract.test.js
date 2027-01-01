import { beforeAll, describe, expect, test } from 'bun:test';
import { readFile, readdir } from 'node:fs/promises';
import path from 'node:path';
import { FX_CLI_RELEASE } from '../install-fx-cli.ts';

const repositoryRoot = path.resolve(import.meta.dir, '../..');
const provisionedAgents = {
  amp: 'https://ampcode.com/install.sh',
  antigravity: 'https://antigravity.google/cli/install.sh',
  claude: 'https://claude.ai/install.sh',
  codex: '"@openai/codex@${CODEX_VERSION}"',
  cursor: 'https://cursor.com/install',
  factory: 'https://app.factory.ai/cli',
  fx: `https://github.com/vercel-labs/fx/releases/download/v${FX_CLI_RELEASE.version}/fx-linux-`,
  opencode: 'npm install -g "opencode-ai@${OPENCODE_VERSION}"',
  pi: '"@earendil-works/pi-coding-agent@${PI_VERSION}"',
  shell: '/bin/bash',
};
const persistedPaths = [
  '/home/garcon/.agents',
  '/home/garcon/.claude',
  '/home/garcon/.codex',
  '/home/garcon/.config',
  '/home/garcon/.cursor',
  '/home/garcon/.factory',
  '/home/garcon/.fx',
  '/home/garcon/.garcon',
  '/home/garcon/.gemini',
  '/home/garcon/.local/share/amp',
  '/home/garcon/.local/share/opencode',
  '/home/garcon/.local/state/opencode',
  '/home/garcon/.pi',
  '/home/garcon/.ssh',
];

let dockerfile;
let composeFile;
let executorComposeFile;
let dockerGuide;
let dockerignore;
let dockerPublishWorkflow;
let rootPackage;
let integrationPackage;
let opencodeSdkClient;
let opencodeSupervisor;

beforeAll(async () => {
  [
    dockerfile,
    composeFile,
    executorComposeFile,
    dockerGuide,
    dockerignore,
    dockerPublishWorkflow,
    rootPackage,
    integrationPackage,
    opencodeSdkClient,
    opencodeSupervisor,
  ] = await Promise.all([
    readFile(path.join(repositoryRoot, 'Dockerfile'), 'utf8'),
    readFile(path.join(repositoryRoot, 'docker-compose.yml'), 'utf8'),
    readFile(path.join(repositoryRoot, 'docker-compose.executor.yml'), 'utf8'),
    readFile(path.join(repositoryRoot, 'docs/docker.md'), 'utf8'),
    readFile(path.join(repositoryRoot, '.dockerignore'), 'utf8'),
    readFile(path.join(repositoryRoot, '.github/workflows/docker-publish.yml'), 'utf8'),
    readFile(path.join(repositoryRoot, 'package.json'), 'utf8').then(JSON.parse),
    readFile(path.join(repositoryRoot, 'integration-tests/package.json'), 'utf8').then(JSON.parse),
    readFile(path.join(repositoryRoot, 'crates/garcon-agent-opencode/src/sdk_client.rs'), 'utf8'),
    readFile(path.join(repositoryRoot, 'integration-tests/support/opencode-process-supervisor.ts'), 'utf8'),
  ]);
});

describe('Docker contract', () => {
  test('stages exactly the active workspace manifests before the frozen install', () => {
    const installLayer = dockerfile.slice(0, dockerfile.indexOf('RUN bun install --frozen-lockfile'));
    expect([...installLayer.matchAll(/^COPY (\S+\/package\.json) (\S+)$/gm)].map(match => match[0]).sort())
      .toEqual(rootPackage.workspaces.map(workspace => `COPY ${workspace}/package.json ${workspace}/`).sort());
  });

  test('excludes native client tooling from the server image install', () => {
    expect(dockerfile).toContain("RUN bun install --frozen-lockfile --filter '!garcon-native'");
  });

  test('ships the native binaries and web build without Bun or the TypeScript server', () => {
    const stages = dockerfile.split(/^FROM /m);
    const copies = stage => [...stage.matchAll(/^COPY .+$/gm)].map(match => match[0]);
    const base = stages.find(stage => stage.startsWith('${NODE_IMAGE} AS base\n')) ?? '';
    const runtime = stages.at(-1) ?? '';
    expect(runtime.startsWith('base AS runtime\n')).toBe(true);
    expect(copies(base)).toEqual([]);
    expect(copies(runtime)).toEqual([
      'COPY --from=build --chmod=0644 /app/garcon-web.tar /usr/local/bin/garcon-web.tar',
      'COPY --from=rust-build /app/dist/rust/bin/ /usr/local/bin/',
    ]);
    expect(runtime).toContain('RUN garcon-cli --help > /dev/null && garcon-controller --licenses > /dev/null && garcon-executor --licenses > /dev/null');
    expect(runtime).not.toContain('GARCON_WEB_BUILD_DIR');
    expect(runtime).not.toContain('GARCON_WEB_BUILD_FILE');
    const build = stages.find(stage => stage.startsWith('--platform=$BUILDPLATFORM ${BUN_IMAGE} AS build\n')) ?? '';
    expect(copies(build.slice(build.indexOf('RUN bun install')))).toEqual([
      'COPY contract/ contract/', 'COPY scripts/ scripts/', 'COPY web/ web/',
    ]);
    expect(build).toContain('RUN bun run build && test -s garcon-web.tar');
    expect(dockerfile).not.toContain('ENTRYPOINT');
    expect(dockerfile).not.toContain('docker/garcon-cli');
  });

  test('builds the Rust stage on the build platform from Rust inputs only', () => {
    const stages = dockerfile.split(/^FROM /m);
    const rustBuild = stages.find(stage => stage.startsWith('--platform=$BUILDPLATFORM ${RUST_IMAGE} AS rust-build\n')) ?? '';
    expect([...rustBuild.matchAll(/^COPY .+$/gm)].map(match => match[0])).toEqual([
      'COPY Cargo.toml Cargo.lock rust-toolchain.toml clippy.toml THIRD_PARTY_NOTICES.txt ./',
      'COPY crates/ crates/',
    ]);
    expect(rustBuild).not.toMatch(/\bbun\b/);
    expect(rustBuild).toMatch(/^ARG CARGO_BUILD_JOBS$/m);
    expect(rustBuild).toContain('CARGO_BUILD_TARGET=aarch64-unknown-linux-gnu');
    expect(rustBuild).toContain('CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc');
    expect(rustBuild).toContain('cargo build --locked --profile dist --bin garcon-controller --bin garcon-executor --bin garcon-cli');
    expect(rustBuild).toContain('install "$bin/garcon-controller" "$bin/garcon-executor" "$bin/garcon-cli" dist/rust/bin/');
  });

  test('provides a standalone worker with independent persistent state and no public listener', () => {
    const controller = Bun.YAML.parse(composeFile);
    const worker = Bun.YAML.parse(executorComposeFile);
    expect(Object.keys(worker.services)).toEqual(['executor']);
    const service = worker.services.executor;
    expect(service.command).toEqual(['garcon-executor', '--project-base-dir', '/projects']);
    expect(service.image).toBe(controller.services.garcon.image);
    expect(service.build).toEqual(controller.services.garcon.build);
    expect(service.init).toBe(true);
    expect(service.restart).toBe('unless-stopped');
    expect(service.ports).toBeUndefined();
    expect(service.environment).toEqual({ GARCON_RUNTIME: 'executor' });
    expect(service.env_file).toEqual([{ path: '${GARCON_EXECUTOR_ENV_FILE:-./executor.env}', format: 'raw' }]);
    const workerMounts = service.volumes.filter(value => value.includes(':/home/garcon/'));
    expect(workerMounts.map(value => value.slice(value.indexOf(':') + 1)).sort()).toEqual([...persistedPaths].sort());
    for (const mount of workerMounts) {
      const volume = mount.split(':')[0];
      expect(Object.keys(worker.volumes)).toContain(volume);
      expect(Object.keys(controller.volumes)).not.toContain(volume);
    }
    expect(service.volumes.at(-1)).toBe(controller.services.garcon.volumes.at(-1));
    expect(controller.services.garcon.environment.GARCON_PUBLIC_URL).toBe('${GARCON_PUBLIC_URL:-}');
    expect(controller.services.garcon.environment.GARCON_BASE_PATH).toBe('${GARCON_BASE_PATH:-}');
  });

  test('provisions every CLI-backed agent integration', async () => {
    const directories = await readdir(path.join(repositoryRoot, 'crates'), { withFileTypes: true });
    const prefix = 'garcon-agent-';
    const agentIds = directories
      .filter(entry => entry.isDirectory() && entry.name.startsWith(prefix) && entry.name !== prefix + 'direct')
      .map(entry => entry.name.slice(prefix.length))
      .sort();

    expect(Object.keys(provisionedAgents).sort()).toEqual(agentIds);
    for (const token of Object.values(provisionedAgents)) {
      expect(dockerfile).toContain(token);
    }
    expect(dockerfile).toContain(`amd64) fx_arch=x86_64; sha=${FX_CLI_RELEASE.sha256}`);
    expect(dockerfile).toContain('arm64) fx_arch=aarch64; sha=');
  });

  test('passes fx gateway credentials through to the controller container', () => {
    const env = Bun.YAML.parse(composeFile).services.garcon.environment;
    expect(env.AI_GATEWAY_API_KEY).toBeNull();
    expect(env.VERCEL_OIDC_TOKEN).toBeNull();
  });

  test('passes Antigravity credentials and auth selection to the controller container', () => {
    const env = Bun.YAML.parse(composeFile).services.garcon.environment;
    expect(env.GEMINI_API_KEY).toBeNull();
    expect(env.GARCON_ANTIGRAVITY_AUTH_METHOD).toBeNull();
    expect(env.GOOGLE_CLOUD_PROJECT).toBeNull();
    expect(env.GOOGLE_CLOUD_LOCATION).toBeNull();
    expect(env.GOOGLE_APPLICATION_CREDENTIALS).toBeUndefined();
  });

  test('keeps the OpenCode CLI, SDK, and integration supervisor aligned', () => {
    const openCodeVersion = integrationPackage.devDependencies['opencode-ai'];
    expect(dockerfile).toContain(`ARG OPENCODE_VERSION=${openCodeVersion}`);
    expect(opencodeSdkClient).toContain(`pub const PORTED_OPENCODE_SDK_VERSION: &str = "${openCodeVersion}";`);
    expect(opencodeSupervisor).toContain(`export const PINNED_OPENCODE_VERSION = '${openCodeVersion}';`);
    expect(dockerfile).not.toContain('opencode-ai@latest');
  });

  test('pins integration CLIs outside the source workspace and provisions matching Codex and Pi in Docker', async () => {
    const integrationLock = Bun.JSONC.parse(await readFile(path.join(repositoryRoot, 'integration-tests/bun.lock'), 'utf8'));
    for (const name of ['@anthropic-ai/claude-code', '@openai/codex', 'opencode-ai', '@earendil-works/pi-coding-agent']) {
      expect(integrationLock.packages[name][0]).toBe(`${name}@${integrationPackage.devDependencies[name]}`);
    }
    expect(dockerfile).toContain(`ARG CODEX_VERSION=${integrationPackage.devDependencies['@openai/codex']}`);
    expect(dockerfile).toContain(`ARG PI_VERSION=${integrationPackage.devDependencies['@earendil-works/pi-coding-agent']}`);
    const lock = Bun.JSONC.parse(await readFile(path.join(repositoryRoot, 'bun.lock'), 'utf8'));
    expect(Object.keys(lock.workspaces)).not.toContain('integration-tests');
    const providerPackages = Object.values(lock.packages).map(([locator]) => locator)
      .filter(name => name.startsWith('@openai/codex@') || name.startsWith('@earendil-works/pi-'));
    expect(providerPackages).toEqual([]);
  });

  test('copies declared patches before installing the workspace', () => {
    const patchedDependencies = rootPackage.patchedDependencies ?? {};
    if (Object.keys(patchedDependencies).length === 0) {
      expect(dockerfile).not.toContain('COPY patches/ patches/');
      return;
    }

    expect(dockerfile.indexOf('COPY patches/ patches/')).toBeGreaterThan(-1);
    expect(dockerfile.indexOf('COPY patches/ patches/')).toBeLessThan(
      dockerfile.indexOf('RUN bun install --frozen-lockfile'),
    );
  });

  test('runs as the configured non-root user', () => {
    expect(dockerfile).toContain('ARG NODE_IMAGE=node:24-bookworm-slim');
    expect(dockerfile).toContain('ARG GARCON_UID=1000');
    expect(dockerfile).toContain('ARG GARCON_GID=1000');
    expect(dockerfile).toContain('GARCON_UID must identify a non-root user');
    expect(dockerfile).toContain('GARCON_GID must identify a non-root group');
    const runtime = dockerfile.split(/^FROM /m).at(-1) ?? '';
    expect(runtime.startsWith('base AS runtime\n')).toBe(true);
    expect([...runtime.matchAll(/^USER (.+)$/gm)].at(-1)?.[1]).toBe('garcon');
    expect(runtime.trimEnd()).toEndWith('CMD ["garcon-controller"]');
  });

  test('persists state without overlaying agent binaries or OpenCode cache', () => {
    const targets = composeFile
      .split('\n')
      .map((line) => line.trim())
      .filter((line) => line.startsWith('- ') && line.includes(':/home/garcon/'))
      .map((line) => line.slice(line.lastIndexOf(':') + 1).replace(/"$/, ''))
      .sort();

    expect(targets).toEqual([...persistedPaths].sort());
    expect(composeFile).not.toContain('~');
    expect(targets).not.toContain('/home/garcon');
    expect(targets).not.toContain('/home/garcon/.amp');
    expect(targets).not.toContain('/home/garcon/.local/bin');
    expect(targets).not.toContain('/home/garcon/.local/cache/opencode');
    expect(targets).not.toContain('/home/garcon/.local/share/claude');
    expect(targets).not.toContain('/home/garcon/.local/share/cursor-agent');
  });

  test('creates every persistent mountpoint as the runtime user', () => {
    const mkdirIndex = dockerfile.indexOf('mkdir -p \\');
    expect(mkdirIndex).toBeGreaterThan(-1);
    const codexVersionCheck = dockerfile.indexOf('codex --version');
    expect(codexVersionCheck).toBeGreaterThan(dockerfile.indexOf('USER garcon'));
    expect(codexVersionCheck).toBeLessThan(dockerfile.lastIndexOf('rm -rf', mkdirIndex));
    expect(dockerfile.lastIndexOf('USER garcon', mkdirIndex)).toBeGreaterThan(
      dockerfile.lastIndexOf('USER root', mkdirIndex),
    );

    const mkdirBlock = dockerfile.match(/mkdir -p \\\n([\s\S]*?) && \\\n    chmod 700/)?.[1];
    expect(mkdirBlock).toBeDefined();

    const createdPaths = [...mkdirBlock.matchAll(/"\$\{HOME\}([^"\n]+)"/g)].map(
      ([, suffix]) => `/home/garcon${suffix}`,
    );
    for (const target of persistedPaths) {
      expect(createdPaths.some((created) => created === target || created.startsWith(`${target}/`))).toBeTrue();
    }
  });

  test('documents every persistent container path', () => {
    for (const target of persistedPaths) {
      expect(dockerGuide).toContain(`\`${target}\``);
    }
  });

  test('keeps documented listener credentials outside the checkout', () => {
    const credentialPath = '"$HOME/.config/garcon-onboarding/listener-connection.txt"';
    expect(dockerGuide).toContain('umask 077\n  mkdir -p "$HOME/.config/garcon-onboarding"');
    expect(dockerGuide).toContain(`> ${credentialPath}`);
    expect(dockerGuide).toContain(`--connection-url - < ${credentialPath}`);
    expect(dockerGuide).not.toMatch(/[<>]\s+listener-connection\.txt/);
  });

  test('uses credential-free output in documented enrollment commands', () => {
    const enrollmentBlocks = [...dockerGuide.matchAll(/```bash\n([\s\S]*?)```/g)]
      .map(([, command]) => command)
      .filter((command) => command.includes('garcon-cli executor create'));
    expect(enrollmentBlocks).toHaveLength(2);
    for (const command of enrollmentBlocks) {
      expect(command).not.toContain('--json');
    }
  });

  test('publishes resolved main and release commits for both Linux architectures', () => {
    expect(dockerPublishWorkflow).toContain('branches:\n      - main');
    const workflow = Bun.YAML.parse(dockerPublishWorkflow);
    expect(workflow.jobs.source.if).toBe("github.event_name == 'push' || (github.event_name == 'release' && startsWith(github.event.release.tag_name, 'v'))");
    expect(workflow.jobs.publish_sha.needs).toBe('source');
    expect(workflow.on.release.types).toEqual(['published']);
    expect(workflow.permissions).toEqual({ contents: 'read' });
    expect(dockerPublishWorkflow).toContain('packages: write');
    expect(dockerPublishWorkflow).toContain('tags: type=raw,value=sha-${{ needs.source.outputs.sha }}');
    expect(dockerPublishWorkflow).toContain('platforms: linux/amd64,linux/arm64');
  });

  test('smokes the candidate Docker image before merging packaging changes', () => {
    const workflow = Bun.YAML.parse(dockerPublishWorkflow);
    const paths = workflow.on.pull_request.paths;
    const selected = file => paths.some(pattern => new Bun.Glob(pattern).match(file));
    for (const file of [
      'Dockerfile', '.dockerignore', 'docker-compose.executor.yml', 'web/package.json', 'contract/package.json',
      'package.json', 'bun.lock', 'bunfig.toml', 'patches/example.patch', 'Cargo.toml', 'Cargo.lock',
      'crates/garcon-controller/Cargo.toml', 'crates/garcon-base/build.rs', 'THIRD_PARTY_NOTICES.txt',
      'rust-toolchain.toml', 'clippy.toml', 'web/vite.config.ts', 'web/scripts/eager-assets.ts', 'contract/runtime-shell.ts',
      'scripts/build-web.js', 'scripts/runtime-shell.ts', 'scripts/web-build-cache.js', 'scripts/smoke-docker.js',
      'scripts/docker-release.js', '.github/workflows/docker-publish.yml', 'contract/json.ts', 'web/static/site.webmanifest',
      'crates/garcon-controller/src/config.rs', 'crates/garcon-controller/src/main.rs',
      'crates/garcon-controller/src/server/runtime_environment.rs', 'crates/garcon-executor/src/cli.rs',
      'crates/garcon-executor/src/main.rs',
    ]) expect(selected(file), file).toBe(true);
    for (const file of ['web/src/app.css', 'contract/chat-types.ts', 'crates/garcon-controller/src/server.rs']) {
      expect(selected(file), file).toBe(false);
    }
    for (const path of ['docker/**', 'legacy/cli/**', 'legacy/server/**', 'legacy/server-agents/**']) expect(paths).not.toContain(path);
    const verify = workflow.jobs.verify_pr;
    expect(verify['timeout-minutes']).toBe(60);
    expect(verify.if).toBe("github.event_name == 'pull_request'");
    expect(verify.concurrency).toEqual({
      group: 'docker-verify-${{ github.event.pull_request.number }}',
      'cancel-in-progress': true,
    });
    expect(verify.permissions).toEqual({ contents: 'read' });
    const build = verify.steps.find(step => step.name === 'Build candidate image');
    expect(build.with.load).toBe(true);
    expect(build.with.push).toBeUndefined();
    expect(verify.steps.at(-1).run).toBe('bun run docker:smoke garcon-pr:smoke');
  });

  test('preserves commit images and serializes main promotion', () => {
    expect(dockerPublishWorkflow).toContain('group: docker-publish-sha-${{ needs.source.outputs.sha }}');
    expect(dockerPublishWorkflow).toContain('run: bun scripts/docker-release.js find');
    expect(dockerPublishWorkflow).toContain("if: steps.existing.outputs.exists != 'true'");
    expect(dockerPublishWorkflow).toMatch(
      /group: docker-publish-main-tag\n\s+cancel-in-progress: false\n\s+queue: max/,
    );
    expect(dockerPublishWorkflow).toContain('"${IMAGE}:main"');
    const workflow = Bun.YAML.parse(dockerPublishWorkflow);
    expect(workflow.jobs.promote_main.needs).toEqual(['source', 'publish_sha', 'smoke']);
    expect(workflow.jobs.promote_main.if).toBe("github.event_name == 'push'");
    expect(workflow.jobs.promote_release.needs).toEqual(['source', 'publish_sha', 'smoke']);
    expect(workflow.jobs.promote_release.if).toBe("github.event_name == 'release'");
    expect(workflow.jobs.smoke.needs).toEqual(['source', 'publish_sha']);
    expect(workflow.jobs.smoke.strategy.matrix.include.map(value => value.architecture)).toEqual(['amd64', 'arm64']);
    expect(workflow.jobs.smoke.steps.at(-1).run).toContain('bun run docker:smoke "${IMAGE}@${DIGEST}"');
    expect(rootPackage.scripts['docker:smoke']).toBe('bun scripts/smoke-docker.js');
  });

  test('bounds every publication job and keeps commit images of superseded pushes', () => {
    const workflow = Bun.YAML.parse(dockerPublishWorkflow);
    expect(Object.fromEntries(Object.entries(workflow.jobs).map(([name, job]) => [name, job['timeout-minutes']]))).toEqual({
      source: 10, verify_pr: 60, publish_sha: 90, smoke: 15, promote_main: 10, promote_release: 10,
    });
    expect(workflow.concurrency).toBeUndefined();
    expect(workflow.jobs.publish_sha.concurrency).toEqual({
      group: 'docker-publish-sha-${{ needs.source.outputs.sha }}', 'cancel-in-progress': false,
    });
    expect(dockerGuide).toContain('CI publishes every commit on `main`');
  });

  test('supports published images without changing the local Compose default', () => {
    expect(composeFile).toContain('image: "${GARCON_IMAGE:-garcon:local}"');
    expect(dockerGuide).toContain('`ghcr.io/cfal/garcon`');
    expect(dockerGuide).toContain('`sha-<full commit SHA>`');
  });

  test('excludes local state and dependency trees from the build context', () => {
    const ignoredPaths = new Set(
      dockerignore.split('\n').map((line) => line.trim()).filter((line) => line && !line.startsWith('#')),
    );
    for (const requiredPath of [
      '**/node_modules',
      '.agents',
      '.amp',
      '.claude',
      '.codex',
      '.config',
      '.cursor',
      '.factory',
      '.fx',
      '.garcon',
      '.gemini',
      '.opencode',
      '.pi',
      '.ssh',
      '.env',
      'executor.env',
    ]) {
      expect(ignoredPaths).toContain(requiredPath);
    }
  });
});

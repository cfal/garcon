import { createHmac } from 'node:crypto';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { homedir } from 'node:os';
import { join } from 'node:path';
import { runtimeProofPayload } from '../../../../common/server-runtime.ts';

const rustHarness = process.argv[2];
const work = join(homedir(), 'tmp', 'agent-codex');
await mkdir(work, { recursive: true });
const root = await mkdtemp(join(work, 'cli-http-policy-'));
const instanceId = 'synthetic-controller';
const capability = `garcon_local_${'a'.repeat(43)}`;
const startedAt = '2026-01-01T00:00:00.000Z';
const descriptorPath = join(root, 'runtime.json');

let mode = 'proxy';
let targetRequests: unknown[] = [];
let redirected = 0;
let proxyRequests = 0;
const proxy = Bun.serve({ hostname: '127.0.0.1', port: 0, fetch() {
  proxyRequests++;
  return new Response('Synthetic proxy', { status: 502 });
} });
const endpoint = Bun.serve({ hostname: '127.0.0.1', port: 0, fetch(request) {
  const url = new URL(request.url);
  targetRequests.push({ path: url.pathname, query: url.pathname.endsWith('/runtime') ? '' : url.search,
    bearer: request.headers.get('authorization'), instance: request.headers.get('x-garcon-server-instance') });
  switch (url.pathname) {
    case '/api/v1/runtime': {
      const challenge = url.searchParams.get('challenge') ?? '';
      return Response.json({ schemaVersion: 1, instanceId, proof: createHmac('sha256', capability)
        .update(runtimeProofPayload(instanceId, mode === 'stale-proof' ? 'stale' : challenge)).digest('base64url') });
    }
    case '/api/v1/cli/context':
      return Response.json({ serverInstanceId: instanceId, defaultExecutorId: 'local', workspaceName: 'synthetic' });
    case '/api/v1/models':
      if (mode === 'redirect') return new Response(null, { status: 302, headers: { Location: '/unexpected' } });
      if (mode === 'redirect-without-location') return new Response(null, { status: 302 });
      if (mode === 'controller-changed') return Response.json({ error: 'Synthetic controller changed', errorCode: 'CLI_CONTROLLER_CHANGED' }, { status: 409 });
      if (mode === 'outcome-unknown') return Response.json({ error: 'Synthetic outcome is unknown', errorCode: 'CLI_OUTCOME_UNKNOWN' }, { status: 503 });
      return Response.json({ catalog: { agents: [], apiProviders: [] } });
    case '/unexpected':
      redirected++;
      return Response.json({ catalog: { agents: [], apiProviders: [] } });
    default:
      return new Response(null, { status: 404 });
  }
} });

try {
  const descriptor = {
    schemaVersion: 1, instanceId, workspaceDir: root, startedAt,
    pid: process.pid, baseUrl: endpoint.url.origin, localCapability: capability,
  };
  await writeFile(descriptorPath, JSON.stringify(descriptor), { mode: 0o600 });
  const output = [];
  for (mode of ['proxy', 'no-proxy', 'stale-proof', 'redirect', 'redirect-without-location', 'controller-changed', 'outcome-unknown', 'unsupported-schema']) {
    if (mode === 'unsupported-schema') await writeFile(descriptorPath, JSON.stringify({ ...descriptor, schemaVersion: 2 }));
    const original = [process.execPath, 'cli/main.ts', '--config-dir', root, '--runtime', 'controller', 'list', 'agents', '--json'];
    const expected = await run(original);
    output.push(expected);
    if (rustHarness) {
      const actual = await run([rustHarness, '--http-policy', root]);
      if (JSON.stringify(actual) !== JSON.stringify(expected)) {
        throw new Error(`HTTP policy mismatch: ${JSON.stringify({ expected, actual })}`);
      }
    }
  }
  console.log(JSON.stringify(output));
} finally {
  endpoint.stop(true);
  proxy.stop(true);
  await rm(root, { recursive: true, force: true });
}

async function run(args: string[]) {
  targetRequests = [];
  redirected = 0;
  proxyRequests = 0;
  const proxyUrl = mode === 'proxy' || mode === 'no-proxy' ? proxy.url.origin : '';
  const noProxy = mode === 'no-proxy' ? '127.0.0.1' : '';
  const env = { ...process.env, HTTP_PROXY: proxyUrl, http_proxy: proxyUrl,
    HTTPS_PROXY: proxyUrl, https_proxy: proxyUrl, ALL_PROXY: proxyUrl, all_proxy: proxyUrl, NO_PROXY: noProxy, no_proxy: noProxy };
  const child = Bun.spawn(args, {
    env, stdout: 'pipe', stderr: 'pipe', stdin: 'ignore',
  });
  const [stdout, stderr, status] = await Promise.all([
    new Response(child.stdout).text(), new Response(child.stderr).text(), child.exited,
  ]);
  return { mode, stdout, stderr: stderr.replaceAll(root, '<root>'), status, targetRequests, redirected, proxyRequests };
}

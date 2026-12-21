import { createHash } from 'node:crypto';
import { describe, expect, test } from 'bun:test';
import { resolve } from 'node:path';
import { mergeRuns, type Golden } from '../golden.js';
import { compareScenario, replayPassed } from '../report.js';
import { runScenario, type CaseRun } from '../runner.js';
import { DISK_SNAPSHOT, type Scenario } from '../scenario.js';
import { isObject, type Json } from '../wildcard.js';

const repoRoot = resolve(import.meta.dir, '../../..');
const probe = { label: 'probe', command: [process.execPath, resolve(import.meta.dir, 'fixtures/probe-server.ts')] };

const scenario: Scenario = {
  name: 'probe',
  description: 'Exercises the placeholders, the days, the large body, and the shaped wildcard.',
  steps: [
    { name: 'create', http: { method: 'POST', path: '/api/v1/things', json: { name: 'one' } } },
    {
      name: 'rename',
      http: { method: 'PATCH', path: '/api/v1/things/{{create.body.id}}', headers: { 'X-Name': '{{create.body.id}}' } },
    },
    { name: 'list', http: { method: 'GET', path: '/api/v1/things' } },
    { name: 'days', http: { method: 'GET', path: '/api/v1/days?since={{todayMinus6}}&until={{today}}' } },
    { name: 'large', http: { method: 'GET', path: '/api/v1/large' } },
  ],
};

async function recording(): Promise<Golden> {
  return mergeRuns(scenario, await runScenario(repoRoot, probe, scenario), await runScenario(repoRoot, probe, scenario));
}

function recorded(golden: Golden, name: string): { status: number; request: { path: string }; body: { value?: Json; kind: string } } {
  return golden.cases.find((entry) => entry.name === name)!.expected as unknown as ReturnType<typeof recorded>;
}

describe('a scenario run against the stand-in controller', () => {
  test('cannot merge recordings with different cases in the same position', () => {
    expect(() => mergeRuns(scenario, [{ name: 'create', capture: null }], [{ name: 'rename', capture: null }]))
      .toThrow('recordings disagree on case 1');
  });

  test('cannot record an HTTP framing violation as an expected transport error', async () => {
    const badHead: Scenario = {
      name: 'invalid-head', description: '',
      steps: [{ name: 'head', http: { method: 'HEAD', path: '/probe-invalid-head' } }],
    };
    await expect(runScenario(repoRoot, probe, badHead)).rejects.toThrow('head: invalid Content-Type');
  });

  test('captures only typed terminal messages for attachments named in the step', async () => {
    const replay: Scenario = {
      name: 'terminal-attachment',
      description: 'Only the matching attachment generation belongs to the step.',
      steps: [{ name: 'attach', ws: {
        path: '/probe-ws', frames: 1,
        send: [{ type: 'terminal-detach', terminalId: 'probe', attachmentId: 'wanted' }],
      } }],
    };
    const [run] = await runScenario(repoRoot, probe, replay);
    expect(run?.capture).toMatchObject({ frames: [
      { type: 'terminal-terminated', terminalId: 'probe', attachmentId: 'wanted' },
    ] });
  });

  test('a later step names a value of an earlier response, and later responses repeat it', async () => {
    const golden = await recording();
    const create = golden.cases.find((entry) => entry.name === 'create')!;
    expect(create.expected).toMatchObject({ body: { value: { id: '{{uuid1}}', name: 'one' } } });
    expect(create.noise).toEqual([]);
    expect(recorded(golden, 'rename').request.path).toBe('/api/v1/things/{{create.body.id}}');
    expect(recorded(golden, 'rename').body.value).toEqual({ id: '{{create.body.id}}', name: '{{create.body.id}}' });
    expect(recorded(golden, 'list').body.value).toEqual({ items: [{ id: '{{create.body.id}}' }], proof: '[..hex:64]' });
    expect(golden.cases.find((entry) => entry.name === 'list')!.noise).toEqual(['$.body.value.proof']);
  });

  test('a day relative to the clock is sent as a date and comes back under its placeholder', async () => {
    const golden = await recording();
    expect(recorded(golden, 'days').request.path).toBe('/api/v1/days?since={{todayMinus6}}&until={{today}}');
    expect(recorded(golden, 'days').body.value).toEqual({ since: '{{todayMinus6}}', today: '{{today}}' });
    expect(golden.cases.find((entry) => entry.name === 'days')!.noise).toEqual([]);
  });

  test('a body too large to record is compared by the digest of its normalized text', async () => {
    const golden = await recording();
    const large = golden.cases.find((entry) => entry.name === 'large')!;
    expect(large.noise).toEqual([]);
    const normalized = JSON.stringify({ baseUrl: '{{origin}}', createdAt: '{{timestamp}}', text: 'x'.repeat(70_000) });
    expect((large.expected as { body: Json }).body).toEqual({
      kind: 'text-digest',
      length: Buffer.byteLength(normalized),
      sha256: createHash('sha256').update(normalized).digest('hex'),
    });
  });

  test('the recording of two runs is matched by a third', async () => {
    const golden = await recording();
    const third: CaseRun[] = await runScenario(repoRoot, probe, scenario);
    const result = compareScenario(golden, third, 'probe');
    expect(result.cases.map((entry) => [entry.name, entry.difference])).toEqual([
      ['create', null], ['rename', null], ['list', null], ['days', null], ['large', null], [DISK_SNAPSHOT, null],
    ]);
  });

  test('records what the stopped server left on disk, and fails a build that answers alike but wrote otherwise', async () => {
    const golden = await recording();
    const disk = golden.cases.find((entry) => entry.name === DISK_SNAPSHOT)!.expected as unknown as { files: Record<string, Json> };
    expect(disk.files['config/probe-state.json']).toEqual({
      kind: 'json', mode: '0600', value: { version: 1, things: [['{{create.body.id}}', 'one']] },
    });
    expect(disk.files['config/auth.json']).toMatchObject({
      value: { username: 'parity', passwordHash: '{{passwordHash}}', jwtSecret: '{{jwtSecret}}' },
    });
    for (const [flag, difference] of [
      ['--wrong-disk-write', { path: '$.files["config/probe-state.json"].value.things', kind: 'length', expected: '1 items', actual: '0 items: []' }],
      ['--lose-disk-write', {
        path: '$.files["config/probe-state.json"]', kind: 'missing',
        expected: '{"kind":"json","mode":"0600","value":{"things":[["{{create.body.id}}","one"]],"version":1}}', actual: '(absent)',
      }],
    ] as const) {
      const planted = { ...probe, command: [...probe.command, flag] };
      const result = compareScenario(golden, await runScenario(repoRoot, planted, scenario), 'probe');
      expect(result.cases.flatMap((entry) => (entry.difference ? [[entry.name, entry.difference] as const] : [])))
        .toEqual([[DISK_SNAPSHOT, difference]]);
      expect(replayPassed([result])).toBe(false);
    }
  });

  test('a restart step records what the stopped server left, and later steps read it back from a new process', async () => {
    const restarted: Scenario = {
      name: 'probe-restart',
      description: 'The restart step stands between a write and its readback.',
      steps: [
        { name: 'create', http: { method: 'POST', path: '/api/v1/things', json: { name: 'one' } } },
        { name: 'restart', restart: true },
        { name: 'rename', http: { method: 'PATCH', path: '/api/v1/things/{{create.body.id}}', headers: { 'X-Name': 'renamed' } } },
        { name: 'list', http: { method: 'GET', path: '/api/v1/things' } },
      ],
    };
    const golden = mergeRuns(restarted, await runScenario(repoRoot, probe, restarted), await runScenario(repoRoot, probe, restarted));
    expect(golden.cases.map((entry) => entry.name)).toEqual(['create', 'restart', 'rename', 'list', DISK_SNAPSHOT]);
    const disk = (name: string) => (golden.cases.find((entry) => entry.name === name)!.expected as unknown as {
      files: Record<string, { value?: { things?: Json } }>;
    }).files;
    expect(disk('restart')['config/probe-state.json']?.value?.things).toEqual([['{{create.body.id}}', 'one']]);
    expect(recorded(golden, 'rename')).toMatchObject({ status: 200, body: { value: { id: '{{create.body.id}}', name: 'renamed' } } });
    expect(recorded(golden, 'list').body.value).toEqual({ items: [{ id: '{{create.body.id}}' }], proof: '[..hex:64]' });
    const lost = { ...probe, command: [...probe.command, '--lose-disk-write'] };
    const result = compareScenario(golden, await runScenario(repoRoot, lost, restarted), restarted.name);
    expect(result.cases.flatMap((entry) => (entry.difference ? [[entry.name, entry.difference?.path, entry.difference?.kind] as const] : [])))
      .toEqual([
        ['restart', '$.files["config/probe-state.json"]', 'missing'],
        ['rename', '$.body.kind', 'value'],
        ['list', '$.body.value.items', 'length'],
        [DISK_SNAPSHOT, '$.files["config/probe-state.json"]', 'missing'],
      ]);
    expect(replayPassed([result])).toBe(false);
  });

  test('a scenario option starts the server with authentication disabled', async () => {
    const disabled: Scenario = {
      name: 'probe-auth-disabled',
      description: 'Exercises the auth option of a scenario.',
      server: { account: 'none', auth: 'disabled' },
      steps: [
        { name: 'status', http: { method: 'GET', path: '/api/v1/auth/status' } },
        { name: 'login', http: { method: 'POST', path: '/api/v1/auth/login', json: { username: '{{username}}', password: '{{password}}' } } },
      ],
    };
    const golden = mergeRuns(disabled, await runScenario(repoRoot, probe, disabled), await runScenario(repoRoot, probe, disabled));
    expect(recorded(golden, 'status').body.value).toEqual({ needsSetup: false, isAuthenticated: true, authDisabled: true });
    expect(recorded(golden, 'login').status).toBe(403);
    expect(recorded(golden, 'login').body.value).toMatchObject({ errorCode: 'AUTH_CHANGE_FORBIDDEN' });
  });

  test('a workflow launch binds its ID across completion and restart without masking errors', async () => {
    const runId = '{{start.body.run.runId}}';
    const detail = '/api/v1/workflows/runs/detail?runId=';
    const workflow: Scenario = {
      name: 'probe-workflow',
      description: 'Waits for completion using the allocated run ID.',
      server: { account: 'none' },
      steps: [
        { name: 'start', http: { method: 'POST', path: '/api/v1/workflows/runs' } },
        { name: 'restart', restart: true },
        { name: 'read', http: { method: 'GET', path: detail + runId, waitForWorkflowCompletion: true } },
        { name: 'unknown', http: { method: 'GET', path: detail + 'missing', waitForWorkflowCompletion: true } },
      ],
    };
    const golden = mergeRuns(workflow, await runScenario(repoRoot, probe, workflow), await runScenario(repoRoot, probe, workflow));
    expect(recorded(golden, 'start').body.value).toEqual({ run: { runId, status: 'running' } });
    expect(recorded(golden, 'read').body.value).toEqual({ run: { runId, status: 'completed' } });
    expect(recorded(golden, 'unknown').status).toBe(404);
  });

  test('isolates the fixture from parent environment overrides across restart', async () => {
    const isolated: Scenario = {
      name: 'probe-environment',
      description: 'Checks environment isolation.',
      server: { account: 'none' },
      steps: [
        { name: 'before', http: { method: 'GET', path: '/api/v1/environment' } },
        { name: 'restart', restart: true },
        { name: 'after', http: { method: 'GET', path: '/api/v1/environment' } },
      ],
    };
    const previous = process.env.PARITY_TEST_MARKER;
    process.env.PARITY_TEST_MARKER = 'parent';
    try {
      const runs = await runScenario(repoRoot, probe, isolated);
      expect(runs[0]?.capture).toMatchObject({ body: { value: { marker: null } } });
      expect(runs[2]?.capture).toMatchObject({ body: { value: { marker: null } } });
    } finally {
      if (previous === undefined) delete process.env.PARITY_TEST_MARKER;
      else process.env.PARITY_TEST_MARKER = previous;
    }
  });

  test('reports a missing supplier as a mismatch and refuses to record it', async () => {
    const broken: Scenario = {
      ...scenario,
      steps: [{ name: 'early', http: { method: 'GET', path: '/api/v1/things/{{missing.body.id}}' } }],
    };
    const runs = await runScenario(repoRoot, probe, broken);
    const message = 'early: {{missing.body.id}} has no value: no step named "missing" ran before it.';
    expect(runs[0]).toMatchObject({ unresolvedPlaceholder: message, capture: null });
    expect(() => mergeRuns(broken, runs, runs)).toThrow(message);
    const result = compareScenario({ scenario: broken.name, cases: [{ name: 'early', expected: '[..]', noise: ['$'] }] }, runs, broken.name);
    expect(result.cases[0]?.difference).toMatchObject({ path: '$.request', actual: message });
    expect(replayPassed([result])).toBe(false);
  });

  test('an ordinary 501 and its unresolved dependent request fail replay', async () => {
    const replay: Scenario = {
      name: 'with-dependencies',
      description: 'A failed write does not excuse later differences.',
      steps: [
        { name: 'write', http: { method: 'PUT', path: '/api/v1/app/settings' } },
        { name: 'dependent', http: { method: 'GET', path: '/api/v1/things/{{write.body.id}}' } },
        { name: 'later', http: { method: 'GET', path: '/absent' } },
      ],
    };
    const runs = await runScenario(repoRoot, { ...probe, command: [...probe.command, '--settings-error'] }, replay);
    expect(runs[0]?.capture).toMatchObject({ status: 501 });
    const golden: Golden = { scenario: replay.name, cases: runs.map(({ name, capture }) => ({
      name, expected: name === DISK_SNAPSHOT ? capture : isObject(capture) ? { ...capture, status: 200 } : '[..]', noise: [],
    })) };
    const result = compareScenario(golden, runs, replay.name);
    expect(result.cases.map((entry) => [entry.name, entry.difference?.path])).toEqual([
      ['write', '$.status'], ['dependent', '$.request'], ['later', '$.status'], [DISK_SNAPSHOT, undefined],
    ]);
    expect(replayPassed([result])).toBe(false);
  });

  test('compares a correlated WebSocket error', async () => {
    const replay: Scenario = {
      name: 'socket-error', description: 'An ordinary error stays a mismatch.',
      steps: [{ name: 'socket', ws: { path: '/probe-ws', send: [{ type: 'chat-subscribe', clientRequestId: 'probe-request' }], frames: 1 } }],
    };
    const runs = await runScenario(repoRoot, probe, replay);
    const expected = structuredClone(runs[0]!.capture) as { frames: { message: string }[] };
    expected.frames[0]!.message = 'the expected error';
    const golden: Golden = { scenario: replay.name, cases: [{ name: 'socket', expected, noise: [] }] };
    const result = compareScenario(golden, runs, replay.name);
    expect(result.cases[0]?.difference).toMatchObject({ path: '$.frames[0].message', actual: '"probe error"' });
    expect(replayPassed([result])).toBe(false);
  });
});

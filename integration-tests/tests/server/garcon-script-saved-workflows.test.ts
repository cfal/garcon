import { expect, test } from 'bun:test';
import type { ChatScriptPolicySnapshot } from '../../../contract/script-permissions.js';
import { WORKFLOW_SEMANTICS } from '../../../contract/workflow-types.js';
import { directScriptRunner, prepareScriptWorkspace, waitForApproval } from '../../support/garcon-script.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';

const source = `async def run(wf, inputs):
    return await wf.list_chats()
workflow(name="Review", run=run)`;
const changed = source.replace('list_chats()', 'tickets.list()');

test('saved workflow approvals pin the source and revision across competing writes', async () => {
  await withIntegrationFixture('script-saves', async fixture => {
    const { client } = fixture;
    const chatId = fixture.newChatId();
    const run = directScriptRunner(fixture, chatId, 'save');
    const route = '/api/v1/chats/script-permissions';
    const approve = (summary: string, previous?: string, next?: string, race?: () => Promise<void>) => async () => {
      const approval = await waitForApproval(() => client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${chatId}`));
      expect(approval.allowsSession).toBe(false);
      expect(approval.operation.summary).toBe(summary);
      expect(approval.operation.workflow?.source).toBe(next);
      expect(approval.operation.workflow?.previousSource).toBe(previous);
      if (!next) expect(approval.operation.details).toEqual(['Paused schedules: 1.', "Its runs stay. This can't be undone."]);
      await race?.();
      await client.post(`${route}/decision`, { chatId, approvalId: approval.approvalId, decision: 'allow-once' });
    };
    const create = `return create_workflow(r"""${source}""")`;
    const saved = await run(create, approve("Create workflow 'Review'?", undefined, source));
    expect(saved).toMatchObject({ status: 'ok', value: { name: 'Review', revision: 1 } });
    const id = (saved.value as { workflow_id: string }).workflow_id;
    expect(await run(create)).toMatchObject({ error: { message: `A workflow with this name already exists. Use update_workflow with ID ${id}.` } });
    expect(await run(`return get_workflow("${id}")`)).toMatchObject({ value: { source, revision: 1 } });
    const path = '/api/v1/scheduled-prompts/workflows';
    const config = {
      name: 'Review later', maxFirings: 1, definitionId: id, revision: 1, inputs: {}, budget: { maxLaunches: 1 },
      target: { executorId: client.executorId, projectPath: fixture.executionDirs.project, agentId: 'shell' },
      schedule: { type: 'once', runAtUtc: new Date(Math.ceil(Date.now() / 60000 + 30) * 60000).toISOString() },
    };
    const { configDigest } = await client.post<{ configDigest: string }>(path + '/preview', config);
    const scheduled = await client.post<{ scheduledPrompt: { id: string }, snapshot: { revision: number } }>(path, {
      config, configDigest, expectedRevision: (await client.getScheduledPrompts()).revision,
    });
    const update = `return update_workflow("${id}", r"""${changed}""", expected_revision=1)`;
    expect(await run(update, approve("Update workflow 'Review'?", source, changed))).toMatchObject({ value: { revision: 2 } });
    expect(await run(update)).toMatchObject({ error: { message: 'The saved workflow changed. Call get_workflow() for the current revision.' } });
    expect((await client.getScheduledPrompts()).prompts[0].target).toMatchObject({ revision: 1 });
    expect(await run(`return delete_workflow("${id}")`)).toMatchObject({
      error: { message: expect.stringContaining('Pause all schedules') },
    });
    await client.put('/api/v1/scheduled-prompts/enabled', {
      id: scheduled.scheduledPrompt.id, expectedRevision: scheduled.snapshot.revision, enabled: false,
    });
    const history = await client.get<{ revisions: {savedByChatId?: string}[] }>(`/api/v1/workflows/definitions/detail?id=${id}`);
    expect(history.revisions.map(r => r.savedByChatId)).toEqual([chatId, chatId]);
    const preview = await client.post<{controllerActions:{used:string[]}}>('/api/v1/workflows/preview', {
      source: { published: { definitionId: id, revision: 2 } }, inputs: {}, budget: { maxLaunches: 1 },
      target: { executorId: client.executorId, projectPath: fixture.executionDirs.project, agentId: 'shell' },
    });
    expect(preview.controllerActions.used).toEqual(['ticketRead']);
    const race = async () => {
      await client.post('/api/v1/workflows/definitions/publish', {
        requestId: crypto.randomUUID(), definitionId: id, name: 'Review', expectedRevision: 2,
        bundle: { entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS, files: { 'main.py': changed } },
      });
    };
    expect(await run(`return update_workflow("${id}", r"""${source}""")`, approve("Update workflow 'Review'?", changed, source, race))).toMatchObject({
      effects: [{ status: 'rejected' }],
    });
    expect(await run(`return get_workflow("${id}")`)).toMatchObject({ value: { source: changed, revision: 3 } });
    expect(await run(`return delete_workflow("${id}", expected_revision=3)`, approve("Delete workflow 'Review'?"))).toMatchObject({ value: { revision: 3 } });
    expect(await run('return list_workflows()')).toMatchObject({ value: { total: 0 } });
  }, { prepareControllerWorkspace: prepareScriptWorkspace({ workflows: 'ask', run_child_chats: 'deny' }) });
}, 60000);

test('workflow writes validate before saving and missing custom rules deny writes', async () => {
  await withIntegrationFixture('script-write-policy', async fixture => {
    const run = directScriptRunner(fixture, fixture.newChatId(), 'denied');
    expect(await run(`return create_workflow(r"""${source}""")`)).toMatchObject({ status: 'error', error: { code: 'PERMISSION_DENIED' } });
    expect(await run('return list_workflows()')).toMatchObject({ value: { total: 0 } });
  }, { prepareControllerWorkspace: prepareScriptWorkspace() });
  await withIntegrationFixture('script-write-source', async fixture => {
    const run = directScriptRunner(fixture, fixture.newChatId(), 'allow');
    for (const files of [
      { 'main.py': source, 'helper.py': 'def helper(): return 1' },
      { 'main.py': source + '\n#' + 'x'.repeat(65536) },
    ]) {
      const id = crypto.randomUUID();
      await fixture.client.post('/api/v1/workflows/definitions/publish', {
        requestId: crypto.randomUUID(), definitionId: id, name: id,
        bundle: { entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS, files },
      });
      for (const call of [`get_workflow("${id}")`, `update_workflow("${id}", r"""${source}""")`]) {
        expect(await run(`return ${call}`)).toMatchObject({ error: { message: expect.stringContaining('Change it in the browser.') } });
      }
      expect(await run(`return delete_workflow("${id}")`)).toMatchObject({ status: 'ok' });
    }
    const invalid = await run('return create_workflow("""async def run(wf, inputs):\n    syntax !""")');
    expect(invalid.error).toMatchObject({ message: expect.stringContaining('source:2:') });
    expect(await run('return list_workflows()')).toMatchObject({ value: { total: 0 } });
    expect(await run(`return create_workflow(r"""${source}""")`)).toMatchObject({ status: 'ok', value: { revision: 1 } });
  }, { prepareControllerWorkspace: prepareScriptWorkspace({ workflows: 'allow' }) });
}, 60000);

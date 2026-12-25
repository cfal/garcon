import { expect, test } from 'bun:test';
import type { ChatScriptPolicySnapshot } from '../../../contract/script-permissions.js';
import { WORKFLOW_SEMANTICS } from '../../../contract/workflow-types.js';
import { withTimeout } from '../../support/deferred.js';
import { resultFromModelInput, directScriptRunner, prepareScriptWorkspace, waitForApproval } from '../../support/garcon-script.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';

const source = `async def run(wf, inputs):
    await wf.ask("Continue?", choices=[{"id":"yes"}])
    return "done"
workflow(name="Review", run=run)`;

test('script workflow approval applies once and only to this chat and version', async () => {
  await withIntegrationFixture('workflow-approval', async fixture => {
    const { client } = fixture;
    const chatId = fixture.newChatId();
    const run = directScriptRunner(fixture, chatId, 'workflow');
    const route = '/api/v1/chats/script-permissions';
    const decide = (decision: 'allow-once' | 'deny', inline: boolean) => async () => {
      const approval = await waitForApproval(() => client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${chatId}`));
      expect(approval.allowsSession).toBe(false);
      expect(approval.operation.workflow?.source).toBe(inline ? source : null);
      await client.post(`${route}/decision`, { chatId, approvalId: approval.approvalId, decision });
    };
    expect(await run('return start_child_workflow(workflow="Review")')).toMatchObject({
      status: 'error',
      error: { message: 'No saved workflow matches "Review". Call list_workflows() for the names and IDs.' },
    });
    const start = `return start_child_workflow(source=r"""${source}""", ref="review")`;
    expect(await run(start, decide('deny', true))).toMatchObject({ status: 'error', error: { message: 'The plan was not approved.' } });
    expect(await run('return list_child_workflows()')).toMatchObject({ value: { total: 0 } });
    const result = await run(start, decide('allow-once', true));
    expect(result.status).toBe('ok');
    const id = (result.value as { run_id: string }).run_id;
    expect(await run(start, decide('deny', true))).toMatchObject({ status: 'error', error: { message: 'The plan was not approved.' } });
    const get = `return get_child_workflow("${id}")`;
    expect(await run(get)).toMatchObject({ value: { name: 'Review', ref: 'review', max_launches: 100, questions: ['Continue?'] } });
    const other = directScriptRunner(fixture, fixture.newChatId(), 'other workflow');
    expect(await other(get)).toMatchObject({ status: 'error', error: { message: 'No child workflow with this ID. list_child_workflows() shows the ones of this chat.' } });
    await client.post('/api/v1/workflows/definitions/publish', {
      requestId: crypto.randomUUID(), definitionId: 'review', name: 'Review',
      bundle: { entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS, files: { 'main.py': source } },
    });
    expect(await run('return list_workflows()')).toMatchObject({ value: { items: [{ workflow_id: 'review', revision: 1 }] } });
    expect(await run('return start_child_workflow(workflow="Review")', decide('allow-once', false))).toMatchObject({ status: 'ok' });
    expect(await run('return start_child_workflow(workflow="review")', async () => {
      const approval = await waitForApproval(() => client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${chatId}`));
      await client.post('/api/v1/workflows/definitions/publish', {
        requestId: crypto.randomUUID(), definitionId: 'review', expectedRevision: 1, name: 'Review',
        bundle: { entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS, files: { 'main.py': source } },
      });
      await client.post(`${route}/decision`, { chatId, approvalId: approval.approvalId, decision: 'allow-once' });
    })).toMatchObject({ status: 'error', error: { message: 'The workflow or its inputs changed after the approval. Start it again.' } });
    await client.post('/api/v1/workflows/definitions/publish', {
      requestId: crypto.randomUUID(), definitionId: 'another', name: 'Review',
      bundle: { entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS, files: { 'main.py': source } },
    });
    const ambiguous = await run('return start_child_workflow(workflow="Review")');
    expect((ambiguous.error as { message: string }).message).toMatch(/^"Review" matches several workflows. Pass one of these IDs: (review, another|another, review)\.$/);
    expect(await run('return list_child_workflows()')).toMatchObject({ value: { total: 2 } });
    for (const agent of [fixture.directAgents.anthropic, fixture.directAgents.openAi]) {
      const handoff = await client.handoffDirectChat({ chatId, content: 'New owner', agent });
      await client.waitForTurnTerminal(chatId, handoff.turnId);
    }
    expect((await run(get)).value).toEqual({ name: 'Review', status: 'awaiting-decision' });
    const listed = (await run('return list_child_workflows()')).value as {items: {run_id: string}[]};
    expect(listed.items.find(item => item.run_id === id)).toEqual({ run_id: id, name: 'Review', status: 'awaiting-decision' });
    expect(await run(`return stop_child_workflow("${id}")`, async () => {
      const approval = await waitForApproval(() => client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${chatId}`));
      await client.post(`${route}/decision`, { chatId, approvalId: approval.approvalId, decision: 'allow-once' });
    })).toMatchObject({ status: 'ok', value: { run_id: id } });
  }, { prepareControllerWorkspace: prepareScriptWorkspace({ run_child_chats: 'ask' }) });
}, 60000);

test('refused workflow actions name their source line before a run exists', async () => {
  await withIntegrationFixture('workflow-refusal', async fixture => {
    const run = directScriptRunner(fixture, fixture.newChatId(), 'refusal');
    for (const [body, message] of [
      ['read_chat("1700000000000001")', 'wf.read_chat needs read_chats, which this chat does not have.'],
      ['tickets.update("x")', 'wf.tickets.update is not available in a workflow started by a chat.'],
      ['schedule("x")', 'wf.schedule is not available in a workflow started by a chat.'],
      ['checkpoint("x")', 'wf.checkpoint can only take checkpoints of chats that this workflow has started.'],
      ['stop_chat("x")', 'wf.stop_chat can only stop chats that this workflow has started.'],
      ['resume_chat("x", "continue")', 'wf.resume_chat can only continue chats that this workflow has started.'],
      ['run_shell(inputs["text"])', 'wf.run_shell requires a literal command. Write the command out in the workflow.'],
      ['start_chat(inputs["text"])', 'The prompt is only known while the workflow runs. Write it out, or start the workflow from a chat that may send it without approval.'],
    ]) {
      const program = `async def run(wf, inputs):
    await wf.${body}
workflow(name="Inspect", inputs={"text":"text"}, run=run)`;
      const result = await run(`return start_child_workflow(source=r"""${program}""", inputs={"text":"example"})`);
      expect(result).toMatchObject({ status: 'error', error: { message: `source:2: ${message}` } });
    }
    expect(await run('return list_child_workflows()')).toMatchObject({ value: { total: 0 } });
  }, { prepareControllerWorkspace: prepareScriptWorkspace({ run_child_chats: 'ask', read_chats: 'deny' }) });
}, 60000);

test('automatic report turns cannot ask anyone to approve a workflow', async () => {
  await withIntegrationFixture('workflow-automatic', async fixture => {
    const { client, fakeProviders: { openAi } } = fixture;
    const chatId = fixture.newChatId();
    const run = directScriptRunner(fixture, chatId, 'automatic');
    const start = `return start_child_workflow(source=r"""${source}""")`;
    const route = '/api/v1/chats/script-permissions';
    const first = await run(start, async () => {
      const approval = await waitForApproval(() => client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${chatId}`));
      await client.post(`${route}/decision`, { chatId, approvalId: approval.approvalId, decision: 'allow-once' });
    });
    const report = openAi.holdNext({ matchesLastUserText: text => text.includes('stopped.') });
    await client.post('/api/v1/workflows/runs/stop', {
      requestId: crypto.randomUUID(), runId: (first.value as { run_id: string }).run_id,
    });
    await withTimeout(report.received, 10000, () => 'Missing report');
    const response = openAi.holdNext({ matchesLastUserText: text => text.startsWith('<garcon-script-result>') });
    expect(report.releaseText(`<garcon-script>\n${start}\n</garcon-script>`)).toBe(true);
    const received = await (async () => {
      const end = Date.now() + 10000;
      while (Date.now() < end) {
        const result = await Promise.race([response.received, Bun.sleep(25)]);
        if (result) return result;
        expect((await client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${chatId}`)).approval).toBeFalsy();
      }
      throw new Error('Missing automatic refusal');
    })();
    expect(response.releaseText('Acknowledged')).toBe(true);
    expect(resultFromModelInput(received.lastUserText)).toMatchObject({
      status: 'error', error: { message: 'The plan needs an approval, and nobody can answer in this turn.' },
    });
  }, { prepareControllerWorkspace: prepareScriptWorkspace({ run_child_chats: 'ask' }) });
}, 60000);

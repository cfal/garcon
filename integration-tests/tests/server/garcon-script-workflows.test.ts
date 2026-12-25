import { expect, test } from 'bun:test';
import type { ChatScriptPolicySnapshot } from '../../../contract/script-permissions.js';
import { WORKFLOW_SEMANTICS } from '../../../contract/workflow-types.js';
import { directScriptRunner, prepareScriptWorkspace, waitForApproval } from '../../support/garcon-script.js';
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
        bundle: { entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS, files: { 'main.py': source.replace('done', 'changed') } },
      });
      await client.post(`${route}/decision`, { chatId, approvalId: approval.approvalId, decision: 'allow-once' });
    })).toMatchObject({ status: 'error', error: { message: 'The workflow or its inputs changed after the approval. Start it again.' } });
    await client.post('/api/v1/workflows/definitions/publish', {
      requestId: crypto.randomUUID(), definitionId: 'another', name: 'Review',
      bundle: { entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS, files: { 'main.py': source } },
    });
    const ambiguous = await run('return start_child_workflow(workflow="Review")');
    expect(ambiguous.error?.message).toMatch(/^"Review" matches several workflows. Pass one of these IDs: (review, another|another, review)\.$/);
    expect(await run('return list_child_workflows()')).toMatchObject({ value: { total: 2 } });
    expect(await run(`return stop_child_workflow("${id}")`, async () => {
      const approval = await waitForApproval(() => client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${chatId}`));
      await client.post(`${route}/decision`, { chatId, approvalId: approval.approvalId, decision: 'allow-once' });
    })).toMatchObject({ status: 'ok', value: { run_id: id } });
  }, { prepareControllerWorkspace: prepareScriptWorkspace({ run_child_chats: 'ask' }) });
}, 60000);

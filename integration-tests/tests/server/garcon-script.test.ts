import { expect, test } from 'bun:test';
import { access, mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { AgentRunCommandRequest } from '../../../contract/chat-command-contracts.js';
import type { WorkflowPreviewRequest, WorkflowPreviewResponse, WorkflowStartRequest } from '../../../contract/workflow-types.js';
import type { AgentRunFinishedMessage, ChatMessagesMessage } from '../../../contract/ws-events.js';
import { type ChatScriptPolicySnapshot, type SetChatScriptPermissionsRequest } from '../../../contract/script-permissions.js';
import { parseGarconScriptResultContent } from '../../../contract/chat-types.js';
import type { ChatPreambleSelectionTargetResponse } from '../../../contract/chat-preamble-selection-contracts.js';
import type { PreamblesSnapshot } from '../../../contract/preambles.js';
import { effectiveExecutorId, parseExecutors } from '../../../contract/executors.js';
import { SCRIPT_RESULTS, withScriptRow, completeScript, directScriptRunner, prepareScriptWorkspace, resultFromModelInput, runAfterScript, waitForApproval } from '../../support/garcon-script.js';
import { runCli } from '../../support/cli-fixture.js';
import { withTimeout } from '../../support/deferred.js';
import { executorLaunch, remoteBackendsForTrace } from '../../support/execution-backend.js';
import { saveWorkflowSource, singleFileWorkflowBundle } from '../../support/workflow-runs.js';
import { claudeModelInputText, claudeText, claudeToolUse } from '../../support/fake-claude-model.js';
import { codexAssistantMessage } from '../../support/fake-codex-model.js';
import { FakeOpenAiServer } from '../../support/fake-openai-server.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { liveClaudeRunRequest, liveClaudeStartRequest } from '../../support/live-claude.js';
import { stageEvaluatorHost } from '../../support/rust-test-binary.js';
import { waitForStableState } from '../../support/wait-for-stable-state.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';
import { startScriptedCodexTestEnvironment } from '../../support/scripted-codex.js';

const scheduleWorkspace = prepareScriptWorkspace('standard');

function directScripts(fixture: IntegrationFixture, chatId: string) {
  const run = directScriptRunner(fixture, chatId, 'script request');
  return async (source: string, pending?: () => Promise<void>) => {
    const result = await run(source, pending);
    const transcript = await fixture.client.getMessages(chatId);
    const results = transcript.messages.flatMap(({ message }) => {
      if (message.type !== 'tool-result') return [];
      const content = parseGarconScriptResultContent(message.content);
      return content && content.requestViewId === result.requestViewId
        && content.requestOrdinal === result.requestOrdinal ? [message] : [];
    });
    expect(results).toHaveLength(1);
    const content = parseGarconScriptResultContent(results[0]!.content)!;
    expect(content).toMatchObject({ status: result.status, effectCount: (result.effects as unknown[]).length });
    const uses = transcript.messages.filter(({ message }) =>
      message.type === 'garcon-script-tool-use' && message.toolId === results[0]!.toolId);
    expect(uses).toHaveLength(1);
    expect(uses[0]!.message).toMatchObject({ source: { code: source } });
    return result;
  };
}

test('denied Python operations do not disclose missing targets or admit work', async () => {
  await withIntegrationFixture('garcon-script-preflight', async fixture => {
    const chatId = fixture.newChatId();
    const absent = fixture.newChatId();
    const run = directScripts(fixture, chatId);
    for (const [name, args] of [
      ['start_child_chat', `(prompt="Synthetic", executor_id="${crypto.randomUUID()}")`],
      ['send_message', `("${absent}", "Synthetic")`],
      ['resume_child_chat', `("${absent}", "Synthetic")`],
      ['stop_child_chat', `("${absent}")`],
      ['delete_child_chat', `("${absent}")`],
      ['tickets.list', '(limit=1)'],
      ['tickets.create', '(title="Synthetic")'],
    ]) {
      const result = await run(`return ${name}${args}`);
      expect(result).toMatchObject({
        status: 'error', error: { phase: 'host', function: name, code: 'PERMISSION_DENIED', callIndex: 0 },
        effects: [], chatDataStatus: 'discarded',
      });
    }
    expect((await fixture.client.listChats()).sessions.map(chat => chat.id)).toEqual([chatId]);
    expect(await fixture.client.get('/api/v1/tickets')).toMatchObject({ items: [] });
    expect(fixture.fakeProviders.openAi.requests()).toHaveLength(14);
  }, { prepareControllerWorkspace: prepareScriptWorkspace({
    run_child_chats: 'deny', send_message: 'deny', delete_child_chat: 'deny',
    read_tickets: 'deny', write_tickets: 'deny',
  }) });
}, 90_000);

test('Python binds ticket arguments before writing and keeps nested patches intact', async () => {
  await withIntegrationFixture('garcon-script-arguments', async fixture => {
    const run = directScripts(fixture, fixture.newChatId());
    for (const [source, code] of [
      ['return tickets.create(idempotency_key="missing-title")', 'INVALID_ARGUMENT'],
      ['return tickets.create("Synthetic", "extra")', 'INVALID_ARGUMENT'],
      ['return tickets.create("Synthetic", title="duplicate")', 'INVALID_ARGUMENT'],
      ['return tickets.create(title="Synthetic", title="duplicate")', 'SYNTAX'],
      ['return tickets.create((title)="Synthetic")', 'SYNTAX'],
      ['return tickets.create(title="Synthetic", unexpected=True)', 'INVALID_ARGUMENT'],
      ['return tickets.create({"title": "Legacy"})', 'INVALID_ARGUMENT'],
      ['return start_child_chat(**{}["missing"], prompt=tickets.create("Unexpected")["ticket_id"])', 'RUNTIME'],
      ['x = {"model": "m"}\nreturn start_child_chat("a", **x, **x, title=tickets.create("Unexpected")["ticket_id"])', 'RUNTIME'],
      ['return start_child_chat(**{1: "bad"}, prompt=tickets.create("Unexpected")["ticket_id"])', 'RUNTIME'],
      ['return tickets.list({})', 'INVALID_ARGUMENT'],
    ]) {
      expect(await run(source)).toMatchObject({ status: 'error', error: { code }, effects: [] });
    }
    expect(await fixture.client.get('/api/v1/tickets')).toMatchObject({ items: [] });
    const result = await run([
      'owner = {"kind": "chat", "chat_id": chat_id()}',
      'a = {"project": "Synthetic"}',
      'b = {"idempotency_key": "create"}',
      'created = tickets.create("Synthetic", assignee=owner, **a, **b)',
      'patch = {"title": "Updated", "assignee": tickets.clear, "parent_id": tickets.clear}',
      'updated = tickets.update(created["ticket_id"], patch=patch, expected_revision=created["revision"], idempotency_key="update")',
      'kept = patch["assignee"] is tickets.clear and patch["parent_id"] is tickets.clear',
      'return {"ticket": tickets.read(ticket_id=updated["ticket_id"])["ticket"], "kept": kept}',
    ].join('\n'));
    expect(result).toMatchObject({
      status: 'ok', value: { kept: true, ticket: { id: 'G-1', revision: 2, title: 'Updated' } },
      effects: [
        { kind: 'ticket_write', callIndex: 1, idempotency_key: 'create', status: 'accepted' },
        { kind: 'ticket_write', callIndex: 2, idempotency_key: 'update', status: 'accepted' },
      ],
    });
    expect((result.value as { ticket: Record<string, unknown> }).ticket).not.toHaveProperty('assignee');
    expect((result.value as { ticket: Record<string, unknown> }).ticket).not.toHaveProperty('parent_id');
  }, { prepareControllerWorkspace: prepareScriptWorkspace() });
}, 90_000);

test('a final save can restore the value from before an approved write', async () => {
  await withIntegrationFixture('script-restore-value', async fixture => {
    const run = directScripts(fixture, fixture.newChatId());
    expect(await run('chat_data["value"] = "A"; return True')).toMatchObject({ status: 'ok' });
    expect(await run('chat_data["value"] = "unsaved"; chat_id(); return 1 // 0')).toMatchObject({
      status: 'error', chatDataStatus: 'discarded',
    });
    expect(await run('return chat_data["value"]')).toMatchObject({ value: 'A' });
    expect(await run([
      'chat_data["value"] = "B"',
      'add_row("Synthetic row")',
      'chat_data["value"] = "A"',
      'return True',
    ].join('\n'))).toMatchObject({ status: 'ok' });
    expect(await run('return chat_data["value"]')).toMatchObject({ value: 'A' });
  }, { prepareControllerWorkspace: prepareScriptWorkspace() });
}, 60_000);

test('fail stops at the block line and keeps only the last saved chat data', async () => {
  await withIntegrationFixture('script-fail', async fixture => {
    const run = directScripts(fixture, fixture.newChatId());
    expect(await run([
      'chat_data["n"] = 1',
      'tickets.create(title="Saved", project="Synthetic", idempotency_key="save")',
      'chat_data["n"] = 2',
      'fail("Unknown alias: opsu")',
      'tickets.create(title="Skipped", project="Synthetic")',
    ].join('\n'))).toMatchObject({
      status: 'error', error: { phase: 'runtime', code: 'SCRIPT_FAILED', line: 4, message: 'Unknown alias: opsu' },
      chatDataStatus: 'partlySaved', effects: [{ kind: 'ticket_write', status: 'accepted' }],
    });
    expect(fixture.fakeProviders.openAi.requests().some(request =>
      request.lastUserText.includes('Already done: 0 tickets.create G-1: accepted'))).toBe(true);
    expect(await fixture.client.get('/api/v1/tickets')).toMatchObject({ items: [{ title: 'Saved' }] });
    expect(await run('return chat_data["n"]')).toMatchObject({ value: 1 });
  }, { prepareControllerWorkspace: prepareScriptWorkspace() });
}, 60_000);

test('a Python runtime failure preserves the accepted effect but discards proposed state', async () => {
  await withIntegrationFixture('garcon-script-effect-then-error', async fixture => {
    const chatId = fixture.newChatId();
    const run = directScripts(fixture, chatId);
    expect(await run('chat_data["value"] = "original"; return chat_data["value"]')).toMatchObject({
      status: 'ok', value: 'original', effects: [],
    });
    const path = join(fixture.dirs.workspace, 'transcript-ledgers', chatId, 'script_state.json');
    const saved = await readFile(path, 'utf8');
    const result = await run([
      'prior = list_child_chats()',
      'created = tickets.create(title="Synthetic single write", project="Synthetic", idempotency_key="only-write")',
      'chat_data["value"] = created["ticket_id"]',
      'return 1 // 0',
    ].join('\n'));
    expect(result).toMatchObject({
      status: 'error', error: { phase: 'runtime', code: 'RUNTIME' }, chatDataStatus: 'discarded',
      effects: [{ kind: 'ticket_write', callIndex: 1, status: 'accepted', idempotency_key: 'only-write', receipt: { ticketId: 'G-1', revision: 1 } }],
    });
    expect(await readFile(path, 'utf8')).toBe(saved);
    expect(await run('return chat_data["value"]')).toMatchObject({ status: 'ok', value: 'original', effects: [] });
    expect(await fixture.client.get('/api/v1/tickets')).toMatchObject({ items: [{ id: 'G-1', revision: 1 }] });
    expect(fixture.fakeProviders.openAi.requests()).toHaveLength(6);
  }, { prepareControllerWorkspace: prepareScriptWorkspace() });
}, 60_000);

test('Python workspace reads feed a checked message and child controls keep separate approval scopes', async () => {
  await withIntegrationFixture('garcon-script-read-and-control', async fixture => {
    const { client, directAgents, executionDirs } = fixture;
    await client.updateSettings({ features: { transcriptSearch: { enabled: true } } });
    const parent = fixture.newChatId();
    const child = fixture.newChatId();
    const run = directScripts(fixture, parent);
    const policyRoute = '/api/v1/chats/script-permissions';
    const policy = () => client.get<ChatScriptPolicySnapshot>(`${policyRoute}?chatId=${parent}`);
    expect(await run('return chat_id()')).toMatchObject({ status: 'ok', value: parent });
    const initial = await client.startChat({
      ...client.directStartRequest({
        chatId: child, content: 'Synthetic transcriptkeyword', agent: directAgents.openAiResponses,
        projectPath: executionDirs.project,
      }),
      parentChatId: parent,
    });
    expect((await client.waitForTurnTerminal(child, initial.turnId)).type).toBe('agent-run-finished');
    await client.updateSessionName(parent, 'Review & notes');
    const cursor = client.markEvents();
    const result = await run([
      `rows = list_chats(filter="id:${child}")`,
      'target = rows["items"][0]["chat_id"]',
      'hits = search_transcripts("transcriptkeyword", filter="id:" + target, role="user", snippet_limit=20)',
      'window = read_chat(target, limit=100, text_limit=9)',
      'receipts = send_message(body="界" * 4500, recipients=window["chat_id"])',
      'return {"id": window["chat_id"], "total": rows["total"], "query": hits["query"], "cut": window["messages"][0]["text_truncated"], "first": window["messages"][0]["message"]["content"], "status": receipts[0]["status"]}',
    ].join('\n'));
    expect(result).toMatchObject({
      status: 'ok', value: { id: child, total: 1, query: 'transcriptkeyword', cut: true, first: 'Synthetic', status: 'queued' },
      effects: [{ callIndex: 3, kind: 'send_message', status: 'accepted', recipients: [{ chatId: child, status: 'queued' }] }],
    });
    expect((await client.waitForTurnTerminal(child, undefined, { afterIndex: cursor })).type).toBe('agent-run-finished');
    expect(fixture.fakeProviders.openAiResponses.requests().map(request => request.lastUserText)).toEqual([
      'Synthetic transcriptkeyword', `<garcon-message from="${parent}" name="Review &amp; notes">\n${'界'.repeat(4500)}\n</garcon-message>`,
    ]);
    const approve = (summary: string, decision: 'allow-once' | 'allow-session') => async () => {
      const pending = await waitForApproval(policy);
      expect(pending.operation.summary).toBe(summary);
      expect(pending.operation.details.join(' ')).toContain(child);
      expect(pending.allowsSession).toBe(true);
      await client.post(`${policyRoute}/decision`, { chatId: parent, approvalId: pending.approvalId, decision });
    };
    expect((await policy()).effective.rules).toMatchObject({ run_child_chats: { value: 'ask' } });
    const beforeResume = client.markEvents();
    const resumed = await run(`return resume_child_chat("${child}", "界" * 4500)`, approve('Resume a delegated child', 'allow-once'));
    const terminal = await client.waitForTurnTerminal(child, undefined, { afterIndex: beforeResume });
    expect(terminal.type).toBe('agent-run-finished');
    expect(resumed).toMatchObject({
      status: 'ok', value: { chat_id: child },
      effects: [{ kind: 'resume_child_chat', status: 'accepted', chatId: child, turnId: terminal.turnId }],
    });
    expect(resumed.value).toEqual({ chat_id: child, delivery: 'started' });
    const recipient = fixture.fakeProviders.openAiResponses;
    expect(recipient.requests().at(-1)?.lastUserText).toBe(`<garcon-message from="${parent}" name="Review &amp; notes">\n${'界'.repeat(4500)}\n</garcon-message>`);
    const beforeEdit = recipient.requests().length;
    const { provider } = directAgents.openAiResponses;
    const stale = await run(`return resume_child_chat("${child}", "Synthetic stale request")`, async () => {
      const pending = await waitForApproval(policy);
      expect(pending.operation.details.join(' ')).toContain(provider.endpointId);
      await client.put(`/api/v1/api-providers?id=${provider.providerId}`, {
        endpoint: { id: provider.endpointId, models: [{ value: provider.model, label: 'Synthetic edited model' }] },
      });
      await client.post(`${policyRoute}/decision`, { chatId: parent, approvalId: pending.approvalId, decision: 'allow-once' });
    });
    expect(stale).toMatchObject({
      status: 'error', error: { function: 'resume_child_chat', code: 'CHILD_COMMAND_REFUSED' },
      effects: [{ kind: 'resume_child_chat', status: 'rejected', chatId: child }],
    });
    expect(recipient.requests()).toHaveLength(beforeEdit);
    const stop = `return stop_child_chat(chat_id="${child}")`;
    const stopped = await run(stop, approve('Stop a delegated child', 'allow-session'));
    expect(stopped.status).toBe('ok');
    expect(stopped.value).toEqual({ chat_id: child });
    expect(stopped.effects).toEqual([{ callIndex: 0, kind: 'stop_child_chat', status: 'accepted', chatId: child }]);
    const repeated = await run(`return stop_child_chat("${child}")`);
    expect(repeated.status).toBe('ok');
    expect(repeated.value).toEqual({ chat_id: child });
    expect((await policy()).sessionGrants).toHaveLength(1);
    expect(await run(`return stop_child_chat("${child}", remove=True)`)).toMatchObject({
      status: 'error', effects: [],
    });
    const unrelated = fixture.newChatId();
    const other = await client.startDirectChat({
      chatId: unrelated, content: 'Synthetic unrelated chat', agent: directAgents.openAiResponses,
      projectPath: executionDirs.project,
    });
    expect((await client.waitForTurnTerminal(unrelated, other.turnId)).type).toBe('agent-run-finished');
    expect(await run(`return delete_child_chat("${unrelated}")`)).toMatchObject({
      status: 'error', error: { code: 'CHILD_COMMAND_REFUSED', function: 'delete_child_chat' }, effects: [],
    });
    expect((await client.listChats()).sessions.some(({ id }) => id === unrelated)).toBe(true);
    const denied = await run(`return delete_child_chat("${child}")`, async () => {
      const pending = await waitForApproval(policy);
      expect(pending.allowsSession).toBe(false);
      expect(pending.operation.details.join(' ')).toContain(child);
      await client.post(`${policyRoute}/decision`, { chatId: parent, approvalId: pending.approvalId, decision: 'deny' });
    });
    expect(denied).toMatchObject({
      status: 'error', error: { code: 'USER_DENIED', function: 'delete_child_chat' }, effects: [],
    });
    expect((await client.listChats()).sessions.some(({ id }) => id === child)).toBe(true);
  }, { prepareControllerWorkspace: prepareScriptWorkspace({
    read_chats: 'allow', run_child_chats: 'ask',
  }, 'all-executors') });
}, 90_000);

test('Python ticket comment deletion requires a one-time approval even after a session grant', async () => {
  await withIntegrationFixture('garcon-script-tickets', async fixture => {
    const chatId = fixture.newChatId();
    const run = directScripts(fixture, chatId);
    const route = '/api/v1/chats/script-permissions';
    const policy = () => fixture.client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${chatId}`);
    const result = await run([
      't = tickets.create(title="Synthetic", description="界" * 4500, project="Synthetic", idempotency_key="create")',
      'c = tickets.comment(ticket_id=t["ticket_id"], body="Synthetic", idempotency_key="comment")',
      'c = tickets.edit_comment(ticket_id=t["ticket_id"], comment_id=c["comment"]["id"], expected_revision=c["comment"]["revision"], body="Synthetic edit", idempotency_key="edit")',
      'detail = tickets.read(ticket_id=t["ticket_id"])',
      'return tickets.delete_comment(ticket_id=detail["ticket"]["id"], comment_id=c["comment"]["id"], expected_revision=c["comment"]["revision"], idempotency_key="delete")',
    ].join('\n'), async () => {
      const seen = new Set<string>();
      for (const decision of ['allow-session', 'allow-once', 'allow-once', 'allow-once']) {
        const card = await waitForApproval(policy);
        expect(seen.has(card.approvalId)).toBe(false);
        seen.add(card.approvalId);
        expect(card.operation.summary).toBe('Change a ticket');
        if (seen.size === 1) {
          const details = card.operation.details.join(' ');
          expect(details).toContain('preview truncated, 13500 bytes total');
          expect(details).toContain('"project":"Synthetic"');
        }
        expect(card.allowsSession).toBe(seen.size !== 4);
        await fixture.client.post(`${route}/decision`, { chatId, approvalId: card.approvalId, decision });
      }
    });
    expect(result).toMatchObject({
      status: 'ok', effects: [
        { kind: 'ticket_write', callIndex: 0, idempotency_key: 'create', status: 'accepted' },
        { kind: 'ticket_write', callIndex: 1, idempotency_key: 'comment', status: 'accepted' },
        { kind: 'ticket_write', callIndex: 2, idempotency_key: 'edit', status: 'accepted' },
        { kind: 'ticket_write', callIndex: 4, idempotency_key: 'delete', status: 'accepted' },
      ],
    });
    expect((await policy()).sessionGrants).toHaveLength(1);
    expect(await run('return tickets.list() == tickets.list(limit=50)')).toMatchObject({ status: 'ok', value: true, effects: [] });
  }, { prepareControllerWorkspace: prepareScriptWorkspace({ write_tickets: 'ask' }) });
}, 60_000);

test('create_schedule without expected_revision survives concurrent writes and reuses session approval', async () => {
  await withIntegrationFixture('script-schedule-session', async fixture => {
    const { client } = fixture;
    const chatId = fixture.newChatId();
    const run = directScripts(fixture, chatId);
    const route = '/api/v1/chats/script-permissions';
    const policy = () => client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${chatId}`);
    const at = '2099-01-01T09:00:00.000Z';
    const source = `return create_schedule(at="${at}", body="Synthetic reminder")`;
    const first = await run(source, async () => {
      const pending = await waitForApproval(policy);
      expect(pending).toMatchObject({ allowsSession: true, operation: { summary: 'create_schedule' } });
      const { snapshot } = await client.createScheduledPrompt({
        expectedRevision: 0,
        scheduledPrompt: {
          schedule: { type: 'once', runAtUtc: at },
          target: { type: 'existing-chat', chatId, busyBehavior: 'queue' },
          prompt: 'Synthetic concurrent reminder',
        },
      });
      expect(snapshot.revision).toBe(1);
      expect((await policy()).approval?.approvalId).toBe(pending.approvalId);
      await client.post(`${route}/decision`, { chatId, approvalId: pending.approvalId, decision: 'allow-session' });
    });
    const accepted = (revision: number) => ({
      status: 'ok', value: { revision, schedule_id: expect.any(String), next_run_at: at },
      effects: [{ kind: 'workspace', operation: 'create_schedule', callIndex: 0, status: 'accepted' }],
    });
    expect(first).toMatchObject(accepted(2));
    const { sessionGrants } = await policy();
    expect(sessionGrants).toHaveLength(1);
    expect(await run(source)).toMatchObject(accepted(3));
    expect(await policy()).toMatchObject({ approval: null, sessionGrants });
    const { revision, prompts } = await client.getScheduledPrompts();
    expect(revision).toBe(3);
    expect(new Set(prompts.map(prompt => prompt.id)).size).toBe(3);
    expect(prompts.map(prompt => prompt.prompt)).toContain('Synthetic concurrent reminder');
  }, { prepareControllerWorkspace: scheduleWorkspace });
}, 60_000);

test('a session approval for an update without expected_revision ends when the schedule is switched on', async () => {
  await withIntegrationFixture('script-schedule-switch', async fixture => {
    const { client } = fixture;
    const chatId = fixture.newChatId();
    const run = directScripts(fixture, chatId);
    const route = '/api/v1/chats/script-permissions';
    const policy = () => client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${chatId}`);
    const decide = (decision: 'allow-once' | 'allow-session' | 'deny', detail: string) => async () => {
      const pending = await waitForApproval(policy);
      expect(pending.operation.details.join('\n')).toContain(detail);
      await client.post(`${route}/decision`, { chatId, approvalId: pending.approvalId, decision });
    };
    const definition = 'at="2099-01-01T09:00:00.000Z", body="Synthetic reminder"';
    const created = await run(`return create_schedule(${definition})`, decide('allow-once', 'enabled'));
    const id = (created.value as { schedule_id: string }).schedule_id;
    const change = async (enabled: boolean) => {
      const { revision: expectedRevision } = await client.getScheduledPrompts();
      await client.put('/api/v1/scheduled-prompts/enabled', { expectedRevision, id, enabled });
    };
    await change(false);
    const update = `return update_schedule("${id}", ${definition})`;
    expect((await run(update, decide('allow-session', 'remains disabled'))).status).toBe('ok');
    expect((await run(update)).status).toBe('ok');
    await change(true);
    expect(await run(`chat_data['pending'] = True\n${update}`, decide('deny', 'remains enabled'))).toMatchObject({
      status: 'error', effects: [], error: { code: 'USER_DENIED' },
    });
    expect(await run('return "pending" in chat_data')).toMatchObject({ status: 'ok', value: false });
  }, { prepareControllerWorkspace: scheduleWorkspace });
}, 60_000);

test('Stop cancels an unanswered script approval after its provider turn finishes', async () => {
  await withIntegrationFixture('script-stop-after-terminal', async fixture => {
    const { client, fakeProviders: { openAi } } = fixture;
    const chatId = fixture.newChatId();
    const route = '/api/v1/chats/script-permissions';
    const policy = () => client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${chatId}`);
    const content = 'Synthetic schedule request';
    const initial = openAi.holdNext({ lastUserText: content });
    const turn = await client.startDirectChat({
      chatId, content, projectPath: fixture.executionDirs.project, agent: fixture.directAgents.openAi,
    });
    await initial.received;
    expect(initial.releaseText([
      '<garcon-script>',
      'for i in range(32): chat_id()',
      'return create_schedule(after="60m", body="Synthetic prompt")',
      '</garcon-script>',
    ].join('\n'))).toBe(true);
    expect((await client.waitForTurnTerminal(chatId, turn.turnId)).type).toBe('agent-run-finished');
    const { approvalId } = await waitForApproval(policy);
    const schedules = await client.getScheduledPrompts();
    await client.stopChat({ chatId, clientRequestId: crypto.randomUUID() });
    const late = client.post(`${route}/decision`, { chatId, approvalId, decision: 'allow-once' });
    expect(await rejectionOf(late)).toMatchObject({ status: 409, body: { errorCode: 'SCRIPT_POLICY_CHANGED' } });
    expect(await policy()).toMatchObject({ approval: null, sessionGrants: [] });
    expect(await client.getScheduledPrompts()).toEqual(schedules);
    expect(openAi.requests()).toHaveLength(1);
    const next = openAi.holdNext({ lastUserText: 'After Stop' });
    const resumed = await runAfterScript(client, client.directRunRequest({
      chatId, content: 'After Stop', agent: fixture.directAgents.openAi,
    }));
    await withTimeout(next.received, 15_000, () => 'Missing turn after Stop');
    expect(await completeScript(fixture, chatId, resumed.turnId, next, 'return 1')).toMatchObject({ status: 'ok', value: 1 });
  }, { prepareControllerWorkspace: scheduleWorkspace });
}, 60_000);

test('direct, queued, handoff and CLI prompts can all ask for approval', async () => {
  const claude = await startScriptedClaudeTestEnvironment();
  try {
    const codex = await startScriptedCodexTestEnvironment();
    try {
      await withIntegrationFixture('garcon-script-browser-origin', async (fixture) => {
        const { client } = fixture;
        const catalog = await client.get<PreamblesSnapshot>('/api/v1/preambles');
        const marker = catalog.preambles.find(({ title }) => title === 'All calls');
        if (!marker) throw new Error('The overlap preamble was not installed');
        const target = (await client.listAgentCatalog()).agents.find(({ id }) => id === 'codex');
        if (!target) throw new Error('The scripted handoff target is unavailable');
        const route = '/api/v1/chats/script-permissions';
        const script = '<garcon-script>return create_schedule(after="60m", body="Synthetic future prompt")</garcon-script>';

        for (const surface of ['direct', 'queued', 'handoff', 'cli'] as const) {
          const chatId = fixture.newChatId();
          const prompt = `Synthetic ${surface} schedule request.`;
          const initialReply = [claudeText('Synthetic initial reply.')];
          const held = surface === 'queued' ? claude.model.scriptHeldTurn(initialReply) : null;
          if (!held) claude.model.scriptTurn(initialReply);
          const started = await client.startChat({
            ...liveClaudeStartRequest({ chatId, projectPath: fixture.executionDirs.project, command: 'Open the synthetic chat.' }),
            model: 'haiku', orderedPreambleIds: [],
          });
          let queued: { entryId: string; pauseId: string } | undefined;
          if (held) {
            try {
              await held.requested;
              const { entryId, status } = await client.enqueueNew(chatId, prompt);
              expect(status).toBe('accepted');
              const { control: { queue } } = await client.pauseQueue(chatId);
              expect(queue.entries).toMatchObject([{ id: entryId, kind: 'turn', content: prompt }]);
              if (queue.pause?.kind !== 'manual') throw new Error('The pending synthetic entry was not paused');
              queued = { entryId, pauseId: queue.pause.id };
            } finally {
              held.release();
            }
          }
          expect((await client.waitForTurnTerminal(chatId, started.turnId)).type).toBe('agent-run-finished');
          await client.waitForProcessing(chatId, false);
          const { selection, transcriptViewId } = await client.get<ChatPreambleSelectionTargetResponse>(`/api/v1/chats/preambles?chatId=${chatId}`);
          await client.put('/api/v1/chats/preambles', {
            chatId, transcriptViewId, expectedRevision: selection.revision,
            clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(), orderedPreambleIds: [marker.id],
          });
          const cursor = client.markEvents();
          const finished = `Synthetic ${surface} receipt seen.`;
          let modelInput: string | undefined;
          let result: Record<string, unknown> | undefined;
          if (surface === 'handoff') {
            codex.model.scriptTurn((request) => {
              modelInput = request.lastUserText;
              return [codexAssistantMessage(script)];
            });
            codex.model.scriptTurn((request) => {
              result = resultFromModelInput(request.lastUserText);
              return [codexAssistantMessage(finished)];
            });
          } else {
            claude.model.scriptTurn((request) => {
              modelInput = claudeModelInputText(request);
              return [claudeText(script)];
            });
            claude.model.scriptTurn((request) => {
              result = resultFromModelInput(request.lastUserText);
              return [claudeText(finished)];
            });
          }

          switch (surface) {
            case 'direct':
              await client.runChat({ ...liveClaudeRunRequest({ chatId, command: prompt }), model: 'haiku' });
              break;
            case 'queued': {
              if (!queued) throw new Error('Missing the paused browser queue entry');
              await client.resumeQueue(chatId, queued.pauseId);
              break;
            }
            case 'handoff': {
              const source = (await client.listChats()).sessions.find(({ id }) => id === chatId);
              if (!source) throw new Error('Missing synthetic handoff source');
              const request = {
                clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(), chatId, command: prompt,
                handoff: {
                  expectedAgentOwnershipEpoch: source.agentOwnershipEpoch,
                  target: {
                    agentId: target.id, model: target.defaultModel, permissionMode: 'bypassPermissions',
                    thinkingMode: 'low', agentSettings: target.defaultSettings,
                  },
                },
              } satisfies Omit<AgentRunCommandRequest, 'transcriptViewId'>;
              await client.runChat(request);
              break;
            }
            case 'cli': {
              const cli = await runCli(fixture, ['resume-async', chatId, '--json', prompt], 'controller');
              expect(cli).toMatchObject({ exitCode: 0 });
              expect(JSON.parse(cli.stdout)).toMatchObject({
                command: 'resume-async', delivery: 'new-turn', receipt: { chatId, status: 'accepted' },
              });
              break;
            }
          }

          const read = () => client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${chatId}`);
          const approval = await waitForApproval(read);
          expect(approval.automaticTurn).toBe(surface === 'cli');
          expect(approval.operation.summary).toBe('create_schedule');
          expect(modelInput).toContain('return create_schedule(after=');
          await client.post(`${route}/decision`, { chatId, approvalId: approval.approvalId, decision: 'deny' });
          await client.waitForEvent(
            (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
              && event.messages.some(({ message }) => message.type === 'assistant-message' && message.content === finished),
            `${surface} model receives correlated refusal`, { afterIndex: cursor },
          );
          expect(await withScriptRow(client, chatId, result!)).toMatchObject({
            status: 'error', error: { function: 'create_schedule', code: 'USER_DENIED' },
            effects: [],
          });
          expect(modelInput).toContain(prompt);
          if (queued) {
            const { queue } = await client.getExecutionControl(chatId);
            expect(queue.entries).toHaveLength(0);
            expect(queue.recentlyDispatched).toContainEqual(expect.objectContaining({ entryId: queued.entryId }));
          }
          expect((await read()).approval ?? null).toBeNull();
        }
        expect((await client.getScheduledPrompts()).prompts).toHaveLength(0);
        claude.model.assertSettled();
        codex.model.assertSettled();
      }, {
        prepareControllerWorkspace: scheduleWorkspace,
        prepareWorkspace: codex.prepareWorkspace,
        serverEnvironment: { ...claude.serverEnvironment, ...codex.serverEnvironment },
      });
    } finally {
      await codex.dispose();
    }
  } finally {
    claude.dispose();
  }
}, 120_000);

test('committed assistant script returns its captured chat ID to the next provider input', async () => {
  const environment = await startScriptedClaudeTestEnvironment();
  try {
    await withIntegrationFixture('garcon-script-chat-id', async (fixture) => {
      const chatId = fixture.newChatId();
      const eventIndex = fixture.client.markEvents();
      environment.model.scriptTurn([claudeText('<garcon-script>return chat_id()</garcon-script>')]);
      let result: Record<string, unknown> | undefined;
      environment.model.scriptTurn((request) => {
        result = resultFromModelInput(claudeModelInputText(request));
        return [claudeText('Synthetic script result received.')];
      });
      const started = await fixture.client.startChat({
        ...liveClaudeStartRequest({ chatId, projectPath: fixture.executionDirs.project, command: 'Return the chat identifier.' }),
        model: 'haiku',
      });
      expect((await fixture.client.waitForTurnTerminal(chatId, started.turnId)).type).toBe('agent-run-finished');
      const event = await fixture.client.waitForEvent(
        (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
          && event.messages.some(({ message }) => message.type === 'tool-result'
            && parseGarconScriptResultContent(message.content) !== null),
        'correlated script result', { afterIndex: eventIndex },
      );
      const resultMessage = event.messages.find(({ message }) => message.type === 'tool-result'
        && parseGarconScriptResultContent(message.content) !== null)?.message;
      const content = resultMessage?.type === 'tool-result'
        ? parseGarconScriptResultContent(resultMessage.content) : null;
      if (!content) {
        throw new Error('Missing script result message');
      }
      await fixture.client.waitForEvent(
        (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
          && event.messages.some(({ message }) => message.type === 'assistant-message'
            && message.content.includes('Synthetic script result received.')),
        'script follow-up assistant response', { afterIndex: eventIndex },
      );
      expect(result).toEqual({ status: 'ok', value: chatId });
      expect(content).toMatchObject({ status: 'ok', returnKind: 'value', effectCount: 0 });
      expect(environment.model.requests()).toHaveLength(2);
      environment.model.assertSettled();
    }, {
      serverEnvironment: environment.serverEnvironment,
      prepareControllerWorkspace: prepareScriptWorkspace(),
    });
  } finally {
    environment.dispose();
  }
}, 90_000);

const LIMIT_RESULT_CODE = 'COMMAND_LIMIT_REACHED';
const LIMIT_RESULT_MESSAGE = 'Not run: 25 commands used since the last message. Sum up what is done, name open helper chats, and wait for a new message. Further blocks get no answer. Messages from other chats start a fresh limit. Workflow reports still arrive, but allow no further blocks.';

test('25 script results reach the agent, the 26th gets one limit answer and notice, later blocks stay silent, a child report restores commands and a new message restores 25', async () => {
  const environment = await startScriptedClaudeTestEnvironment();
  try {
    await withIntegrationFixture('garcon-script-command-limit', async (fixture) => {
      const { client, directAgents, fakeProviders } = fixture;
      const chatId = fixture.newChatId();
      const childPrompt = 'Synthetic command-limit report child';
      const childRequest = fakeProviders.openAi.holdNext({ lastUserText: childPrompt });
      const { agentId, provider } = directAgents.openAi;
      const reportScript = [
        '<garcon-script>',
        `child = start_child_chat(prompt=${JSON.stringify(childPrompt)}, agent_id=${JSON.stringify(agentId)}, provider_id=${JSON.stringify(provider.providerId)}, model=${JSON.stringify(provider.model)}, script_permissions={"reply_parent":"allow"})`,
        'return child',
        '</garcon-script>',
      ].join('\n');
      const resultsIn = (request: Parameters<typeof claudeModelInputText>[0]) =>
        [...claudeModelInputText(request).matchAll(SCRIPT_RESULTS)].map(match => resultFromModelInput(match[0]));
      const transcriptState = async () => {
        const all = (await client.getMessages(chatId, { limit: 500 })).messages.map(({ message }) => message);
        return {
          uses: all.filter(message => message.type === 'garcon-script-tool-use').length,
          results: all.flatMap((message) => {
            if (message.type !== 'tool-result') return [];
            const content = parseGarconScriptResultContent(message.content);
            return content ? [content] : [];
          }),
          notices: all.filter(message => message.type === 'transcript-notice' && message.title === 'Agent commands'),
        };
      };
      const waitForTextAndIdle = async (text: string, afterIndex: number, timeoutMs = 90_000) => {
        const reply = await client.waitForEvent(
          (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
            && event.messages.some(({ message }) => message.type === 'assistant-message' && message.content.includes(text)),
          text, { afterIndex, timeoutMs },
        );
        await client.waitForProcessing(chatId, false, { afterIndex: client.events().indexOf(reply) + 1 });
      };

      let received = 0;
      let delivered: Array<Record<string, unknown>> = [];
      let firstLimitInput: Record<string, unknown> | undefined;
      let limitInputUserText = '';
      const toolBarriers: Array<string | undefined> = [];
      let reportInputText = '';
      let reportResults: Array<Record<string, unknown>> = [];
      let secondChain: Array<Record<string, unknown>> = [];

      for (let step = 1; step <= 25; step++) {
        environment.model.scriptTurn((request) => {
          if (step > 1) received = resultsIn(request).length;
          return [claudeText(step === 1 ? reportScript : `<garcon-script>return ${step}</garcon-script>`)];
        });
      }
      environment.model.scriptTurn((request) => {
        delivered = resultsIn(request);
        return [claudeText('<garcon-script>return 26</garcon-script>')];
      });
      environment.model.scriptTurn((request) => {
        limitInputUserText = request.lastUserText;
        firstLimitInput = resultsIn(request).at(-1);
        return [
          claudeText('<garcon-script>return 27</garcon-script>'),
          claudeToolUse('toolu_limit_27', 'Bash', { command: 'true' }),
        ];
      });
      for (let step = 28; step <= 30; step++) {
        environment.model.scriptTurn((request) => {
          toolBarriers.push(request.toolResults.at(-1)?.toolUseId);
          return [
            claudeText(`<garcon-script>return ${step}</garcon-script>`),
            claudeToolUse(`toolu_limit_${step}`, 'Bash', { command: 'true' }),
          ];
        });
      }
      environment.model.scriptTurn((request) => {
        toolBarriers.push(request.toolResults.at(-1)?.toolUseId);
        return [claudeText('Silent blocks confirmed')];
      });

      const chainCursor = client.markEvents();
      await client.startChat({
        ...liveClaudeStartRequest({ chatId, projectPath: fixture.executionDirs.project, command: 'Evaluate the synthetic chain.', permissionMode: 'bypassPermissions' }),
        model: 'haiku',
      });
      await waitForTextAndIdle('Silent blocks confirmed', chainCursor);
      expect(received).toBeGreaterThan(0);

      expect(delivered).toHaveLength(25);
      expect(delivered.slice(1).map(result => result.value)).toEqual(Array.from({ length: 24 }, (_, index) => index + 2));
      const firstValue = delivered[0]!.value as { chat_id: string };
      expect(typeof firstValue.chat_id).toBe('string');
      expect(firstValue).not.toHaveProperty('turn_id');
      expect(limitInputUserText).toContain(LIMIT_RESULT_CODE);
      expect(firstLimitInput).toMatchObject({
        status: 'error',
        error: { phase: 'limit', code: LIMIT_RESULT_CODE, message: LIMIT_RESULT_MESSAGE },
      });
      expect(toolBarriers).toEqual(['toolu_limit_27', 'toolu_limit_28', 'toolu_limit_29', 'toolu_limit_30']);
      expect(environment.model.requests()).toHaveLength(31);
      const afterLimit = await transcriptState();
      expect(afterLimit.notices).toEqual([expect.objectContaining({
        title: 'Agent commands',
        content: 'Garcon did not run this agent command. An agent can run 25 commands before the chat receives a new message.',
      })]);
      expect(afterLimit.uses).toBe(30);
      expect(afterLimit.results).toHaveLength(26);
      expect(afterLimit.results.filter(result => result.code === LIMIT_RESULT_CODE)).toEqual([
        expect.objectContaining({ status: 'error', returnKind: 'silent' }),
      ]);

      environment.model.scriptTurn((request) => {
        reportInputText = request.lastUserText;
        return [claudeText('<garcon-script>return 4242</garcon-script>')];
      });
      environment.model.scriptTurn((request) => {
        reportResults = resultsIn(request);
        return [claudeText('Child report restored commands')];
      });
      await withTimeout(childRequest.received, 15_000, () => 'Missing child request');
      const reportCursor = client.markEvents();
      expect(childRequest.releaseText(
        '<garcon-script>\nreply_parent(body="Synthetic child report after limit")\nreturn\n</garcon-script>',
      )).toBe(true);
      await waitForTextAndIdle('Child report restored commands', reportCursor, 60_000);
      expect(reportInputText).toContain('<garcon-message');
      expect(reportInputText).toContain(firstValue.chat_id);
      expect(reportInputText).toContain('Synthetic child report after limit');
      expect(reportResults.at(-1)).toMatchObject({ status: 'ok', value: 4242 });
      expect(environment.model.requests()).toHaveLength(33);
      const afterReport = await transcriptState();
      expect(afterReport.uses).toBe(31);
      expect(afterReport.results).toHaveLength(27);
      expect(afterReport.results.filter(result => result.status === 'ok')).toHaveLength(26);
      expect(afterReport.notices).toHaveLength(1);

      for (let step = 1; step <= 25; step++) {
        environment.model.scriptTurn(() => [claudeText(`<garcon-script>return ${100 + step}</garcon-script>`)]);
      }
      environment.model.scriptTurn((request) => {
        secondChain = resultsIn(request).slice(-25);
        return [claudeText('Second chain complete')];
      });
      const secondCursor = client.markEvents();
      await runAfterScript(client, {
        ...liveClaudeRunRequest({ chatId, command: 'Run a second synthetic chain.', permissionMode: 'bypassPermissions' }),
        model: 'haiku',
      });
      await waitForTextAndIdle('Second chain complete', secondCursor);
      expect(secondChain.map(result => result.value)).toEqual(Array.from({ length: 25 }, (_, index) => index + 101));
      expect(secondChain.every(result => result.status === 'ok')).toBe(true);
      expect(environment.model.requests()).toHaveLength(59);
      const afterSecond = await transcriptState();
      expect(afterSecond.results).toHaveLength(52);
      expect(afterSecond.notices).toHaveLength(1);
      environment.model.assertSettled();
    }, { serverEnvironment: environment.serverEnvironment, prepareControllerWorkspace: prepareScriptWorkspace('privileged') });
  } finally {
    environment.dispose();
  }
}, 240_000);

test('an ordinary read whose disclosure guard fails before publishing still records its outcome and is not delivered', async () => {
  await withIntegrationFixture('garcon-script-read-guard-before-publish', async (fixture) => {
    const { client, directAgents, executionDirs, fakeProviders: { openAi } } = fixture;
    const policyUrl = '/api/v1/chats/script-permissions';
    const targetId = fixture.newChatId();
    const targetPrompt = 'Synthetic disclosure target prompt';
    const targetReq = openAi.holdNext({ lastUserText: targetPrompt });
    const targetTurn = await client.startDirectChat({
      chatId: targetId, content: targetPrompt, projectPath: executionDirs.project, agent: directAgents.openAi,
    });
    await withTimeout(targetReq.received, 15_000, () => 'Missing target model request');
    expect(targetReq.releaseText('Synthetic target reply content')).toBe(true);
    expect((await client.waitForTurnTerminal(targetId, targetTurn.turnId)).type).toBe('agent-run-finished');

    const parentId = fixture.newChatId();
    const parentPrompt = 'Synthetic disclosure parent prompt';
    const source = [
      `page = read_chat(${JSON.stringify(targetId)}, limit=1)`,
      'tickets.create("Synthetic disclosure hold")',
      'return "done"',
    ].join('\n');
    const parentReq = openAi.holdNext({ lastUserText: parentPrompt });
    const parentTurn = await client.startDirectChat({
      chatId: parentId, content: parentPrompt, projectPath: executionDirs.project, agent: directAgents.openAi,
    });
    await withTimeout(parentReq.received, 15_000, () => 'Missing parent model request');
    expect(parentReq.releaseText(`<garcon-script>\n${source}\n</garcon-script>`)).toBe(true);
    expect((await client.waitForTurnTerminal(parentId, parentTurn.turnId)).type).toBe('agent-run-finished');

    const approval = await waitForApproval(() => client.get<ChatScriptPolicySnapshot>(`${policyUrl}?chatId=${parentId}`));
    const scriptOutcomes = async () => (await client.getMessages(parentId, { limit: 200 })).messages
      .filter(({ message }) => message.type === 'tool-result' && parseGarconScriptResultContent(message.content) !== null);
    expect(await scriptOutcomes()).toHaveLength(0);

    const targetPolicy = await client.get<ChatScriptPolicySnapshot>(`${policyUrl}?chatId=${targetId}`);
    const offRequest: SetChatScriptPermissionsRequest = {
      chatId: targetPolicy.chatId,
      transcriptViewId: targetPolicy.transcriptViewId,
      agentOwnershipEpoch: targetPolicy.agentOwnershipEpoch,
      policyRevision: targetPolicy.policyRevision,
      chatScriptPermissions: 'off',
    };
    await client.put(policyUrl, offRequest);

    const beforeDecision = client.markEvents();
    await client.post(`${policyUrl}/decision`, { chatId: parentId, approvalId: approval.approvalId, decision: 'deny' });
    await client.waitForEvent(
      (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === parentId
        && event.messages.some(({ message }) => message.type === 'tool-result' && parseGarconScriptResultContent(message.content) !== null),
      'script outcome row for revoked read guard', { afterIndex: beforeDecision, timeoutMs: 15_000 },
    );
    await waitForStableState(
      'parent script finished and idle after delivery refused',
      async () => {
        const [snapshot, policy] = await Promise.all([
          client.getChatSnapshot(parentId),
          client.get<ChatScriptPolicySnapshot>(`${policyUrl}?chatId=${parentId}`),
        ]);
        return { phase: snapshot.processingPhase, activities: policy.activities.length, approval: policy.approval !== null };
      },
      state => state.phase === null && state.activities === 0 && !state.approval,
      { timeoutMs: 15_000, intervalMs: 25 },
    );

    const outcomes = (await client.getMessages(parentId, { limit: 200 })).messages
      .map(({ message }) => message)
      .filter(message => message.type === 'tool-result' && parseGarconScriptResultContent(message.content) !== null);
    expect(outcomes).toHaveLength(1);
    const outcome = outcomes[0]!;
    expect(parseGarconScriptResultContent(outcome.type === 'tool-result' ? outcome.content : '')).toMatchObject({
      status: 'error', code: 'PERMISSION_DENIED', returnKind: 'silent', effectCount: 0,
    });
    expect(JSON.stringify(outcome)).not.toContain('Synthetic target reply content');
    const deliveredResults = openAi.requests().map(request => request.lastUserText)
      .filter(text => text.includes('<garcon-script-result'));
    expect(deliveredResults).toHaveLength(0);
  }, {
    prepareControllerWorkspace: prepareScriptWorkspace({ read_chats: 'allow', write_tickets: 'ask' }),
  });
}, 90_000);

const cases = [
  { name: 'fallthrough', source: 'answer = 1', value: undefined },
  { name: 'bare return', source: 'return', value: undefined },
  { name: 'None', source: 'return None', value: undefined },
  { name: 'computed None', source: 'return chat_data.get("missing")', value: null },
  { name: 'call without return', source: 'chat_id()', value: null },
  { name: 'false', source: 'return False', value: false },
  { name: 'None and tuple', source: 'return 1, None, (2, [None])', value: [1, null, [2, [null]]] },
  {
    name: 'unreturnable value',
    source: 'chat_data["synthetic"] = True\nreturn {"key": {1: 2}}',
    code: 'INVALID_RESULT', phase: 'result', line: 2,
    message: 'The return value contains a dictionary with a key of type `int`. Dictionary keys must be strings.',
  },
  {
    name: 'None in argument',
    source: 'chat_data["synthetic"] = True\nreturn list_child_chats(limit=None)',
    code: 'INVALID_ARGUMENT', phase: 'runtime', line: 2,
    message: 'An argument is a `NoneType`, which a call cannot take. Pass strings, numbers, booleans, lists or dictionaries with string keys, and leave an optional argument out instead of passing None.',
  },
  {
    name: 'None in state',
    source: 'chat_data["synthetic"] = None\nreturn 1',
    code: 'INVALID_CHAT_DATA', phase: 'chat_data',
    message: '`chat_data` cannot store a `NoneType`. Store strings, numbers, booleans, lists or dictionaries with string keys.',
  },
  { name: 'syntax', source: 'chat_data["synthetic"] = True\nreturn (', code: 'SYNTAX', phase: 'compile' },
] as const;

test('each script case preserves result and state semantics', async () => {
  const environment = await startScriptedClaudeTestEnvironment();
  try {
    await withIntegrationFixture('garcon-script-return-cases', async (fixture) => {
      for (const sample of cases) {
        const chatId = fixture.newChatId();
        const cursor = fixture.client.markEvents();
        const requestsBefore = environment.model.requests().length;
        environment.model.scriptTurn([claudeText(`<garcon-script>\n${sample.source}\n</garcon-script>`)]);
        let raw = '';
        let actual: Record<string, unknown> | undefined;
        const expectedFollowUp = !('value' in sample) || sample.value !== undefined;
        if (expectedFollowUp) environment.model.scriptTurn((request) => {
          raw = claudeModelInputText(request);
          actual = resultFromModelInput(raw);
          return [claudeText('Synthetic result received.')];
        });
        const accepted = await fixture.client.startChat({
          ...liveClaudeStartRequest({ chatId, projectPath: fixture.executionDirs.project, command: 'Evaluate the synthetic expression.' }),
          model: 'haiku',
        });
        expect((await fixture.client.waitForTurnTerminal(chatId, accepted.turnId)).type).toBe('agent-run-finished');
        const event = await fixture.client.waitForEvent(
          (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
            && event.messages.some(({ message }) => message.type === 'tool-result'
              && parseGarconScriptResultContent(message.content) !== null),
          'script result', { afterIndex: cursor, timeoutMs: 15_000 },
        );
        const resultMessage = event.messages.find(({ message }) => message.type === 'tool-result'
          && parseGarconScriptResultContent(message.content) !== null)?.message;
        const content = resultMessage?.type === 'tool-result'
          ? parseGarconScriptResultContent(resultMessage.content) : null;
        if (!content) {
          throw new Error('Missing script result message');
        }
        expect(content.effectCount).toBe(0);
        const policyUrl = `/api/v1/chats/script-permissions?chatId=${chatId}`;
        if (expectedFollowUp) {
          await fixture.client.waitForEvent(
            (next): next is ChatMessagesMessage => next.type === 'chat-messages' && next.chatId === chatId
              && next.messages.some(({ message }) => message.type === 'assistant-message' && message.content === 'Synthetic result received.'),
            'script model response', { afterIndex: cursor, timeoutMs: 15_000 },
          );
          expect(actual).not.toHaveProperty('effects');
          expect(actual).not.toHaveProperty('requestViewId');
          expect(actual).not.toHaveProperty('requestOrdinal');
          if (sample.name === 'computed None') {
            expect(raw).toContain('<garcon-script-result status="ok">\nnull\n</garcon-script-result>');
            expect(content.returnKind).toBe('value');
          }
          if (sample.name === 'call without return') {
            expect(raw).toContain('<garcon-script-result status="ok" />');
            expect(content.returnKind).toBe('none');
          }
          if ('code' in sample) {
            expect(actual).toMatchObject({
              status: 'error',
              error: {
                code: sample.code, phase: sample.phase,
                ...('message' in sample ? { message: sample.message, ...('line' in sample ? { line: sample.line } : {}) } : {}),
              },
              chatDataStatus: 'discarded',
            });
            expect(actual).not.toHaveProperty('value');
          } else {
            expect(actual).toMatchObject({ status: 'ok', value: sample.value });
          }
          await waitForStableState(
            `follow-up turn to finish for ${sample.name}`,
            async () => (await fixture.client.getChatSnapshot(chatId)).processingPhase,
            phase => phase === null,
            { timeoutMs: 15_000, intervalMs: 25 },
          );
        } else {
          expect(content.returnKind).toBe('silent');
          await waitForStableState(
            `script activities to finish for ${sample.name}`,
            async () => (await fixture.client.get<ChatScriptPolicySnapshot>(policyUrl)).activities.length,
            count => count === 0,
            { timeoutMs: 15_000, intervalMs: 25 },
          );
          const snapshot = await fixture.client.getChatSnapshot(chatId);
          const control = await fixture.client.getExecutionControl(chatId);
          expect({ phase: snapshot.processingPhase, queued: control.queue.entries.length })
            .toEqual({ phase: null, queued: 0 });
        }
        expect(environment.model.requests()).toHaveLength(requestsBefore + (expectedFollowUp ? 2 : 1));
        const path = join(fixture.dirs.workspace, 'transcript-ledgers', chatId, 'script_state.json');
        expect(await rejectionOf(access(path))).toMatchObject({ code: 'ENOENT' });
      }
      environment.model.assertSettled();
    }, { serverEnvironment: environment.serverEnvironment, prepareControllerWorkspace: prepareScriptWorkspace() });
  } finally {
    environment.dispose();
  }
}, 180_000);

test('deleting a direct child requires separate approval and cannot use a session grant', async () => {
  const environment = await startScriptedClaudeTestEnvironment();
  try {
    await withIntegrationFixture('garcon-script-child-delete', async (fixture) => {
      const parent = fixture.newChatId();
      const child = fixture.newChatId();
      const start = async (chatId: string, parentChatId?: string) => {
        environment.model.scriptTurn([claudeText('Synthetic chat initialized.')]);
        const started = await fixture.client.startChat({
          ...liveClaudeStartRequest({
            chatId, projectPath: fixture.executionDirs.project, command: 'Initialize the synthetic chat.',
          }),
          model: 'haiku',
          parentChatId,
        });
        expect((await fixture.client.waitForTurnTerminal(chatId, started.turnId)).type).toBe('agent-run-finished');
      };
      await start(parent);
      await start(child, parent);
      const route = '/api/v1/chats/script-permissions';
      const policy = () => fixture.client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${parent}`);
      expect((await policy()).effective.rules).toMatchObject({ run_child_chats: { value: 'deny' }, delete_child_chat: { value: 'ask' } });
      const decide = (approvalId: string, decision: 'deny' | 'allow-once') =>
        fixture.client.post<ChatScriptPolicySnapshot>(`${route}/decision`, { chatId: parent, approvalId, decision });
      const remove = async (decision: 'deny' | 'allow-once') => {
        const cursor = fixture.client.markEvents();
        environment.model.scriptTurn([claudeText(
          `<garcon-script>return delete_child_chat("${child}")</garcon-script>`,
        )]);
        let reply: Record<string, unknown> | undefined;
        environment.model.scriptTurn((request) => {
          reply = resultFromModelInput(request.lastUserText);
          return [claudeText('Synthetic deletion receipt received.')];
        });
        const turn = await runAfterScript(fixture.client, {
          ...liveClaudeRunRequest({ chatId: parent, command: 'Attempt to remove the child.' }),
          model: 'haiku',
        });
        await fixture.client.waitForTurnTerminal(parent, turn.turnId);
        const pending = await waitForApproval(policy);
        expect(pending.allowsSession).toBe(false);
        expect(pending.operation.details.join('\n')).toContain(child);
        expect((await fixture.client.listChats()).sessions.some(({ id }) => id === child)).toBe(true);
        await decide(pending.approvalId, decision);
        await fixture.client.waitForEvent(
          (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === parent
            && event.messages.some(({ message }) => message.type === 'assistant-message'
              && message.content === 'Synthetic deletion receipt received.'),
          'scripted model receives deletion result', { afterIndex: cursor },
        );
        await fixture.client.waitForEvent(
          (event): event is AgentRunFinishedMessage => event.type === 'agent-run-finished'
            && event.chatId === parent && event.turnId !== turn.turnId,
          'scripted deletion result turn settled', { afterIndex: cursor },
        );
        return reply && withScriptRow(fixture.client, parent, reply);
      };
      expect(await remove('deny')).toMatchObject({
        status: 'error', error: { code: 'USER_DENIED', function: 'delete_child_chat' }, effects: [],
      });
      const deleted = await remove('allow-once');
      expect(deleted?.status).toBe('ok');
      expect(deleted?.value).toEqual({ chat_id: child });
      expect(deleted?.effects).toEqual([{ callIndex: 0, kind: 'delete_child_chat', chatId: child, status: 'accepted' }]);
      expect((await fixture.client.listChats()).sessions.some(({ id }) => id === child)).toBe(false);
      expect(environment.model.requests()).toHaveLength(6);
      environment.model.assertSettled();
    }, { serverEnvironment: environment.serverEnvironment, prepareControllerWorkspace: prepareScriptWorkspace({ run_child_chats: 'deny' }) });
  } finally {
    environment.dispose();
  }
}, 90_000);

test('legacy scheduling uses the script approval and still returns a legacy receipt', async () => {
  const environment = await startScriptedClaudeTestEnvironment();
  try {
    await withIntegrationFixture('garcon-script-legacy-approval', async (fixture) => {
      const chatId = fixture.newChatId();
      const route = '/api/v1/chats/script-permissions';
      const cursor = fixture.client.markEvents();
      environment.model.scriptTurn([claudeText('<garcon-schedule in="60m">Synthetic future prompt.</garcon-schedule>')]);
      let input: string | undefined;
      environment.model.scriptTurn((request) => {
        input = claudeModelInputText(request);
        return [claudeText('Synthetic schedule receipt received.')];
      });
      const turn = await fixture.client.startChat({
        ...liveClaudeStartRequest({
          chatId, projectPath: fixture.executionDirs.project, command: 'Request the synthetic schedule.',
        }),
        model: 'haiku',
      });
      await fixture.client.waitForTurnTerminal(chatId, turn.turnId);
      const pending = await waitForApproval(() =>
        fixture.client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${chatId}`));
      expect(pending.operation.summary).toBe('Schedule a prompt in this chat');
      expect(pending.operation.details.join('\n')).toContain('Synthetic future prompt.');
      expect((await fixture.client.getScheduledPrompts()).prompts).toHaveLength(0);
      await fixture.client.post(`${route}/decision`, { chatId, approvalId: pending.approvalId, decision: 'allow-once' });
      await fixture.client.waitForEvent(
        (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
          && event.messages.some(({ message }) => message.type === 'assistant-message'
            && message.content === 'Synthetic schedule receipt received.'),
        'scripted model receives legacy schedule result', { afterIndex: cursor },
      );
      expect(input).toMatch(/<garcon-schedule-result [^>]*status="created"/u);
      expect(input).not.toContain('<garcon-script-result');
      expect(await fixture.client.getScheduledPrompts()).toMatchObject({
        revision: 1, prompts: [{
          enabled: true, target: { type: 'existing-chat', chatId, busyBehavior: 'queue' },
          prompt: '<garcon-schedule-action>\nSynthetic future prompt.\n</garcon-schedule-action>',
        }],
      });
      expect(await fixture.client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${chatId}`))
        .toMatchObject({ approval: null, sessionGrants: [] });
      expect(environment.model.requests()).toHaveLength(2);
      environment.model.assertSettled();
    }, { serverEnvironment: environment.serverEnvironment, prepareControllerWorkspace: scheduleWorkspace });
  } finally {
    environment.dispose();
  }
}, 90_000);

test.each(['provider', 'agent'] as const)('a Standard workspace asks before a Python delegation changes the %s route', async (change) => {
  const alternate = change === 'provider' ? FakeOpenAiServer.start() : undefined;
  try {
    await withIntegrationFixture(`garcon-script-change-${change}`, async (fixture) => {
      const { client, directAgents, fakeProviders, executionDirs } = fixture;
      const parentModel = fakeProviders.openAi;
      const childModel = alternate ?? fakeProviders.openAiResponses;
      const target = alternate
        ? { ...directAgents.openAi, provider: await client.createOpenAiProvider(alternate.baseUrl) }
        : directAgents.openAiResponses;
      const route = '/api/v1/chats/script-permissions';

      for (const decision of ['deny', 'allow-once', 'widen'] as const) {
        if (decision === 'widen' && change !== 'agent') continue;
        const chatIds = async () => (await client.listChats()).sessions.map(({ id }) => id).sort();
        const existing = await chatIds();
        const parent = fixture.newChatId();
        const prompt = `Evaluate synthetic ${change} delegation (${decision}).`;
        const childPrompt = `Synthetic ${change} child task (${decision}).`;
        const ref = `change-${change}-${decision}`;
        const mode = decision === 'widen' ? 'bypassPermissions' : 'default';
        const request = parentModel.holdNext({ lastUserText: prompt });
        const followUp = parentModel.holdNext({ matchesLastUserText: (text) => text.startsWith('<garcon-script-result') });
        const cursor = client.markEvents();
        const started = await client.startDirectChat({
          chatId: parent, content: prompt, projectPath: executionDirs.project, agent: directAgents.openAi,
        });
        expect((await request.received).body.model).toBe(directAgents.openAi.provider.model);
        const script = [
          '<garcon-script>',
          `return start_child_chat(prompt="${childPrompt}", agent_id="${target.agentId}",`,
          `  provider_id="${target.provider.providerId}", model="${target.provider.model}",`,
          `  permission_mode="${mode}", ref="${ref}")`,
          '</garcon-script>',
        ].join('\n');
        expect(request.releaseText(script)).toBe(true);
        expect((await client.waitForTurnTerminal(parent, started.turnId, { afterIndex: cursor })).type).toBe('agent-run-finished');

        const read = () => client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${parent}`);
        const children = async () => (await client.listChats()).sessions.filter(({ parentChatId }) => parentChatId === parent);
        const expectNoLaunch = async () => {
          expect(await chatIds()).toEqual([...existing, parent].sort());
          for (const model of [parentModel, childModel]) {
            expect(model.requests().filter(({ lastUserText }) => lastUserText === childPrompt)).toEqual([]);
          }
        };
        if (decision !== 'widen') {
          const approval = await waitForApproval(read);
          const { effective } = await read();
          expect(effective.rules.run_child_chats.value).toBe('ask');
          expect(approval.operation.summary).toBe('Start a delegated child');
          expect(approval.operation.details).toEqual(expect.arrayContaining([
            `${target.agentId} on ${client.executorId}`, `${target.provider.model} / default`, childPrompt,
          ]));
          await expectNoLaunch();
          await client.post(`${route}/decision`, { chatId: parent, approvalId: approval.approvalId, decision });
        }

        const receipt = await withTimeout(followUp.received, 15_000, () => `Missing script result for cross-${change} ${decision}`);
        const result = await withScriptRow(client, parent, resultFromModelInput(receipt.lastUserText));
        const followUpCursor = client.markEvents();
        expect(followUp.releaseText('Synthetic delegation result received.')).toBe(true);
        expect((await client.waitForTurnTerminal(parent, undefined, { afterIndex: followUpCursor })).type).toBe('agent-run-finished');
        expect((await read()).approval).toBeNull();
        if (decision !== 'allow-once') {
          expect(result).toMatchObject({
            status: 'error', error: { function: 'start_child_chat', code: decision === 'deny' ? 'USER_DENIED' : 'PERMISSION_DENIED' },
            effects: [],
          });
          await expectNoLaunch();
          continue;
        }

        expect((await childModel.waitForRequest({ lastUserText: childPrompt })).body.model).toBe(target.provider.model);
        const delegated = await children();
        expect(delegated).toHaveLength(1);
        const child = delegated[0]!;
        expect(await chatIds()).toEqual([...existing, parent, child.id].sort());
        const { chat } = await client.getChatSnapshot(child.id);
        expect(effectiveExecutorId(chat.executorId)).toBe(client.executorId);
        expect(chat).toMatchObject({
          agentId: target.agentId, apiProviderId: target.provider.providerId, modelEndpointId: target.provider.endpointId,
          modelProtocol: target.provider.protocol, model: target.provider.model, permissionMode: 'default',
        });
        const terminal = await client.waitForTurnTerminal(child.id, undefined, { afterIndex: cursor });
        expect(terminal.type).toBe('agent-run-finished');
        expect(result).toMatchObject({
          status: 'ok', value: { chat_id: child.id },
          effects: [{ kind: 'start_child_chat', status: 'accepted', chatId: child.id, ref }],
        });
        expect(childModel.requests().filter(({ lastUserText }) => lastUserText === childPrompt)).toHaveLength(1);
        expect(parentModel.requests().some(({ lastUserText }) => lastUserText === childPrompt)).toBe(false);
      }
      alternate?.assertNoProtocolViolations();
    }, { prepareControllerWorkspace: scheduleWorkspace });
  } finally {
    alternate?.stop();
  }
}, 90_000);

for (const fork of [false, true]) {
  test(`a Plan script cannot start a bypass child (${fork ? 'snapshot' : 'fresh'})`, async () => {
    const environment = await startScriptedClaudeTestEnvironment();
    try {
      await withIntegrationFixture(`garcon-script-no-widen-${fork}`, async (fixture) => {
        const chatId = fixture.newChatId();
        const cursor = fixture.client.markEvents();
        environment.model.scriptTurn([claudeText(
          `<garcon-script>return start_child_chat(prompt="Synthetic child work", copy_history=${fork ? "True" : "False"}, permission_mode="bypassPermissions")</garcon-script>`,
        )]);
        let result: Record<string, unknown> | undefined;
        environment.model.scriptTurn((request) => {
          result = resultFromModelInput(claudeModelInputText(request));
          return [claudeText('Synthetic refusal received.')];
        });
        const launch = await fixture.client.startChat({
          ...liveClaudeStartRequest({
            chatId, projectPath: fixture.executionDirs.project,
            command: 'Evaluate the synthetic delegation request.', permissionMode: 'plan',
          }),
          model: 'haiku',
        });
        await fixture.client.waitForTurnTerminal(chatId, launch.turnId);
        await fixture.client.waitForEvent(
          (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
            && event.messages.some(({ message }) => message.type === 'assistant-message'
              && message.content === 'Synthetic refusal received.'),
          'scripted model receives permission refusal', { afterIndex: cursor },
        );
        expect(await withScriptRow(fixture.client, chatId, result!)).toMatchObject({
          status: 'error', error: { code: 'PERMISSION_DENIED', function: 'start_child_chat' }, effects: [],
        });
        const policy = await fixture.client.get<ChatScriptPolicySnapshot>(
          `/api/v1/chats/script-permissions?chatId=${chatId}`);
        expect(policy.approval).toBeNull();
        expect((await fixture.client.listChats()).sessions.map(({ id }) => id)).toEqual([chatId]);
        expect(environment.model.requests()).toHaveLength(2);
        environment.model.assertSettled();
      }, { serverEnvironment: environment.serverEnvironment, prepareControllerWorkspace: prepareScriptWorkspace() });
    } finally {
      environment.dispose();
    }
  }, 90_000);
}

test('reading children before delegation still commits state and delivers the child ID', async () => {
  const environment = await startScriptedClaudeTestEnvironment();
  try {
    await withIntegrationFixture('garcon-script-read-then-start', async (fixture) => {
      const { client } = fixture;
      const parent = fixture.newChatId();
      const cursor = client.markEvents();
      const childPrompt = 'Review the synthetic task.';
      const reply = 'Synthetic child ID received.';
      environment.model.scriptTurn([claudeText([
        '<garcon-script>',
        'prior = list_child_chats()',
        'if len(prior["items"]) != 0:\n    return "unexpected child"',
        `child = start_child_chat(prompt="${childPrompt}", ref="review-child")`,
        'chat_data["id"] = child["chat_id"]',
        'return child["chat_id"]',
        '</garcon-script>',
      ].join('\n'))]);
      let result: Record<string, unknown> | undefined;
      for (let index = 0; index < 2; index++) {
        environment.model.scriptTurn((request) => {
          if (request.lastUserText.includes('<garcon-script-result')) {
            expect(result).toBeUndefined();
            result = resultFromModelInput(request.lastUserText);
            return [claudeText(reply)];
          }
          expect(request.lastUserText).toContain(childPrompt);
          return [claudeText('Synthetic review completed.')];
        });
      }
      const started = await client.startChat({
        ...liveClaudeStartRequest({
          chatId: parent, projectPath: fixture.executionDirs.project, command: 'Read the roster and delegate a synthetic review.',
        }),
        model: 'haiku',
      });
      expect((await client.waitForTurnTerminal(parent, started.turnId, { afterIndex: cursor })).type).toBe('agent-run-finished');
      const delivered = await client.waitForEvent(
        (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === parent
          && event.messages.some(({ message }) => message.type === 'assistant-message' && message.content === reply),
        'parent model acknowledges the child-ID result', { afterIndex: cursor },
      );
      const afterReply = client.events().lastIndexOf(delivered) + 1;
      expect((await client.waitForTurnTerminal(parent, undefined, { afterIndex: afterReply })).type).toBe('agent-run-finished');

      const sessions = (await client.listChats()).sessions;
      expect(sessions).toHaveLength(2);
      const child = sessions.find(({ parentChatId }) => parentChatId === parent);
      if (!child) throw new Error('Missing synthetic delegated child');
      const terminal = await client.waitForTurnTerminal(child.id, undefined, { afterIndex: cursor });
      expect(terminal.type).toBe('agent-run-finished');
      expect(await withScriptRow(client, parent, result!)).toMatchObject({
        status: 'ok', value: child.id,
        effects: [{ callIndex: 1, kind: 'start_child_chat', status: 'accepted', ref: 'review-child', chatId: child.id, turnId: terminal.turnId }],
      });
      const path = join(fixture.dirs.workspace, 'transcript-ledgers', parent, 'script_state.json');
      expect(JSON.parse(await readFile(path, 'utf8'))).toEqual({ version: 1, revision: 1, data: { id: child.id } });
      expect(environment.model.requests().filter(({ lastUserText }) => lastUserText.includes(childPrompt))).toHaveLength(1);
      expect(environment.model.requests()).toHaveLength(3);
      environment.model.assertSettled();
    }, { serverEnvironment: environment.serverEnvironment, prepareControllerWorkspace: prepareScriptWorkspace() });
  } finally {
    environment.dispose();
  }
}, 90_000);

test('start_child_chat inherits a non-default provider route while provider_id alone fails before launch', async () => {
  await withIntegrationFixture('garcon-script-route-inherit', async ({ client, directAgents, executionDirs, fakeProviders, newChatId }) => {
    const parent = newChatId();
    const baseRoute = directAgents.openAiResponses;
    const selectedModel = 'integration-responses-secondary';
    await client.put(`/api/v1/api-providers?id=${baseRoute.provider.providerId}`, {
      endpoint: {
        id: baseRoute.provider.endpointId,
        models: [
          { value: baseRoute.provider.model, label: 'Integration Responses Echo' },
          { value: selectedModel, label: 'Integration Responses Secondary' },
        ],
      },
    });
    const route = { ...baseRoute, provider: { ...baseRoute.provider, model: selectedModel } };
    const model = fakeProviders.openAiResponses;
    const cursor = client.markEvents();
    const invalidRequest = model.holdNext({ lastUserText: 'Reject missing model.' });
    const invalidFollowUp = model.holdNext({ lastUserTextIncludes: '<garcon-script-result' });
    const started = await client.startDirectChat({
      chatId: parent, content: 'Reject missing model.', projectPath: executionDirs.project, agent: route,
    });
    expect((await invalidRequest.received).body.model).toBe(route.provider.model);
    expect(invalidRequest.releaseText(
      `<garcon-script>return start_child_chat("Review", provider_id="${route.provider.providerId}")</garcon-script>`,
    )).toBe(true);
    expect((await client.waitForTurnTerminal(parent, started.turnId, { afterIndex: cursor })).type).toBe('agent-run-finished');
    const invalidResult = await withScriptRow(client, parent, resultFromModelInput((await withTimeout(invalidFollowUp.received, 15_000, () => 'Missing invalid start_child_chat result')).lastUserText));
    expect(invalidResult).toMatchObject({
      status: 'error', error: { code: 'INVALID_ARGUMENT' }, effects: [],
    });
    const afterInvalid = client.markEvents();
    expect(invalidFollowUp.releaseText('Rejected missing model.')).toBe(true);
    expect((await client.waitForTurnTerminal(parent, undefined, { afterIndex: afterInvalid })).type).toBe('agent-run-finished');
    expect((await client.listChats()).sessions.map(chat => chat.id)).toEqual([parent]);

    const childPrompt = 'Review the inherited route.';
    const launchRequest = model.holdNext({ lastUserText: 'Launch inherited child.' });
    const receiptFollowUp = model.holdNext({ lastUserTextIncludes: '<garcon-script-result' });
    const childRequest = model.holdNext({ lastUserText: childPrompt });
    const launchCursor = client.markEvents();
    const resumed = await runAfterScript(client, client.directRunRequest({
      chatId: parent, content: 'Launch inherited child.', agent: route,
    }));
    expect((await launchRequest.received).body.model).toBe(route.provider.model);
    expect(launchRequest.releaseText(
      `<garcon-script>return start_child_chat("${childPrompt}", ref="inherited-child")</garcon-script>`,
    )).toBe(true);
    expect((await client.waitForTurnTerminal(parent, resumed.turnId, { afterIndex: launchCursor })).type).toBe('agent-run-finished');
    const receiptInput = await withTimeout(receiptFollowUp.received, 15_000, () => 'Missing inherited start_child_chat receipt');
    const receipt = await withScriptRow(client, parent, resultFromModelInput(receiptInput.lastUserText));
    const receiptCursor = client.markEvents();
    expect(receiptFollowUp.releaseText('Launch receipt noted.')).toBe(true);
    expect((await client.waitForTurnTerminal(parent, undefined, { afterIndex: receiptCursor })).type).toBe('agent-run-finished');

    expect((await withTimeout(childRequest.received, 15_000, () => 'Missing inherited child request')).body.model).toBe(route.provider.model);
    expect(childRequest.releaseText('Inherited child done.')).toBe(true);
    const children = (await client.listChats()).sessions.filter(({ parentChatId }) => parentChatId === parent);
    expect(children).toHaveLength(1);
    const child = children[0]!;
    const { chat } = await client.getChatSnapshot(child.id);
    expect(effectiveExecutorId(chat.executorId)).toBe(client.executorId);
    expect(chat).toMatchObject({
      agentId: route.agentId, apiProviderId: route.provider.providerId, modelEndpointId: route.provider.endpointId,
      modelProtocol: route.provider.protocol, model: route.provider.model,
    });
    expect(receipt).toMatchObject({
      status: 'ok', effects: [{ kind: 'start_child_chat', status: 'accepted', ref: 'inherited-child', chatId: child.id }],
    });
  }, { prepareControllerWorkspace: prepareScriptWorkspace() });
}, 90_000);

async function waitForScriptCapability({ client }: IntegrationFixture, expected: boolean) {
  const deadline = performance.now() + 20_000;
  do {
    const { executors } = await client.get<{ executors: unknown }>('/api/v1/executors');
    const remote = parseExecutors(executors)?.find(executor => executor.id === client.executorId);
    if (!remote?.instanceId || remote.availability !== 'ready' || remote.bulk?.availability !== 'ready') {
      throw new Error('The selected executor must stay connected on both lanes during evaluator loss');
    }
    if (remote.executorServices.scriptEvaluation === expected) return remote.instanceId;
    await Bun.sleep(50);
  } while (performance.now() < deadline);
  throw new Error(`Executor ${client.executorId} did not publish scriptEvaluation=${expected}`);
}

async function interactivePreamble(fixture: IntegrationFixture) {
  const { client, executionDirs, directAgents, fakeProviders } = fixture;
  const chatId = fixture.newChatId();
  const content = 'Synthetic readiness check.';
  const catalog = await client.get<PreamblesSnapshot>('/api/v1/preambles');
  const marker = catalog.preambles.find(({ title }) => title === 'All calls');
  if (!marker) throw new Error('The script preamble was not installed');
  const request = fakeProviders.openAi.holdNext({ matchesLastUserText: text => text.includes(content) });
  const turn = await client.startDirectChat({
    chatId, content, projectPath: executionDirs.project, agent: directAgents.openAi, orderedPreambleIds: [marker.id],
  });
  const input = JSON.stringify((await request.received).body.messages);
  expect(request.releaseText('Synthetic check completed.')).toBe(true);
  expect((await client.waitForTurnTerminal(chatId, turn.turnId)).type).toBe('agent-run-finished');
  return input;
}

test('interactive script guidance shows keyword arguments for the enabled operations', async () => {
  await withIntegrationFixture('garcon-script-guidance', async fixture => {
    const guidance = await interactivePreamble(fixture);
    for (const example of [
      'copy_history=True', 'reply_parent(', "read_chat('1700000000000001', limit=5)",
      "add_chat_row('1700000000000002', 'Example progress note')",
    ]) {
      expect(guidance).toContain(example);
    }
  }, { prepareControllerWorkspace: prepareScriptWorkspace({
    read_chats: 'allow', manage_chats: 'allow',
  }, 'all-executors') });
}, 60_000);

for (const executionBackend of remoteBackendsForTrace()) {
  test(`script and producer readiness follows worker loss and recovery without restarting ${executionBackend}`, async () => {
    const root = await mkdtemp(join(tmpdir(), 'remote-script-readiness-'));
    try {
      const [binary] = executorLaunch(fileURLToPath(new URL('../../..', import.meta.url))).command;
      const suffix = process.platform === 'win32' ? '.exe' : '';
      const remoteExecutorBinary = join(root, 'garcon-executor' + suffix);
      const suspendSelfSpawn = await stageEvaluatorHost(binary, remoteExecutorBinary);
      await withIntegrationFixture('remote-script-readiness-' + executionBackend, async fixture => {
        const { client, executionDirs, directAgents } = fixture;
        const { agentId, provider } = directAgents.openAi;
        const intent = async (
          operation: 'start_chat_blocking' | 'collect_signals',
          settings = '',
        ): Promise<WorkflowPreviewRequest> => {
          const bundle = singleFileWorkflowBundle(`async def run(wf, inputs):
    return await wf.${operation}(
        "Check the synthetic sample.", name="child", permission_mode="default",
        model=create_model_spec(
            executor_id=${JSON.stringify(client.executorId)}, agent_id=${JSON.stringify(agentId)},
            model=${JSON.stringify(provider.model)}, provider_id=${JSON.stringify(provider.providerId)},
            endpoint_id=${JSON.stringify(provider.endpointId)},
        ),
        ${settings}
    )
workflow(name="Remote readiness", run=run)`);
          return {
            source: await saveWorkflowSource(client, bundle, `Remote readiness ${operation} ${settings.length}`), inputs: {}, budget: { maxLaunches: 1 },
            target: { executorId: client.executorId, projectPath: executionDirs.project, agentId },
          };
        };
        const scripted = await intent('start_chat_blocking', 'script_permissions={}');
        const producer = await intent('collect_signals', 'signal="finding", schema={"claim": "text"}');
        const ordinary = await intent('start_chat_blocking');
        const preview = (request: WorkflowPreviewRequest) =>
          client.post<WorkflowPreviewResponse>('/api/v1/workflows/preview', request);
        const available = async (request: WorkflowPreviewRequest) => {
          const result = await preview(request);
          expect(result.diagnostics.filter(diagnostic => diagnostic.severity === 'error')).toEqual([]);
          expect(result.previewDigest).not.toBe('');
          return result;
        };
        const instance = await waitForScriptCapability(fixture, true);
        await available(scripted);
        const approved = await available(producer);
        expect(await interactivePreamble(fixture)).toContain('return create_schedule(after=');
        const restoreSelfSpawn = await suspendSelfSpawn();
        try {
          const start: WorkflowStartRequest = {
            ...producer, requestId: crypto.randomUUID(), previewDigest: approved.previewDigest,
            confirmBypass: approved.requiresBypassConfirmation,
          };
          expect(await rejectionOf(client.post('/api/v1/workflows/runs', start))).toMatchObject({
            status: 409, body: { errorCode: 'WORKFLOW_PREVIEW_CHANGED' },
          });
          for (const request of [producer, scripted]) {
            const refused = await preview(request);
            expect(refused.previewDigest).toBe('');
            expect(refused.diagnostics).toContainEqual(expect.objectContaining({ code: 'workflow-script-unavailable' }));
          }
          expect(await waitForScriptCapability(fixture, false)).toBe(instance);
          await available(ordinary);
          expect(await interactivePreamble(fixture)).not.toContain('<garcon-script>');
        } finally {
          await restoreSelfSpawn();
        }
        await available(producer);
        expect(await waitForScriptCapability(fixture, true)).toBe(instance);
        await available(scripted);
        expect(await interactivePreamble(fixture)).toContain('return create_schedule(after=');
        const chatId = fixture.newChatId();
        const route = '/api/v1/chats/script-permissions';
        const run = directScripts(fixture, chatId);
        const result = await run('return create_schedule(after="60m", body="Synthetic recovery prompt.")', async () => {
          const approval = await waitForApproval(() => client.get<ChatScriptPolicySnapshot>(route + '?chatId=' + chatId));
          expect(approval.operation.summary).toBe('create_schedule');
          await client.post(route + '/decision', { chatId, approvalId: approval.approvalId, decision: 'deny' });
        });
        expect(result).toMatchObject({ status: 'error', error: { function: 'create_schedule', code: 'USER_DENIED' }, effects: [] });
        expect((await client.getScheduledPrompts()).prompts).toHaveLength(0);
      }, {
        executionBackend, remoteExecutorBinary, projectRoots: 'separate',
        prepareControllerWorkspace: scheduleWorkspace,
      });
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  }, 120_000);
}

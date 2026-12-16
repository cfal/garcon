import { parseTicketMutationReceipt } from '../../../contract/garcon-ticket-result.js';
import { enableAgentScripts, script, scriptResult } from '../../support/agent-scripts.js';
import { describe, expect, test } from 'bun:test';
import { mkdir, realpath, rename, symlink, writeFile } from 'node:fs/promises';
import { basename, join } from 'node:path';
import { parseTicketWriteResult } from '../../../contract/ticket-records.js';
import { parseTicketBootstrap, parseTicketCommentsPage, parseTicketDetail, parseTicketHistoryPage,
  parseTicketPage, parseTicketProjectDefault } from '../../../contract/ticket-responses.js';
import { messagesOfType } from '../../support/chat-assertions.js';
import { withTimeout } from '../../support/deferred.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { waitForReloadIdleActivity } from '../../support/reload-activity-barrier.js';

function ticketCommands(fixture: IntegrationFixture, chatId: string, projectPath = fixture.dirs.project) {
  let sequence = 0;
  return async (source: string) => {
    if (!sequence) await enableAgentScripts(fixture, { read_tickets: 'allow', write_tickets: 'allow' });
    const prompt = `Synthetic ticket instruction ${++sequence}.`;
    const initial = fixture.fakeProviders.openAi.holdNext({ lastUserText: prompt });
    const acknowledgment = fixture.fakeProviders.openAi.holdNext({});
    const input = { chatId, content: prompt, projectPath, agent: fixture.directAgents.openAi };
    const turn = sequence === 1 ? await fixture.client.startDirectChat(input) : await fixture.client.runDirectChat(input);
    await initial.received;
    initial.releaseText(script(`return tickets.${source}`));
    await fixture.client.waitForTurnTerminal(chatId, turn.turnId);
    const request = await acknowledgment.received;
    const result = scriptResult(request.lastUserText);
    expect(request.lastUserText.startsWith('<garcon-script-result>')).toBe(true);
    const cursor = fixture.client.markEvents();
    acknowledgment.releaseText('Synthetic acknowledgment received.');
    expect((await fixture.client.waitForTurnTerminal(chatId, undefined, { afterIndex: cursor })).type).toBe('agent-run-finished');
    const transcript = await fixture.client.getMessages(chatId);
    const notice = messagesOfType(transcript.messages, 'transcript-notice').find((message) =>
      message.detail?.type === 'script-outcome' && message.detail.requestViewId === result.requestViewId
      && message.detail.requestOrdinal === result.requestOrdinal);
    expect(notice?.detail).toMatchObject({ status: result.status, effectCount: result.effects.length });
    return result;
  };
}

function mutation(result: ReturnType<typeof scriptResult>) {
  expect(result).toMatchObject({ status: 'ok', effects: [{ kind: 'ticket_write', status: 'accepted' }] });
  const receipt = parseTicketMutationReceipt(result.effects[0]?.receipt);
  expect(result.value).toMatchObject({ ticket_id: receipt.ticketId, revision: receipt.revision });
  return receipt;
}

describe('Garcon ticket commands', () => {
  test('returns actionable parse feedback, accepts an explicit repair, and never replays it on reload or restart', async () => {
    await withIntegrationFixture('garcon-ticket-parse-feedback', async (fixture) => {
      const chatId = fixture.newChatId();
      await enableAgentScripts(fixture, { write_tickets: 'allow' });
      const prompt = 'Create the synthetic parser ticket.';
      const description = 'Synthetic <T>, <Event>, Record<string, unknown> && values.';
      const body = JSON.stringify({ ref: 'repair', title: 'Synthetic parser ticket', description, project: 'Synthetic project' });
      const markup = (value: string) => script(`return tickets.create(**${value})`);
      const malformed = markup(body.slice(0, -1));
      const initial = fixture.fakeProviders.openAi.holdNext({ lastUserText: prompt });
      const feedback = fixture.fakeProviders.openAi.holdNext({});
      const acknowledgment = fixture.fakeProviders.openAi.holdNext({});
      await fixture.client.startDirectChat({ chatId, content: prompt, projectPath: fixture.dirs.project, agent: fixture.directAgents.openAi });
      await initial.received;
      initial.releaseText(malformed);
      const feedbackRequest = await withTimeout(feedback.received, 10_000, () => 'Malformed ticket command received no agent feedback');
      expect(scriptResult(feedbackRequest.lastUserText)).toMatchObject({ status: 'error', error: { code: 'SYNTAX' }, effects: [] });
      expect(parseTicketPage(await fixture.client.get('/api/v1/tickets')).items).toEqual([]);
      feedback.releaseText(markup(body));
      const resultRequest = await acknowledgment.received;
      const result = scriptResult(resultRequest.lastUserText);
      const created = mutation(result);
      const cursor = fixture.client.markEvents();
      acknowledgment.releaseText('Synthetic ticket repair acknowledged.');
      await fixture.client.waitForTurnTerminal(chatId, undefined, { afterIndex: cursor });
      const assertTranscript = async () => {
        const transcript = await fixture.client.getMessages(chatId);
        expect(messagesOfType(transcript.messages, 'user-message').map((message) => message.content)).toEqual([prompt]);
        expect(messagesOfType(transcript.messages, 'assistant-message').map((message) => message.content)).not.toContain(malformed);
        const notices = messagesOfType(transcript.messages, 'transcript-notice');
        expect(notices.filter((message) => message.detail?.type === 'script-outcome' && message.detail.code === 'SYNTAX')).toHaveLength(1);
        expect(notices.filter((message) => message.detail?.type === 'script-outcome' && message.detail.status === 'ok')).toHaveLength(1);
        expect(JSON.stringify(transcript.messages)).not.toContain('garcon-script-result');
        expect(parseTicketPage(await fixture.client.get('/api/v1/tickets')).items).toHaveLength(1);
        expect(parseTicketDetail(await fixture.client.get(`/api/v1/tickets/detail?ticketId=${created.ticketId}`)).ticket.description).toBe(description);
        expect(parseTicketHistoryPage(await fixture.client.get(`/api/v1/tickets/history?ticketId=${created.ticketId}`)).items).toHaveLength(1);
      };
      await assertTranscript();
      await fixture.client.reloadChat(chatId);
      await assertTranscript();
      await fixture.restartGarcon();
      await assertTranscript();
    });
  }, 60_000);

  test('retains script outcomes for relationships and filters through native reload', async () => {
    await withIntegrationFixture('garcon-ticket-notices', async (fixture) => {
      const chatId = fixture.newChatId();
      const emit = ticketCommands(fixture, chatId);
      const first = mutation(await emit('create("Synthetic first", ref="first", project="Release")'));
      const second = mutation(await emit('create("Synthetic second", ref="second", project="Release")'));
      const link = await emit(`link("${first.ticketId}", 1, "${second.ticketId}", 1, "blocks", ref="link")`);
      const receipt = mutation(link);
      const unlink = await emit(`unlink("${first.ticketId}", ${receipt.revision}, "${second.ticketId}", ${receipt.relatedTicket!.revision}, "blocks", ref="unlink")`);
      expect(mutation(unlink)).toMatchObject({ ticketId: first.ticketId, revision: receipt.revision + 1, relatedTicket: { id: second.ticketId } });
      const filters = { project: 'Synthetic `<group> & [link](https://example.test)', priority: 1, label: 'ui' } as const;
      const list = await emit(`list(**${JSON.stringify(filters)})`);
      expect(list.status).toBe('ok');
      expect(list.value).toMatchObject({ items: [] });
      await emit('list()');
      const before = messagesOfType((await fixture.client.getMessages(chatId)).messages, 'transcript-notice')
        .filter((message) => message.detail?.type === 'script-outcome');
      const reloadCursor = fixture.client.markEvents();
      await fixture.client.reloadChat(chatId);
      const after = messagesOfType((await fixture.client.getMessages(chatId)).messages, 'transcript-notice')
        .filter((message) => message.detail?.type === 'script-outcome');
      expect(after.map(({ content, detail }) => ({ content, detail })))
        .toEqual(before.map(({ content, detail }) => ({ content, detail })));
      expect(before.every(notice => notice.title === 'Garcon Script')).toBe(true);
      expect(after.every(notice => notice.title === 'Script')).toBe(true);
      expect(after).toHaveLength(6);
      if (process.env.GARCON_TEST_TRACE_DIR) {
        await waitForReloadIdleActivity(fixture.client, chatId, reloadCursor);
      }
    });
  }, 60_000);

  test('uses the captured chat project when Git metadata is broken, through commands and HTTP defaults', async () => {
    await withIntegrationFixture('garcon-tickets-broken-git', async (fixture) => {
      const project = await realpath(fixture.dirs.project);
      await writeFile(join(fixture.dirs.project, '.git'), 'gitdir: synthetic-missing-metadata\n');
      const resolved = parseTicketProjectDefault(await fixture.client.post('/api/v1/tickets/project-default', {
        directory: fixture.dirs.project,
      }));
      expect(resolved).toEqual({ project: basename(project), kind: 'folder' });
      const emit = ticketCommands(fixture, fixture.newChatId());
      const created = mutation(await emit('create("Synthetic fallback ticket", ref="fallback")'));
      const detail = parseTicketDetail(await fixture.client.get(`/api/v1/tickets/detail?ticketId=${created.ticketId}`));
      expect(detail.ticket.project).toBe(basename(project));
    });
  });

  test('rejects defaults whose canonical context would be trimmed to a different path', async () => {
    await withIntegrationFixture('garcon-tickets-lossy-path', async (fixture) => {
      const sibling = join(fixture.dirs.project, 'context');
      await mkdir(sibling);
      for (const [index, suffix] of [' ', '\u00a0'].entries()) {
        const directory = `${sibling}${suffix}`;
        const alias = join(fixture.dirs.project, `alias-${index}`);
        await mkdir(directory);
        await symlink(directory, alias);
        for (const path of [directory, alias]) {
          expect(await rejectionOf(fixture.client.post('/api/v1/tickets/project-default', { directory: path }))).toMatchObject({ status: 503, body: { errorCode: 'TICKET_PROJECT_UNAVAILABLE' } });
        }
      }
    });
  });

  test('recovers an inferred project create receipt after restart when the chat project default becomes unavailable', async () => {
    await withIntegrationFixture('garcon-tickets-recover-default', async (fixture) => {
      const directory = join(fixture.dirs.project, 'context');
      await mkdir(directory);
      const chatId = fixture.newChatId();
      const emit = ticketCommands(fixture, chatId, directory);
      const create = 'create("Synthetic task", ref="original")';
      const first = mutation(await emit(create));
      mutation(await emit(`close("${first.ticketId}", ${first.revision}, "done", ref="close")`));
      await fixture.restartGarcon();

      const target = `${directory}\u00a0`;
      await rename(directory, target);
      await symlink(target, directory);
      expect(await rejectionOf(fixture.client.post('/api/v1/tickets/project-default', { directory })))
        .toMatchObject({ status: 503, body: { errorCode: 'TICKET_PROJECT_UNAVAILABLE' } });

      expect(await emit('create("Synthetic task", ref="fresh")'))
        .toMatchObject({ status: 'error', error: { code: 'TICKET_UNAVAILABLE' }, effects: [] });
      expect(mutation(await emit(create))).toEqual(first);
      const conflict = await emit('create("Changed task", ref="original")');
      expect(conflict).toMatchObject({ status: 'error', error: { code: 'TICKET_REQUEST_CONFLICT' } });
      for (const item of conflict.effects) {
        expect(item.status).toBe('rejected');
        expect(item.receipt).toBeUndefined();
      }

      await enableAgentScripts(fixture, { write_tickets: 'deny' });
      const denied = await emit(create);
      expect(denied).toMatchObject({ status: 'error', error: { code: 'PERMISSION_DENIED' }, effects: [] });
      expect(denied.value).toBeUndefined();
      expect(JSON.stringify(denied)).not.toContain(first.ticketId);
      const page = parseTicketPage(await fixture.client.get('/api/v1/tickets?includeClosed=true'));
      expect(page.items).toHaveLength(1);
      expect(page.items[0]).toMatchObject({ id: first.ticketId, status: 'closed' });
    });
  }, 60_000);

  test('shares attributed state with HTTP and preserves exact retries through native reload and restart', async () => {
    await withIntegrationFixture('garcon-tickets', async (fixture) => {
      const chatId = fixture.newChatId();
      const emit = ticketCommands(fixture, chatId);
      const create = 'create("Synthetic task", ref="create")';
      const first = mutation(await emit(create));
      const detail = parseTicketDetail(await fixture.client.get(`/api/v1/tickets/detail?ticketId=${first.ticketId}`));
      expect(detail.ticket.project).toBe(basename(fixture.dirs.project));
      expect(detail.ticket.createdBy).toEqual({ kind: 'chat', chatId, provenance: 'observed' });
      const list = await emit('list()');
      expect(list.value).toMatchObject({ items: [{ id: first.ticketId }] });
      const claimed = mutation(await emit(`claim("${first.ticketId}", 1, ref="claim")`));
      expect(claimed.status).toBe('in-progress');
      const comment = mutation(await emit(`comment("${first.ticketId}", "Synthetic progress.", ref="comment")`));
      const discussion = parseTicketCommentsPage(await fixture.client.get(`/api/v1/tickets/comments?ticketId=${first.ticketId}`));
      expect(discussion.items[0]?.author).toEqual({ kind: 'chat', chatId, provenance: 'observed' });
      expect(discussion.items[0]?.canEdit).toBe(false);
      const bootstrap = parseTicketBootstrap(await fixture.client.get('/api/v1/tickets/bootstrap'));
      expect(await rejectionOf(fixture.client.post('/api/v1/tickets/mutate', { expectedStoreId: bootstrap.storeId,
        requestId: crypto.randomUUID(), fromChatId: chatId, payload: { action: 'comment-delete', ticketId: first.ticketId,
          commentId: comment.comment!.id, expectedRevision: 1 } }))).toMatchObject({ status: 403, body: { errorCode: 'TICKET_FORBIDDEN' } });
      mutation(await emit(`edit_comment("${first.ticketId}", 1, "${comment.comment!.id}", "Edited progress.", ref="edit-comment")`));
      mutation(await emit(`close("${first.ticketId}", ${claimed.revision}, "done", ref="close")`));
      await fixture.client.reloadChat(chatId);
      expect(parseTicketPage(await fixture.client.get('/api/v1/tickets?includeClosed=true')).items).toHaveLength(1);
      const history = parseTicketHistoryPage(await fixture.client.get(`/api/v1/tickets/history?ticketId=${first.ticketId}`));
      expect(history.items.filter((entry) => entry.action === 'created')).toHaveLength(1);
      const messages = await fixture.client.getMessages(chatId);
      expect(messagesOfType(messages.messages, 'user-message').some((message) => message.content.startsWith('<garcon-script-result>'))).toBe(false);
      expect(messagesOfType(messages.messages, 'transcript-notice').some((message) => message.detail?.type === 'script-outcome')).toBe(true);
      await fixture.restartGarcon();
      const retried = mutation(await emit(create));
      expect(retried).toEqual(first);
      expect(parseTicketDetail(await fixture.client.get(`/api/v1/tickets/detail?ticketId=${first.ticketId}`)).ticket.status).toBe('closed');
      expect(parseTicketHistoryPage(await fixture.client.get(`/api/v1/tickets/history?ticketId=${first.ticketId}`)).items).toEqual(history.items);
    });
  }, 60_000);

  test('pages comments with exact revision fences and disables chat writes without disabling human management', async () => {
    await withIntegrationFixture('garcon-tickets-pages', async (fixture) => {
      const chatId = fixture.newChatId();
      const emit = ticketCommands(fixture, chatId);
      const first = mutation(await emit('create("Synthetic ticket", ref="create", project="Explicit group")'));
      const bootstrap = parseTicketBootstrap(await fixture.client.get('/api/v1/tickets/bootstrap'));
      for (let index = 0; index < 5; index++) {
        parseTicketWriteResult(await fixture.client.post('/api/v1/tickets/mutate', { expectedStoreId: bootstrap.storeId,
          requestId: crypto.randomUUID(), payload: { action: 'comment', ticketId: first.ticketId, body: `Synthetic comment ${index}.` } }));
      }
      const sequences = [];
      let before: number | null = null;
      let revision: number | undefined;
      do {
        const query = { ticket_id: first.ticketId, comment_limit: 2,
          ...(before ? { before_comment_sequence: before, expected_collection_revision: revision } : {}) };
        const result = await emit(`read(**${JSON.stringify(query)})`);
        expect(result.status).toBe('ok');
        const page = result.value as { comments: { items: { sequence: number }[]; next_before_sequence?: number }; collection_revision: number };
        sequences.push(...page.comments.items.map((comment) => comment.sequence));
        before = page.comments.next_before_sequence ?? null;
        revision = page.collection_revision;
      } while (before !== null);
      expect(sequences).toEqual([4, 5, 2, 3, 1]);
      const closed = mutation(await emit(`close("${first.ticketId}", 1, "done", ref="close")`));
      expect(closed.status).toBe('closed');
      const stale = await emit(`read("${first.ticketId}", comment_limit=2, before_comment_sequence=4, expected_collection_revision=${revision})`);
      expect(stale).toMatchObject({ status: 'error', error: { code: 'TICKET_COLLECTION_CHANGED' } });
      await fixture.client.updateSettings({ features: { agentCommands: { tickets: false } } });
      expect(await emit('list()')).toMatchObject({ status: 'ok' });
      expect(await emit('create("Blocked", ref="disabled", project="Synthetic")'))
        .toMatchObject({ status: 'error', error: { code: 'TICKET_COMMANDS_DISABLED' } });
      expect(parseTicketPage(await fixture.client.get('/api/v1/tickets?includeClosed=true')).items).toHaveLength(1);
      const human = parseTicketWriteResult(await fixture.client.post('/api/v1/tickets/mutate', {
        expectedStoreId: bootstrap.storeId, requestId: crypto.randomUUID(),
        payload: { action: 'create', input: { title: 'Human ticket', project: 'Explicit group' } },
      }));
      expect(human.ticket.createdBy.kind).toBe('user');
    });
  }, 60_000);

  test('preserves both comments across script envelope escaping', async () => {
    await withIntegrationFixture('garcon-tickets-markup-budget', async (fixture) => {
      const emit = ticketCommands(fixture, fixture.newChatId());
      const { ticketId } = mutation(await emit('create("Synthetic budget ticket", ref="budget", project="Explicit group")'));
      const { storeId } = parseTicketBootstrap(await fixture.client.get('/api/v1/tickets/bootstrap'));
      for (const label of ['First', 'Second']) {
        parseTicketWriteResult(await fixture.client.post('/api/v1/tickets/mutate', {
          expectedStoreId: storeId, requestId: crypto.randomUUID(),
          payload: { action: 'comment', ticketId, body: `${label}: ${'&'.repeat(6000)}` },
        }));
      }
      const result = await emit(`read("${ticketId}", comment_limit=2)`);
      expect(result).toMatchObject({ status: 'ok', value: { comments: { items: [
        { sequence: 1, body: `First: ${'&'.repeat(6000)}` },
        { sequence: 2, body: `Second: ${'&'.repeat(6000)}` },
      ] } } });
      const http = parseTicketDetail(await fixture.client.get(`/api/v1/tickets/detail?ticketId=${ticketId}&commentLimit=2`));
      expect(http.comments.items.map(({ sequence }) => sequence)).toEqual([1, 2]);
    });
  }, 60_000);
});

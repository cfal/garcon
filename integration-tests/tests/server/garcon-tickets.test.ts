import { setExecutorScriptRules } from '../../support/garcon-script.js';
import { describe, expect, test } from 'bun:test';
import { mkdir, realpath, symlink, writeFile } from 'node:fs/promises';
import { basename, join } from 'node:path';
import { garconTicketResultContent, parseGarconTicketResult, ticketCommandOutcome, type GarconTicketResult } from '../../../contract/garcon-ticket-result.js';
import { ticketCommandNoticeText } from '../../../contract/ticket-command-notice.js';
import { TICKET_LIMITS } from '../../../contract/tickets.js';
import { escapeGarconXmlText } from '../../../contract/garcon-command-envelope.js';
import { parseTicketWriteResult } from '../../../contract/ticket-records.js';
import { parseTicketBootstrap, parseTicketCommentsPage, parseTicketDetail, parseTicketHistoryPage,
  parseTicketPage, parseTicketProjectDefault } from '../../../contract/ticket-responses.js';
import { messagesOfType } from '../../support/chat-assertions.js';
import { parseGarconCommandRejection, garconCommandRejectionContent } from '../../../contract/garcon-command-rejection.js';
import { withTimeout } from '../../support/deferred.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { waitForReloadIdleActivity } from '../../support/reload-activity-barrier.js';

function ticketCommands(fixture: IntegrationFixture, chatId: string) {
  let sequence = 0;
  return async (markup: string): Promise<GarconTicketResult> => {
    const prompt = `Synthetic ticket instruction ${++sequence}.`;
    const initial = fixture.fakeProviders.openAi.holdNext({ lastUserText: prompt });
    const acknowledgment = fixture.fakeProviders.openAi.holdNext({});
    const input = { chatId, content: prompt, projectPath: fixture.dirs.project, agent: fixture.directAgents.openAi };
    const turn = sequence === 1 ? await fixture.client.startDirectChat(input) : await fixture.client.runDirectChat(input);
    await initial.received;
    initial.releaseText(markup);
    await fixture.client.waitForTurnTerminal(chatId, turn.turnId);
    const request = await acknowledgment.received;
    const result = parseGarconTicketResult(request.lastUserText);
    if (!result) throw new Error('Missing exact ticket result envelope');
    expect(request.lastUserText).toBe(garconTicketResultContent(result));
    await fixture.fakeProviders.openAi.waitForRequest({ lastUserText: garconTicketResultContent(result) });
    const cursor = fixture.client.markEvents();
    acknowledgment.releaseText('Synthetic acknowledgment received.');
    expect((await fixture.client.waitForTurnTerminal(chatId, undefined, { afterIndex: cursor })).type).toBe('agent-run-finished');
    const transcript = await fixture.client.getMessages(chatId);
    const notice = messagesOfType(transcript.messages, 'transcript-notice').find((message) =>
      message.detail?.type === 'ticket-command-outcome' && message.detail.requestViewId === result.requestViewId
      && message.detail.requestOrdinal === result.requestOrdinal);
    expect(notice?.detail).toEqual(ticketCommandOutcome(result));
    expect(notice?.content).toBe(ticketCommandNoticeText(ticketCommandOutcome(result)));
    expect(notice?.title).toBeUndefined();
    return result;
  };
}

function mutation(result: GarconTicketResult) {
  expect(result.status).toBe('ok');
  if (result.status !== 'ok' || !('revision' in result.data)) throw new Error('Expected ticket mutation receipt');
  return result.data;
}

describe('Garcon ticket commands', () => {
  test('returns actionable parse feedback, accepts an explicit repair, and never replays it on reload or restart', async () => {
    await withIntegrationFixture('garcon-ticket-parse-feedback', async (fixture) => {
      await setExecutorScriptRules(fixture, { write_tickets: 'allow' });
      const chatId = fixture.newChatId();
      const prompt = 'Create the synthetic parser ticket.';
      const description = 'Synthetic <T>, <Event>, Record<string, unknown> && values.';
      const body = JSON.stringify({ title: 'Synthetic parser ticket', description, project: 'Synthetic project' });
      const markup = (value: string) => `<garcon-ticket-create ref="parse-repair">${value}</garcon-ticket-create>`;
      const malformed = markup(body);
      const initial = fixture.fakeProviders.openAi.holdNext({ lastUserText: prompt });
      const feedback = fixture.fakeProviders.openAi.holdNext({});
      const acknowledgment = fixture.fakeProviders.openAi.holdNext({});
      await fixture.client.startDirectChat({ chatId, content: prompt, projectPath: fixture.dirs.project, agent: fixture.directAgents.openAi });
      await initial.received;
      initial.releaseText(malformed);
      const feedbackRequest = await withTimeout(feedback.received, 10_000, () => 'Malformed ticket command received no agent feedback');
      const rejection = parseGarconCommandRejection(feedbackRequest.lastUserText);
      if (!rejection) throw new Error('Expected exact command rejection envelope');
      expect(feedbackRequest.lastUserText).toBe(garconCommandRejectionContent(rejection));
      expect(rejection.issues).toEqual([{ command: 'ticket-create', reason: 'malformed', edge: 'leading' }]);
      expect(rejection.message).toContain('serialize the JSON first');
      expect(rejection.message).toContain('&& becomes &amp;&amp;');
      expect(parseTicketPage(await fixture.client.get('/api/v1/tickets')).items).toEqual([]);
      feedback.releaseText(markup(escapeGarconXmlText(body)));
      const resultRequest = await acknowledgment.received;
      const result = parseGarconTicketResult(resultRequest.lastUserText);
      if (!result) throw new Error('Expected normal ticket result after explicit repair');
      const created = mutation(result);
      const cursor = fixture.client.markEvents();
      acknowledgment.releaseText('Synthetic ticket repair acknowledged.');
      await fixture.client.waitForTurnTerminal(chatId, undefined, { afterIndex: cursor });
      const assertTranscript = async () => {
        const transcript = await fixture.client.getMessages(chatId);
        expect(messagesOfType(transcript.messages, 'user-message').map((message) => message.content)).toEqual([prompt]);
        expect(messagesOfType(transcript.messages, 'assistant-message').map((message) => message.content)).toContain(malformed);
        const notices = messagesOfType(transcript.messages, 'transcript-notice');
        expect(notices.filter((message) => message.content.startsWith('Garcon could not parse a ticket-create command.'))).toHaveLength(1);
        expect(notices.filter((message) => message.detail?.type === 'ticket-command-outcome')).toHaveLength(1);
        expect(JSON.stringify(transcript.messages)).not.toContain('garcon-command-rejection-input');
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

  test('retains descriptive relationship and filter notices through native reload', async () => {
    await withIntegrationFixture('garcon-ticket-notices', async (fixture) => {
      await setExecutorScriptRules(fixture, { write_tickets: 'allow' });
      const chatId = fixture.newChatId();
      const emit = ticketCommands(fixture, chatId);
      const first = mutation(await emit('<garcon-ticket-create ref="first">{"title":"Synthetic first","project":"Release"}</garcon-ticket-create>'));
      const second = mutation(await emit('<garcon-ticket-create ref="second">{"title":"Synthetic second","project":"Release"}</garcon-ticket-create>'));
      const link = await emit(`<garcon-ticket-link ref="link" ticket-id="${first.ticketId}" expected-revision="1">{"targetId":"${second.ticketId}","targetRevision":1,"kind":"blocks"}</garcon-ticket-link>`);
      expect(ticketCommandNoticeText(ticketCommandOutcome(link))).toBe(`${first.ticketId} updated, added blocking link to ${second.ticketId}`);
      const receipt = mutation(link);
      const unlink = await emit(`<garcon-ticket-unlink ref="unlink" ticket-id="${first.ticketId}" expected-revision="${receipt.revision}">{"targetId":"${second.ticketId}","targetRevision":${receipt.relatedTicket!.revision},"kind":"blocks"}</garcon-ticket-unlink>`);
      expect(ticketCommandNoticeText(ticketCommandOutcome(unlink))).toBe(`${first.ticketId} updated, removed blocking link to ${second.ticketId}`);
      const filters = { project: 'Synthetic `<group> & [link](https://example.test)', priority: 1, label: 'ui' } as const;
      const list = await emit(`<garcon-ticket-list>${escapeGarconXmlText(JSON.stringify(filters))}</garcon-ticket-list>`);
      expect(list.status).toBe('ok');
      expect(list.context).toEqual({ filters });
      await emit('<garcon-ticket-list />');
      const before = messagesOfType((await fixture.client.getMessages(chatId)).messages, 'transcript-notice')
        .filter((message) => message.detail?.type === 'ticket-command-outcome');
      const reloadCursor = fixture.client.markEvents();
      await fixture.client.reloadChat(chatId);
      const after = messagesOfType((await fixture.client.getMessages(chatId)).messages, 'transcript-notice')
        .filter((message) => message.detail?.type === 'ticket-command-outcome');
      expect(after.map(({ content, title, detail }) => ({ content, title, detail })))
        .toEqual(before.map(({ content, title, detail }) => ({ content, title, detail })));
      expect(after).toHaveLength(6);
      if (process.env.GARCON_TEST_TRACE_DIR) {
        await waitForReloadIdleActivity(fixture.client, chatId, reloadCursor);
      }
    });
  }, 60_000);

  test('uses the captured chat project when Git metadata is broken, through commands and HTTP defaults', async () => {
    await withIntegrationFixture('garcon-tickets-broken-git', async (fixture) => {
      await setExecutorScriptRules(fixture, { write_tickets: 'allow' });
      const project = await realpath(fixture.dirs.project);
      await writeFile(join(fixture.dirs.project, '.git'), 'gitdir: synthetic-missing-metadata\n');
      const resolved = parseTicketProjectDefault(await fixture.client.post('/api/v1/tickets/project-default', {
        directory: fixture.dirs.project,
      }));
      expect(resolved).toEqual({ project: basename(project), kind: 'folder' });
      const emit = ticketCommands(fixture, fixture.newChatId());
      const created = mutation(await emit('<garcon-ticket-create ref="fallback">{"title":"Synthetic fallback ticket"}</garcon-ticket-create>'));
      const detail = parseTicketDetail(await fixture.client.get(`/api/v1/tickets/detail?ticketId=${created.ticketId}`));
      expect(detail.ticket.project).toBe(basename(project));
    });
  });

  test('rejects defaults whose canonical context would be trimmed to a different path', async () => {
    await withIntegrationFixture('garcon-tickets-lossy-path', async (fixture) => {
      await setExecutorScriptRules(fixture, { write_tickets: 'allow' });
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

  test('shares attributed state with HTTP and preserves exact retries through native reload and restart', async () => {
    await withIntegrationFixture('garcon-tickets', async (fixture) => {
      await setExecutorScriptRules(fixture, { write_tickets: 'allow' });
      const chatId = fixture.newChatId();
      const emit = ticketCommands(fixture, chatId);
      const create = '<garcon-ticket-create ref="create">{"title":"Synthetic task"}</garcon-ticket-create>';
      const first = mutation(await emit(create));
      const detail = parseTicketDetail(await fixture.client.get(`/api/v1/tickets/detail?ticketId=${first.ticketId}`));
      expect(detail.ticket.project).toBe(basename(fixture.dirs.project));
      expect(detail.ticket.createdBy).toEqual({ kind: 'chat', chatId, provenance: 'observed' });
      const list = await emit('<garcon-ticket-list />');
      if (list.command !== 'list' || list.status !== 'ok') throw new Error('Expected list response');
      expect(list.data.items.map((ticket) => ticket.id)).toEqual([first.ticketId]);
      const claimed = mutation(await emit(`<garcon-ticket-claim ref="claim" ticket-id="${first.ticketId}" expected-revision="1" />`));
      expect(claimed.status).toBe('in-progress');
      const comment = mutation(await emit(`<garcon-ticket-comment ref="comment" ticket-id="${first.ticketId}">Synthetic progress.</garcon-ticket-comment>`));
      const discussion = parseTicketCommentsPage(await fixture.client.get(`/api/v1/tickets/comments?ticketId=${first.ticketId}`));
      expect(discussion.items[0]?.author).toEqual({ kind: 'chat', chatId, provenance: 'observed' });
      expect(discussion.items[0]?.canEdit).toBe(false);
      const bootstrap = parseTicketBootstrap(await fixture.client.get('/api/v1/tickets/bootstrap'));
      expect(await rejectionOf(fixture.client.post('/api/v1/tickets/mutate', { expectedStoreId: bootstrap.storeId,
        requestId: crypto.randomUUID(), fromChatId: chatId, payload: { action: 'comment-delete', ticketId: first.ticketId,
          commentId: comment.comment!.id, expectedRevision: 1 } }))).toMatchObject({ status: 403, body: { errorCode: 'TICKET_FORBIDDEN' } });
      mutation(await emit(`<garcon-ticket-comment-edit ref="edit-comment" ticket-id="${first.ticketId}" comment-id="${comment.comment!.id}" expected-revision="1">Edited progress.</garcon-ticket-comment-edit>`));
      mutation(await emit(`<garcon-ticket-close ref="close" ticket-id="${first.ticketId}" expected-revision="${claimed.revision}" />`));
      await fixture.client.reloadChat(chatId);
      expect(parseTicketPage(await fixture.client.get('/api/v1/tickets?includeClosed=true')).items).toHaveLength(1);
      const history = parseTicketHistoryPage(await fixture.client.get(`/api/v1/tickets/history?ticketId=${first.ticketId}`));
      expect(history.items.filter((entry) => entry.action === 'created')).toHaveLength(1);
      const messages = await fixture.client.getMessages(chatId);
      expect(messagesOfType(messages.messages, 'user-message').some((message) => message.content.startsWith('<garcon-ticket-'))).toBe(false);
      expect(messagesOfType(messages.messages, 'transcript-notice').some((message) => message.detail?.type === 'ticket-command-outcome')).toBe(true);
      await fixture.restartGarcon();
      const retried = mutation(await emit(create));
      expect(retried).toEqual(first);
      expect(parseTicketDetail(await fixture.client.get(`/api/v1/tickets/detail?ticketId=${first.ticketId}`)).ticket.status).toBe('closed');
      expect(parseTicketHistoryPage(await fixture.client.get(`/api/v1/tickets/history?ticketId=${first.ticketId}`)).items).toEqual(history.items);
    });
  }, 60_000);

  test('pages comments with exact revision fences and disables commands without disabling human management', async () => {
    await withIntegrationFixture('garcon-tickets-pages', async (fixture) => {
      await setExecutorScriptRules(fixture, { write_tickets: 'allow' });
      const chatId = fixture.newChatId();
      const emit = ticketCommands(fixture, chatId);
      const first = mutation(await emit('<garcon-ticket-create ref="create">{"title":"Synthetic ticket","project":"Explicit group"}</garcon-ticket-create>'));
      const bootstrap = parseTicketBootstrap(await fixture.client.get('/api/v1/tickets/bootstrap'));
      for (let index = 0; index < 5; index++) {
        parseTicketWriteResult(await fixture.client.post('/api/v1/tickets/mutate', { expectedStoreId: bootstrap.storeId,
          requestId: crypto.randomUUID(), payload: { action: 'comment', ticketId: first.ticketId, body: `Synthetic comment ${index}.` } }));
      }
      const sequences = [];
      let before: number | null = null;
      let revision: number | undefined;
      do {
        const query = { includeDescription: false, commentLimit: 2,
          ...(before ? { beforeCommentSequence: before, expectedCollectionRevision: revision } : {}) };
        const result = await emit(`<garcon-ticket-read ticket-id="${first.ticketId}">${JSON.stringify(query)}</garcon-ticket-read>`);
        if (result.command !== 'read' || result.status !== 'ok') throw new Error('Expected read page');
        sequences.push(...result.data.comments.items.map((comment) => comment.sequence));
        before = result.data.comments.nextBeforeSequence;
        revision = result.data.collectionRevision;
      } while (before !== null);
      expect(sequences).toEqual([4, 5, 2, 3, 1]);
      const closed = mutation(await emit(`<garcon-ticket-close ref="close" ticket-id="${first.ticketId}" expected-revision="1" />`));
      expect(closed.status).toBe('closed');
      const stale = await emit(`<garcon-ticket-read ticket-id="${first.ticketId}">{"commentLimit":2,"beforeCommentSequence":4,"expectedCollectionRevision":${revision}}</garcon-ticket-read>`);
      expect(stale).toMatchObject({ status: 'error', errorCode: 'TICKET_COLLECTION_CHANGED' });
      await setExecutorScriptRules(fixture, { write_tickets: 'deny', read_tickets: 'deny' });
      expect(await emit('<garcon-ticket-list />')).toMatchObject({ status: 'error', errorCode: 'TICKET_FORBIDDEN' });
      const human = parseTicketWriteResult(await fixture.client.post('/api/v1/tickets/mutate', {
        expectedStoreId: bootstrap.storeId, requestId: crypto.randomUUID(),
        payload: { action: 'create', input: { title: 'Human ticket', project: 'Explicit group' } },
      }));
      expect(human.ticket.createdBy.kind).toBe('user');
    });
  }, 60_000);

  test('pages markup replies by escaped envelope size instead of HTTP JSON size', async () => {
    await withIntegrationFixture('garcon-tickets-markup-budget', async (fixture) => {
      await setExecutorScriptRules(fixture, { write_tickets: 'allow' });
      const emit = ticketCommands(fixture, fixture.newChatId());
      const { ticketId } = mutation(await emit('<garcon-ticket-create ref="budget">{"title":"Synthetic budget ticket","project":"Explicit group"}</garcon-ticket-create>'));
      const { storeId } = parseTicketBootstrap(await fixture.client.get('/api/v1/tickets/bootstrap'));
      for (const label of ['First', 'Second']) {
        parseTicketWriteResult(await fixture.client.post('/api/v1/tickets/mutate', {
          expectedStoreId: storeId, requestId: crypto.randomUUID(),
          payload: { action: 'comment', ticketId, body: `${label}: ${'&'.repeat(6000)}` },
        }));
      }
      const result = await emit(`<garcon-ticket-read ticket-id="${ticketId}">{"commentLimit":2}</garcon-ticket-read>`);
      if (result.command !== 'read' || result.status !== 'ok') throw new Error('Expected a bounded read page');
      expect(Buffer.byteLength(garconTicketResultContent(result))).toBeLessThanOrEqual(TICKET_LIMITS.markupBytes);
      expect(result.data.comments.items.map(({ sequence }) => sequence)).toEqual([2]);
      expect(result.data.comments.nextBeforeSequence).toBe(2);
      const http = parseTicketDetail(await fixture.client.get(`/api/v1/tickets/detail?ticketId=${ticketId}&commentLimit=2`));
      expect(http.comments.items.map(({ sequence }) => sequence)).toEqual([1, 2]);
    });
  }, 60_000);
});

import { expect, test } from 'bun:test';
import { Database } from 'bun:sqlite';
import { join } from 'node:path';
import { GarconWsRequestError } from '../../support/garcon-client.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';

test('[TLV5-TEST.09-SERVER-01] keeps fenced append and replay diagnostics free of transcript contents', async () => {
  const prompt = 'synthetic-private-ledger-prompt';
  const append = 'synthetic-private-append-body';
  const appendCause = 'synthetic-private-sqlite-append-cause';
  const replayCause = 'synthetic-private-malformed-replay-body';
  await withIntegrationFixture('ledger-diagnostic-privacy', async (fixture) => {
    const chatId = fixture.newChatId();
    const held = fixture.fakeProviders.openAi.holdNext({ lastUserText: prompt });
    const accepted = await fixture.client.startDirectChat({
      chatId,
      content: prompt,
      projectPath: fixture.dirs.project,
      agent: fixture.directAgents.openAi,
    });
    await held.received;
    held.releaseEcho();
    expect((await fixture.client.waitForTurnTerminal(chatId, accepted.turnId)).type).toBe('agent-run-finished');

    const page = await fixture.client.getMessages(chatId);
    const view = page.transcriptViewId;
    const assistant = page.messages.find(({ message }) => message.type === 'assistant-message');
    expect(assistant).toBeDefined();
    const db = new Database(join(fixture.dirs.workspace, 'transcript-ledgers', chatId, 'ledger.sqlite'));
    try {
      db.exec(`CREATE TRIGGER refuse_diagnostic_append BEFORE INSERT ON transcript_rows
        WHEN NEW.kind = 'notice' BEGIN SELECT RAISE(ABORT, '${appendCause}'); END;`);
      const response = await fixture.client.fetch('/api/v1/chats/rows', {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({
          chatId, transcriptViewId: view, clientRequestId: 'sentinel-request', clientMessageId: 'sentinel-append',
          presentation: { style: 'notice' }, format: 'plain', disclosure: 'expanded', content: append,
        }),
      });
      expect(response.status).toBe(422);
      expect(await response.json()).toEqual({
        success: false, error: 'Chat transcript is unavailable.', errorCode: 'TRANSCRIPT_UNAVAILABLE', retryable: false,
      });
      expect(db.query('SELECT ordinal FROM transcript_rows WHERE client_message_id = ?').get('sentinel-append')).toBeNull();

      expect(db.query('UPDATE transcript_rows SET payload_json = ? WHERE view_id = ? AND ordinal = ?')
        .run(replayCause, view, assistant!.ordinal).changes).toBe(1);
      const failure = await rejectionOf(fixture.client.subscribe(chatId, view, 0));
      expect(failure).toBeInstanceOf(GarconWsRequestError);
      if (!(failure instanceof GarconWsRequestError)) throw failure;
      expect(failure.response).toMatchObject({
        chatId, requestType: 'chat-subscribe', code: 'HISTORY_LOAD_FAILED',
        message: 'The transcript ledger is unavailable', retryable: false,
      });
    } finally {
      db.close();
    }

    await fixture.client.disconnect();
    await fixture.garcon.stop();
    const logs = fixture.garcon.capturedOutput();
    const appendWarnings = logs.split('\n').filter((line) =>
      line.includes('Chat row mutation encountered a fenced transcript ledger.'));
    expect(appendWarnings).toHaveLength(1);
    expect(logs).toContain('SQLITE_CONSTRAINT_TRIGGER');
    expect(logs).not.toContain('Transcript ledger read is fenced.');
    expect(logs).not.toContain('ws: chat error:');
    for (const sentinel of [prompt, append, appendCause, replayCause]) {
      expect(logs).not.toContain(sentinel);
    }
  }, { serverEnvironment: { GARCON_LOG_LEVEL: 'info' } });
});

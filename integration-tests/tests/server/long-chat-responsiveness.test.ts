import { expect, test } from 'bun:test';
import { appendFile, readFile } from 'node:fs/promises';
import type { ChatDetailsResponse } from '../../../contract/chat-details.js';
import type { ChatHandoffArtifactResponse } from '../../../contract/chat-handoff-artifact-contracts.js';
import type { AddChatRowRequest, AddChatRowResponse } from '../../../contract/chat-row-contracts.js';
import { isCompleteTranscriptAnchorResponse, parseTranscriptAnchorResponse, type TranscriptAnchorRequest } from '../../../contract/transcript-anchor-page.js';
import {
  type IntegrationFixture,
  withIntegrationFixture,
} from '../../support/integration-fixture.js';
import { withPingProbe } from '../../support/ping-probe.js';

const TURNS = 15_000;
const BODY = 'Synthetic long-chat content with generic identifiers and no real data. '.repeat(3);
const MAX_PING_ROUND_TRIP_MS = 500;

test('a long chat reloads, reads combined history, forks, and renders while the server stays responsive', async () => {
  await withIntegrationFixture('long-chat-responsiveness', async (fixture) => {
    const chatId = fixture.newChatId();
    const started = await fixture.client.startDirectChat({
      chatId,
      content: 'long-chat-seed',
      projectPath: fixture.dirs.project,
      agent: fixture.directAgents.openAi,
    });
    await fixture.client.waitForTurnTerminal(chatId, started.turnId);
    await appendSyntheticHistory(await directSessionPath(fixture, chatId), TURNS);

    const responsiveness = await withPingProbe(fixture.client, async () => {
      const reloaded = await fixture.client.reloadChat(chatId);
      const notice = await fixture.client.post<AddChatRowResponse>('/api/v1/chats/rows', {
        clientRequestId: 'synthetic-responsiveness-request',
        clientMessageId: 'synthetic-responsiveness-row',
        chatId,
        transcriptViewId: reloaded.transcriptViewId,
        presentation: { style: 'notice' },
        format: 'plain',
        disclosure: 'expanded',
        content: 'Synthetic non-anchor row.',
      } satisfies AddChatRowRequest);
      const request: TranscriptAnchorRequest = { chatId, direction: 'backward', anchorsRemaining: 200 };
      const combined = parseTranscriptAnchorResponse(request,
        await fixture.client.post<unknown>('/api/v1/chats/combined-messages', request));
      if (!isCompleteTranscriptAnchorResponse(combined)) throw new Error('Synthetic history unavailable');
      expect(combined).toMatchObject({
        pageStatus: 'complete', anchorsRemaining: 0,
        startOrdinal: notice.ordinal - 200, endOrdinal: notice.ordinal + 1,
      });
      expect(combined.messages.map(entry => entry.ordinal)).toEqual(
        Array.from({ length: 201 }, (_, index) => notice.ordinal - 200 + index),
      );
      const fork = await fixture.client.forkChat({ sourceChatId: chatId, chatId: fixture.newChatId() });
      const artifact = await fixture.client.get<ChatHandoffArtifactResponse>(
        `/api/v1/chats/handoff-artifact?${new URLSearchParams({ chatId, contextWindowTokens: '131072' })}`,
      );
      return { reloaded, fork, artifact };
    });

    const { reloaded, fork, artifact } = responsiveness.result;
    expect(reloaded.lastOrdinal).toBeGreaterThan(TURNS * 2);
    expect((await fixture.client.getMessages(fork.chat.id)).lastOrdinal).toBeGreaterThan(TURNS * 2);
    expect(artifact.sourceEntryCount).toBeGreaterThan(TURNS * 2);
    expect(artifact.budgetOmittedEntryCount).toBeGreaterThan(0);
    expect(responsiveness.samples).toBeGreaterThan(10);
    expect(responsiveness.maxRoundTripMs).toBeLessThan(MAX_PING_ROUND_TRIP_MS);
  });
}, 180_000);

async function appendSyntheticHistory(path: string, turns: number): Promise<void> {
  const existing = await readFile(path);
  const lines: string[] = [];
  for (let turn = 0; turn < turns; turn += 1) {
    const runId = `synthetic-long-chat-run-${turn}`;
    const at = new Date(Date.UTC(2026, 0, 1) + turn * 1_000).toISOString();
    lines.push(JSON.stringify({ type: 'user', at, runId, content: `Request ${turn}. ${BODY}`, attachments: [] }));
    lines.push(JSON.stringify({ type: 'assistant', at, runId, content: `Reply ${turn}. ${BODY}`, checkpoint: null }));
  }
  const separator = existing.at(-1) === 0x0a ? '' : '\n';
  await appendFile(path, `${separator}${lines.join('\n')}\n`);
}

async function directSessionPath(fixture: IntegrationFixture, chatId: string): Promise<string> {
  const details = await fixture.client.get<ChatDetailsResponse>(
    `/api/v1/chats/details?${new URLSearchParams({ chatId })}`,
  );
  if (details.transcriptSource?.kind !== 'filesystem-path') {
    throw new Error(`Chat ${chatId} has no Direct filesystem source.`);
  }
  return details.transcriptSource.value;
}

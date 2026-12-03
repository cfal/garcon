import { afterEach, beforeEach, describe, expect, it } from 'bun:test';
import { promises as fs } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {
  AgentSwitchMessage,
  AssistantMessage,
  BashToolUseMessage,
  ToolResultMessage,
  TranscriptNoticeMessage,
  UserMessage,
} from '@garcon/contract/chat-types';
import { createCarryoverTranscript } from '@garcon/contract/transcript-seed';
import {
  CarryOverHistoryUnavailableError,
  CarryOverTranscriptStore,
} from '../transcript-store.js';

const FIRST = '11111111-1111-4111-8111-111111111111';
const SECOND = '22222222-2222-4222-8222-222222222222';
const EMPTY = '33333333-3333-4333-8333-333333333333';
const TIME = '2026-08-07T12:00:00.000Z';

describe('CarryOverTranscriptStore', () => {
  let workspaceDir;
  let store;

  beforeEach(async () => {
    workspaceDir = await fs.mkdtemp(path.join(os.tmpdir(), 'carryover-segments-'));
    store = new CarryOverTranscriptStore({ workspaceDir });
    await store.initialize();
  });

  afterEach(async () => {
    await fs.rm(workspaceDir, { recursive: true, force: true });
  });

  it('retains one publication-loss warning even when the byte guard evicts its surrounding output', async () => {
    const gap = new TranscriptNoticeMessage(TIME, 'Output lost', { type: 'publication-gap' });
    const messages = [gap, new AssistantMessage(TIME, 'x'.repeat(8000)), gap, new UserMessage(TIME, 'Continue')];
    await commit(store, FIRST, messages);
    const source = await store.loadProjectionSource({ refs: [ref(FIRST, 'test', 'model', messages.length)], maxBytes: 200 });
    expect(source.map(message => message.type)).toEqual(['transcript-notice', 'user-message']);
    expect(createCarryoverTranscript(source, 0).prefix).toContain('<publication-gap>');
  });

  it('writes independent immutable segments and renders explicit boundaries in array order', async () => {
    const firstMessages = [
      new UserMessage(TIME, 'question A'),
      new AssistantMessage(TIME, 'answer A'),
    ];
    const secondMessages = [new UserMessage(TIME, 'question B')];
    await commit(store, FIRST, firstMessages);
    await commit(store, SECOND, secondMessages);
    const refs = [
      ref(FIRST, 'a', 'model-a', firstMessages.length, { agentId: 'b', model: 'model-b' }),
      ref(SECOND, 'b', 'model-b', secondMessages.length, { agentId: 'c', model: 'model-c' }),
    ];

    const messages = await store.loadAll(refs);
    expect(messages.map((message) => message.type)).toEqual([
      'user-message',
      'assistant-message',
      'agent-switch',
      'user-message',
      'agent-switch',
    ]);
    expect(messages[2]).toEqual(new AgentSwitchMessage(TIME, 'a', 'b', 'model-a', 'model-b'));
    expect(messages[4]).toEqual(new AgentSwitchMessage(TIME, 'b', 'c', 'model-b', 'model-c'));
    expect(store.logicalMessageCount(refs)).toBe(5);
    expect(store.revision(refs)).toStartWith('carry-v5:');

    const firstIndex = await store.readIndex(FIRST);
    expect(firstIndex).toMatchObject({ id: FIRST, messageCount: 2, messageSchemaVersion: 1 });
    expect(firstIndex).not.toHaveProperty('parentId');
    expect(firstIndex).not.toHaveProperty('agentId');
    expect(firstIndex).not.toHaveProperty('model');
    expect(firstIndex).not.toHaveProperty('sourceNodeId');
  });

  it('loads bounded logical pages across payload and boundary positions', async () => {
    await commit(store, FIRST, [
      new UserMessage(TIME, 'one'),
      new AssistantMessage(TIME, 'two'),
      new UserMessage(TIME, 'three'),
    ]);
    const refs = [ref(FIRST, 'a', 'one', 3, { agentId: 'b', model: 'two' })];
    const page = await store.loadPage({ refs, offset: 1, limit: 2 });
    expect(page.messages.map((message) => message.type)).toEqual(['assistant-message', 'user-message']);
    const boundary = await store.loadPage({ refs, offset: 3, limit: 1 });
    expect(boundary.messages[0]).toBeInstanceOf(AgentSwitchMessage);
    expect(boundary.total).toBe(4);
  });

  it('represents an empty provider era without creating an artifact directory', async () => {
    const refs = [{
      id: EMPTY,
      agentId: 'b',
      model: 'model-b',
      capturedAt: TIME,
      storedMessageCount: 0,
      visibleMessageCount: 0,
      trailingHandoff: { agentId: 'c', model: 'model-c' },
    }];
    expect(await store.loadAll(refs)).toEqual([
      new AgentSwitchMessage(TIME, 'b', 'c', 'model-b', 'model-c'),
    ]);
    await expect(fs.stat(segmentDir(workspaceDir, EMPTY))).rejects.toMatchObject({ code: 'ENOENT' });
    await store.assertAvailable(refs);
  });

  it('creates point-fork cutoffs by slicing refs without writing transcript bytes', async () => {
    await commit(store, FIRST, [
      new UserMessage(TIME, 'one'),
      new AssistantMessage(TIME, 'two'),
      new UserMessage(TIME, 'three'),
    ]);
    const refs = [ref(FIRST, 'a', 'one', 3, { agentId: 'b', model: 'two' })];

    const inside = store.resolveCutoff(refs, 2);
    expect(inside).toEqual([{ ...refs[0], visibleMessageCount: 2, trailingHandoff: null }]);
    expect(await store.loadAll(inside)).toHaveLength(2);
    expect(store.resolveCutoff(refs, 4)).toEqual(refs);
    expect(await fs.readdir(path.join(workspaceDir, 'carryover-transcripts', 'segments')))
      .toEqual([FIRST]);
  });

  it('places an oversized message in one valid page', async () => {
    await commit(store, FIRST, [new UserMessage(TIME, 'x'.repeat(1_200_000))]);
    const index = await store.readIndex(FIRST);
    expect(index.pages).toHaveLength(1);
    expect((await store.loadAll([ref(FIRST, 'a', 'm', 1, null)]))[0].content)
      .toHaveLength(1_200_000);
  });

  it('detects corruption while treating cancellation as ordinary control flow', async () => {
    await commit(store, FIRST, [new UserMessage(TIME, 'one')]);
    const refs = [ref(FIRST, 'a', 'm', 1, null)];
    const controller = new AbortController();
    controller.abort();
    await expect(store.loadPage({ refs, offset: 0, limit: 1, signal: controller.signal }))
      .rejects.toMatchObject({ name: 'AbortError' });
    expect(await store.loadAll(refs)).toHaveLength(1);

    const index = await store.readIndex(FIRST);
    const pagePath = path.join(segmentDir(workspaceDir, FIRST), index.pages[0].file);
    const bytes = await fs.readFile(pagePath);
    bytes[Math.floor(bytes.length / 2)] ^= 0xff;
    await fs.writeFile(pagePath, bytes);
    await expect(store.loadAll(refs)).rejects.toBeInstanceOf(CarryOverHistoryUnavailableError);
    await expect(store.assertAvailable(refs)).rejects.toBeInstanceOf(CarryOverHistoryUnavailableError);
  });

  it('keeps writer roots until release and sweeps only direct unreferenced IDs', async () => {
    const prepared = await store.prepareSegment({
      operationId: 'writer',
      id: FIRST,
      seedSanitation: 'not-applicable',
      messages: [new UserMessage(TIME, 'one')],
    });
    await prepared.commit();
    expect(store.writerRoots()).toContain(FIRST);
    expect((await store.sweep(() => new Set())).removedSegmentCount).toBe(0);
    prepared.releaseRoot();
    expect((await store.sweep(() => new Set())).removedSegmentCount).toBe(1);
    await expect(fs.stat(segmentDir(workspaceDir, FIRST))).rejects.toMatchObject({ code: 'ENOENT' });
  });

  it('reclaims interrupted sweep trash during startup', async () => {
    await commit(store, FIRST, [new UserMessage(TIME, 'one')]);
    const trashPath = path.join(
      workspaceDir,
      'carryover-transcripts',
      'trash',
      `${FIRST}-interrupted`,
    );
    await fs.rename(segmentDir(workspaceDir, FIRST), trashPath);

    const restarted = new CarryOverTranscriptStore({ workspaceDir });
    await restarted.initialize();

    await expect(fs.stat(trashPath)).rejects.toMatchObject({ code: 'ENOENT' });
  });

  it('reuses an identical deterministic artifact and rejects a content collision', async () => {
    await commit(store, FIRST, [new UserMessage(TIME, 'same')]);
    const reused = await commit(store, FIRST, [new UserMessage(TIME, 'same')]);
    await reused.discard();
    expect(await store.loadAll([ref(FIRST, 'a', 'm', 1, null)]))
      .toEqual([new UserMessage(TIME, 'same')]);
    await expect(commit(store, FIRST, [new UserMessage(TIME, 'different')]))
      .rejects.toMatchObject({ code: 'CARRYOVER_SEGMENT_COLLISION' });
  });

  it('loads the whole archive in order for projection', async () => {
    const first = [new UserMessage(TIME, 'the original request')];
    for (let index = 0; index < 40; index += 1) {
      first.push(new AssistantMessage(TIME, `step ${index}`));
    }
    const second = [new UserMessage(TIME, 'the latest request')];
    await commit(store, FIRST, first);
    await commit(store, SECOND, second);
    const refs = [
      ref(FIRST, 'a', 'model-a', first.length, { agentId: 'b', model: 'model-b' }),
      ref(SECOND, 'b', 'model-b', second.length, null),
    ];

    const source = await store.loadProjectionSource({ refs });

    // Every turn crosses the segment boundary. The agent-switch marker does not:
    // the projection omits it, so the loader does not spend bytes carrying it.
    expect(source).toHaveLength(first.length + second.length);
    expect(source.some((message) => message.type === 'agent-switch')).toBeFalse();
    expect(source[0]).toEqual(new UserMessage(TIME, 'the original request'));
    expect(source.at(-1)).toEqual(new UserMessage(TIME, 'the latest request'));
    expect(source.filter((message) => message.type === 'user-message')).toHaveLength(2);
  });

  it('never lets discarded classes or the asks fall to the byte guard', async () => {
    // Tool results are ~45% of a real archive and are never projected, so
    // spending the guard on them let a large chat evict its whole conversation
    // and hand off with no context at all.
    const messages = [new UserMessage(TIME, 'the original request')];
    for (let index = 0; index < 40; index += 1) {
      messages.push(new ToolResultMessage(TIME, `t${index}`, { raw: 'y'.repeat(500) }, false));
    }
    messages.push(new AssistantMessage(TIME, 'the latest answer'));
    await commit(store, FIRST, messages);
    const refs = [ref(FIRST, 'a', 'model-a', messages.length, null)];

    const source = await store.loadProjectionSource({ refs, maxBytes: 2_000 });

    expect(source.some((message) => message.type === 'tool-result')).toBeFalse();
    expect(source[0]).toEqual(new UserMessage(TIME, 'the original request'));
    expect(source.at(-1)).toEqual(new AssistantMessage(TIME, 'the latest answer'));
  });

  it('keeps the asks even when other projectable classes overflow the guard', async () => {
    const messages = [new UserMessage(TIME, 'the original request')];
    for (let index = 0; index < 60; index += 1) {
      messages.push(new AssistantMessage(TIME, `step ${index} ${'x'.repeat(200)}`));
    }
    await commit(store, FIRST, messages);
    const refs = [ref(FIRST, 'a', 'model-a', messages.length, null)];

    const source = await store.loadProjectionSource({ refs, maxBytes: 2_000 });

    expect(source.length).toBeLessThan(messages.length);
    expect(source.some((message) => message.content === 'the original request')).toBeTrue();
  });

  it('evicts a sole oversized tool message rather than returning it', async () => {
    // The trim loop used to stop at one remaining message, so a single large
    // evictable payload passed straight through the ceiling.
    const messages = [new BashToolUseMessage(TIME, 't0', 'x'.repeat(200_000))];
    await commit(store, FIRST, messages);
    const refs = [ref(FIRST, 'a', 'model-a', messages.length, null)];

    const source = await store.loadProjectionSource({ refs, maxBytes: 40_000 });

    const bytes = source.reduce(
      (total, message) => total + Buffer.byteLength(JSON.stringify(message), 'utf8') + 1,
      2,
    );
    expect(bytes).toBeLessThanOrEqual(40_000);
    expect(source).toHaveLength(0);
  });

  it('bounds oversized asks instead of letting them defeat the guard', async () => {
    // Asks are never evicted, so before they were bounded a single large one
    // stopped the guard trimming at all and the ceiling meant nothing.
    const messages = [
      new UserMessage(TIME, `first ${'a'.repeat(200_000)}`),
      new UserMessage(TIME, `second ${'b'.repeat(200_000)}`),
    ];
    await commit(store, FIRST, messages);
    const refs = [ref(FIRST, 'a', 'model-a', messages.length, null)];

    const source = await store.loadProjectionSource({ refs, maxBytes: 40_000 });

    // Every ask survives, and the retained bytes respect the ceiling.
    expect(source).toHaveLength(2);
    expect(source[0].content.startsWith('first ')).toBeTrue();
    expect(source[1].content.startsWith('second ')).toBeTrue();
    const bytes = source.reduce(
      (total, message) => total + Buffer.byteLength(JSON.stringify(message), 'utf8') + 1,
      2,
    );
    expect(bytes).toBeLessThanOrEqual(40_000);
    // The projection renders identically to the untruncated messages.
    expect(createCarryoverTranscript(source, 200_000))
      .toEqual(createCarryoverTranscript(messages, 200_000));
  });

  it('drops the oldest messages when the projection byte guard trips', async () => {
    const messages = Array.from({ length: 30 }, (_, index) => (
      new AssistantMessage(TIME, `payload ${index} ${'x'.repeat(200)}`)
    ));
    await commit(store, FIRST, messages);
    const refs = [ref(FIRST, 'a', 'model-a', messages.length, null)];

    const source = await store.loadProjectionSource({ refs, maxBytes: 2_000 });

    expect(source.length).toBeLessThan(messages.length);
    expect(source.at(-1)).toEqual(messages.at(-1));
  });

  it('[TLV5-ADOPT.09-CARRYOVER-UNIT-01] keeps the lossless frozen source complete when model projection hits a small cap', async () => {
    const messages = [
      new UserMessage(TIME, 'the request'),
      new AssistantMessage(TIME, `first answer ${'x'.repeat(300)}`),
      new ToolResultMessage(TIME, 'tool-1', { output: 'kept display evidence' }, false),
      new AssistantMessage(TIME, `latest answer ${'y'.repeat(300)}`),
    ];
    await commit(store, FIRST, messages);
    const refs = [
      ref(FIRST, 'a', 'model-a', messages.length, { agentId: 'b', model: 'model-b' }),
    ];

    const cappedProjection = await store.loadProjectionSource({ refs, maxBytes: 200 });
    const frozenPrefix = await store.loadAll(refs);

    expect(cappedProjection.length).toBeLessThan(frozenPrefix.length);
    expect(cappedProjection.some((message) => message.type === 'tool-result')).toBeFalse();
    expect(cappedProjection.some((message) => message.type === 'agent-switch')).toBeFalse();
    expect(frozenPrefix).toEqual([
      ...messages,
      new AgentSwitchMessage(TIME, 'a', 'b', 'model-a', 'model-b'),
    ]);
  });
});

async function commit(store, id, messages) {
  const prepared = await store.prepareSegment({
    operationId: `operation:${id}`,
    id,
    seedSanitation: 'not-applicable',
    messages,
  });
  await prepared.commit();
  prepared.releaseRoot();
  return prepared;
}

function ref(id, agentId, model, count, trailingHandoff) {
  return {
    id,
    agentId,
    model,
    capturedAt: TIME,
    storedMessageCount: count,
    visibleMessageCount: count,
    trailingHandoff,
  };
}

function segmentDir(workspaceDir, id) {
  return path.join(workspaceDir, 'carryover-transcripts', 'segments', id);
}

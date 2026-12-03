import { mkdtemp, mkdir, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { afterEach, describe, expect, test } from 'bun:test';
import {
  FakeClaudeModel,
  claudeModelInputText,
  claudeText,
  claudeToolUse,
} from '../../support/fake-claude-model.js';
import { CLAUDE_BINARY } from '../../support/live-claude.js';
import { ClaudeTurnState } from '../../../server/legacy/server-agents/claude/src/agents/claude/cli-protocol.js';
import { convertClaudeEntries } from '../../../server/legacy/server-agents/claude/src/agents/claude/history-loader.js';
import { parseInitSlashCommands } from '../../../server/legacy/server-agents/claude/src/agents/claude/slash-command-discovery.js';

const STEERING_PREFIX = 'The user sent steering guidance for the active task:\n\n';
const createdHarnesses: DirectClaudeHarness[] = [];

afterEach(async () => {
  await Promise.all(createdHarnesses.splice(0).map((harness) => harness.dispose()));
});

describe('pinned Claude steering protocol', () => {
  test.each(['bash-stdout', 'local-command-stdout'])(
    'acknowledges user input containing a literal %s tag',
    async (tag) => {
      const harness = await createHarness();
      const inputId = '00000000-0000-4000-8000-000000000001';
      const prompt = `Quote this literal snippet: <${tag}>Synthetic output</${tag}>`;
      const reply = 'The synthetic snippet was received.';
      harness.model.scriptTurn([claudeText(reply)]);

      await harness.send(userFrame(harness.sessionId, inputId, prompt));
      await harness.waitFor(commandLifecycle(inputId, 'started'), 'tagged input started');
      await harness.waitFor(userReplay(inputId), 'tagged input replay');
      const result = await harness.waitFor((message) => message.type === 'result'
        && message.user_message_uuid === inputId, 'tagged input result');
      await harness.waitFor(providerState('idle'), 'tagged input provider idle');

      expect(result.is_error).toBe(false);
      expect(result.result).toBe(reply);
      expect(harness.results()).toHaveLength(1);
      expect(harness.model.requests()).toHaveLength(1);
      expect(harness.model.requests()[0]?.lastUserText).toContain(prompt);
      harness.model.assertSettled();
    },
    30_000,
  );

  test.each(['short', 'long'])('correlates %s background commands through provider idle', async (length) => {
    const harness = await createHarness();
    const inputId = '00000000-0000-4000-8000-000000000001';
    const padding = length === 'long'
      ? `: '${'x'.repeat(700)}synthetic-command-middle${'x'.repeat(700)}'; ` : '';
    const command = 'while [ ! -f background-release ]; do sleep 0.05; done; '
      + padding + 'printf synthetic-background-output';
    harness.model.scriptTurn([
      claudeToolUse('toolu_background_origin', 'Bash', {
        command,
        run_in_background: true,
      }),
    ]);
    harness.model.scriptTurn([claudeText('Synthetic background launched')]);
    harness.model.scriptTurn([claudeText('Synthetic background continued')]);
    await harness.send(userFrame(harness.sessionId, inputId, 'Synthetic background input'));
    await harness.waitFor((message) => message.type === 'result'
      && message.user_message_uuid === inputId, 'initial background result');
    await writeFile(join(harness.project, 'background-release'), 'release', 'utf8');
    const continuation = await harness.waitFor((message) => message.type === 'result'
      && message.result === 'Synthetic background continued', 'background continuation');
    const continuationAt = harness.messages.indexOf(continuation);
    const isIdle = providerState('idle');
    const finalIdle = await harness.waitFor((message, index) => index > continuationAt
      && isIdle(message), 'background provider idle after continuation');
    const results = harness.results();
    expect(results).toHaveLength(2);
    expect(results[0]?.user_message_uuid).toBe(inputId);
    expect(results[0]?.origin).toBeUndefined();
    expect(results[1]?.user_message_uuid).toBeUndefined();
    expect(results[1]?.origin).toMatchObject({ kind: 'task-notification' });
    expect(results.map((result) => result.session_id)).toEqual([
      harness.sessionId, harness.sessionId,
    ]);
    expect(harness.messages.indexOf(finalIdle))
      .toBeGreaterThan(harness.messages.indexOf(results[1]!));
    expect(harness.model.requests()).toHaveLength(3);
    expect(harness.messages.filter((message) => message.type === 'assistant')
      .map((message) => asRecord(message.message).content))
      .toContainEqual(expect.arrayContaining([expect.objectContaining({
        type: 'tool_use', id: 'toolu_background_origin', name: 'Bash',
        input: expect.objectContaining({ command }),
      })]));
    expect(claudeModelInputText(harness.model.requests()[1]!)).not.toContain('<task-notification>');
    expect(claudeModelInputText(harness.model.requests()[2]!).split('<task-notification>'))
      .toHaveLength(2);
    if (length === 'long') {
      const notificationInput = harness.model.requests()[2]!.lastUserText;
      expect(notificationInput).toContain('while [ ! -f background-release ]');
      expect(notificationInput).toContain('printf synthetic-background-output');
      expect(notificationInput).not.toContain('synthetic-command-middle');
    }
    const isTaskCompletion = (message: Record<string, unknown>) => message.type === 'system'
      && message.subtype === 'task_notification' && message.status === 'completed'
      && message.tool_use_id === 'toolu_background_origin';
    const taskNotification = await harness.waitFor(isTaskCompletion, 'background task notification');
    expect(harness.messages.filter(isTaskCompletion)).toHaveLength(1);
    const outputFile = taskNotification.output_file;
    if (typeof outputFile !== 'string') throw new Error('Background completion did not name its output file.');
    expect(await readFile(outputFile, 'utf8'))
      .toContain('synthetic-background-output');
    const entries = await harness.waitForNativeEntries((nativeEntries) =>
      JSON.stringify(nativeEntries).includes('Synthetic background continued'), 'background native continuation');
    const nativeInput = entries.find((entry) => entry.uuid === inputId);
    expect(nativeInput).toBeDefined();
    expect(nativeInput?.origin).toBeUndefined();
    const notification = entries.find((entry) => entry.type === 'user'
      && asRecord(entry.origin).kind === 'task-notification');
    expect(notification?.origin).toEqual(results[1]?.origin);
    expect(asRecord(notification?.message).content).toContain('<task-notification>');
    const reloaded = convertClaudeEntries(entries);
    expect(reloaded.filter((message) => message.type === 'bash-tool-use'))
      .toContainEqual(expect.objectContaining({ toolId: 'toolu_background_origin', command }));
    expect(reloaded.filter((message) => message.type === 'user-message').map((message) => message.content))
      .toEqual(['Synthetic background input']);
    harness.model.assertSettled();
  }, 30_000);

  test('preserves immediate background output whether its notification folds or continues', async () => {
    const harness = await createHarness();
    const inputId = '00000000-0000-4000-8000-000000000001';
    harness.model.scriptTurn([claudeToolUse('toolu_immediate_background', 'Bash', {
      command: 'printf synthetic-immediate-output', run_in_background: true,
    })]);
    harness.model.scriptTurn((request) => {
      if (claudeModelInputText(request).includes('<task-notification>')) {
        return [claudeText('Synthetic immediate background settled')];
      }
      harness.model.scriptTurn([claudeText('Synthetic immediate background settled')]);
      return [claudeText('Synthetic immediate background launched')];
    });
    await harness.send(userFrame(harness.sessionId, inputId, 'Synthetic immediate background input'));
    const settled = await harness.waitFor((message) => message.type === 'result'
      && message.result === 'Synthetic immediate background settled', 'immediate background settlement');
    const settledAt = harness.messages.indexOf(settled);
    await harness.waitFor((message, index) => index > settledAt
      && providerState('idle')(message), 'immediate background provider idle');
    expect(settled.is_error).toBe(false);
    expect(settled.session_id).toBe(harness.sessionId);
    expect(claudeModelInputText(harness.model.requests().at(-1)!).split('<task-notification>'))
      .toHaveLength(2);
    const isTaskCompletion = (message: Record<string, unknown>) => message.type === 'system'
      && message.subtype === 'task_notification' && message.status === 'completed'
      && message.tool_use_id === 'toolu_immediate_background';
    const notification = await harness.waitFor(isTaskCompletion, 'immediate background task notification');
    expect(harness.messages.filter(isTaskCompletion)).toHaveLength(1);
    const outputFile = notification.output_file;
    if (typeof outputFile !== 'string') throw new Error('Background completion did not name its output file.');
    expect(await readFile(outputFile, 'utf8')).toContain('synthetic-immediate-output');
    harness.model.assertSettled();
  }, 30_000);

  test('correlates guidance consumed inside a task continuation without changing its origin', async () => {
    const harness = await createHarness();
    const inputId = '00000000-0000-4000-8000-000000000001';
    const steerId = '00000000-0000-4000-8000-000000000002';
    const prompt = 'Synthetic background guidance input';
    const guidance = 'Synthetic continuation guidance';
    const reply = 'Synthetic guided continuation reply';
    harness.model.scriptTurn([claudeToolUse('toolu_guided_background', 'Bash', {
      command: 'while [ ! -f background-release ]; do sleep 0.05; done; printf synthetic-background-output',
      run_in_background: true,
    })]);
    harness.model.scriptTurn([claudeText('Synthetic background launched')]);
    const held = harness.model.scriptHeldTurn([
      claudeToolUse('toolu_guided_continuation', 'Bash', { command: 'printf synthetic-continuation-output' }),
    ]);
    harness.model.scriptTurn([claudeText(reply)]);

    await harness.send(userFrame(harness.sessionId, inputId, prompt));
    const initial = await harness.waitFor((message) => message.type === 'result'
      && message.user_message_uuid === inputId, 'initial background result');
    await writeFile(join(harness.project, 'background-release'), 'release', 'utf8');
    await held.requested;
    await harness.send(userFrame(harness.sessionId, steerId, `${STEERING_PREFIX}${guidance}`, 'next'));
    await harness.waitFor(commandLifecycle(steerId, 'queued'), 'continuation guidance queued');
    held.release();
    const continuation = await harness.waitFor((message) => message.type === 'result'
      && message.result === reply, 'guided task continuation result');
    const continuationAt = harness.messages.indexOf(continuation);
    await harness.waitFor((message, index) => index > continuationAt
      && providerState('idle')(message), 'guided task continuation idle');

    expect(initial.origin).toBeUndefined();
    expect(continuation).toMatchObject({
      session_id: harness.sessionId,
      origin: { kind: 'task-notification' },
      user_message_uuid: steerId,
      user_message_uuids: [steerId],
      is_error: false,
    });
    expect(harness.results()).toEqual([initial, continuation]);
    expect(harness.messages.filter(commandLifecycle(steerId, 'completed'))).toHaveLength(1);
    const queuedAt = harness.messages.findIndex(commandLifecycle(steerId, 'queued'));
    const replayAt = harness.messages.findIndex(userReplay(steerId));
    const startedAt = harness.messages.findIndex(commandLifecycle(steerId, 'started'));
    const completedAt = harness.messages.findIndex(commandLifecycle(steerId, 'completed'));
    expect([replayAt, startedAt].some((index) => index > queuedAt && index < completedAt)).toBe(true);
    expect(completedAt).toBeLessThan(continuationAt);
    expect(claudeModelInputText(harness.model.requests().at(-1)!).split(`${STEERING_PREFIX}${guidance}`))
      .toHaveLength(2);

    const entries = await harness.waitForNativeEntries((native) => JSON.stringify(native).includes(reply),
      'guided task continuation native history');
    const reloaded = convertClaudeEntries(entries);
    expect(reloaded.flatMap((message) => message.type === 'user-message' ? [message.content] : []))
      .toEqual([prompt, guidance]);
    expect(reloaded.flatMap((message) => message.type === 'assistant-message' ? [message.content] : []))
      .toEqual(['Synthetic background launched', reply]);
    harness.model.assertSettled();
  }, 30_000);

  test('keeps a peer prompt folded at a tool boundary out of reloaded user input', async () => {
    const harness = await createHarness();
    const inputId = '00000000-0000-4000-8000-000000000001';
    const prompt = 'Synthetic inline peer input';
    const peer = 'Synthetic inline peer update';
    const childGate = Promise.withResolvers<void>();
    const peerDelivered = Promise.withResolvers<void>();
    const reportGate = Promise.withResolvers<void>();
    harness.model.scriptTurn([claudeToolUse('toolu_inline_fork', 'Agent', {
      subagent_type: 'fork', description: 'Synthetic inline fork', prompt: 'Synthetic child directive',
    })]);
    for (let index = 0; index < 5; index += 1) {
      harness.model.scriptTurn(async (request) => {
        const messages = JSON.stringify(request.body.messages);
        if (messages.includes('<fork-boilerplate>')) {
          if (!messages.includes('toolu_inline_peer')) {
            await childGate.promise;
            return [claudeToolUse('toolu_inline_peer', 'SendMessage', {
              to: 'main', message: peer, summary: 'Synthetic inline update',
            })];
          }
          peerDelivered.resolve();
          await reportGate.promise;
          return [claudeText('Synthetic child report')];
        }
        if (!messages.includes('toolu_inline_gate')) {
          return [claudeText('Synthetic parent launched'), claudeToolUse('toolu_inline_gate', 'Bash', {
            command: 'while [ ! -f peer-release ]; do sleep 0.05; done',
          })];
        }
        return [claudeText(request.lastUserText.includes('<task-notification>')
          ? 'Synthetic parent settled' : 'Synthetic parent peer reply')];
      });
    }
    try {
      await harness.send(userFrame(harness.sessionId, inputId, prompt));
      await harness.waitFor((message) => message.type === 'assistant'
        && JSON.stringify(message).includes('toolu_inline_gate'), 'parent tool boundary');
      childGate.resolve();
      await peerDelivered.promise;
      await writeFile(join(harness.project, 'peer-release'), 'release', 'utf8');
      await harness.waitFor((message) => message.type === 'result'
        && message.user_message_uuid === inputId, 'inline peer result');
      reportGate.resolve();
      const settled = await harness.waitFor((message) => message.type === 'result'
        && message.result === 'Synthetic parent settled', 'inline peer continuation');
      const settledAt = harness.messages.indexOf(settled);
      await harness.waitFor((message, index) => index > settledAt
        && providerState('idle')(message), 'inline peer provider idle');
      const entries = await harness.waitForNativeEntries((native) =>
        JSON.stringify(native).includes('Synthetic parent settled'), 'inline peer native history');
      const queued = entries.find((entry) => entry.type === 'attachment'
        && asRecord(asRecord(entry.attachment).origin).kind === 'peer');
      expect(asRecord(queued?.attachment)).toMatchObject({
        type: 'queued_command', commandMode: 'prompt', isMeta: true,
      });
      expect(JSON.stringify(asRecord(queued?.attachment).prompt)).toContain(peer);
      const reloaded = convertClaudeEntries(entries);
      expect(reloaded.flatMap((message) => message.type === 'user-message' ? [message.content] : []))
        .toEqual([prompt]);
      expect(reloaded.flatMap((message) => message.type === 'assistant-message' ? [message.content] : []))
        .toEqual(['Synthetic parent launched', 'Synthetic parent peer reply', 'Synthetic parent settled']);
      harness.model.assertSettled();
    } finally {
      childGate.resolve();
      reportGate.resolve();
      await writeFile(join(harness.project, 'peer-release'), 'release', 'utf8');
    }
  }, 30_000);

  test('correlates peer and task continuations without inventing human input identities', async () => {
    const harness = await createHarness();
    const inputId = '00000000-0000-4000-8000-000000000001';
    const prompt = 'Synthetic peer continuation input';
    const peer = 'Synthetic peer continuation update';
    const launched = 'Synthetic parent launched';
    const peerReply = 'Synthetic parent peer reply';
    const settled = 'Synthetic parent settled';
    const childGate = Promise.withResolvers<void>();
    const reportGate = Promise.withResolvers<void>();
    harness.model.scriptTurn([claudeToolUse('toolu_continuation_fork', 'Agent', {
      subagent_type: 'fork', description: 'Synthetic continuation fork', prompt: 'Synthetic child directive',
    })]);
    for (let index = 0; index < 5; index += 1) {
      harness.model.scriptTurn(async (request) => {
        const messages = JSON.stringify(request.body.messages);
        if (messages.includes('<fork-boilerplate>')) {
          if (!messages.includes('toolu_continuation_peer')) {
            await childGate.promise;
            return [claudeToolUse('toolu_continuation_peer', 'SendMessage', {
              to: 'main', message: peer, summary: 'Synthetic continuation update',
            })];
          }
          await reportGate.promise;
          return [claudeText('Synthetic child report')];
        }
        return [claudeText(request.lastUserText.includes('<task-notification>')
          ? settled : request.lastUserText.includes(peer) ? peerReply : launched)];
      });
    }

    try {
      await harness.send(userFrame(harness.sessionId, inputId, prompt));
      const initial = await harness.waitFor((message) => message.type === 'result'
        && message.user_message_uuid === inputId, 'initial parent result');
      childGate.resolve();
      const peerResult = await harness.waitFor((message) => message.type === 'result'
        && message.result === peerReply, 'peer continuation result');
      reportGate.resolve();
      const taskResult = await harness.waitFor((message) => message.type === 'result'
        && message.result === settled, 'task continuation result');
      const taskResultAt = harness.messages.indexOf(taskResult);
      await harness.waitFor((message, index) => index > taskResultAt
        && providerState('idle')(message), 'provider idle after both continuations');

      expect(initial.result).toBe(launched);
      expect(initial.origin).toBeUndefined();
      expect(peerResult.origin).toMatchObject({ kind: 'peer' });
      expect(taskResult.origin).toMatchObject({ kind: 'task-notification' });
      expect(peerResult.user_message_uuid).toBeUndefined();
      expect(taskResult.user_message_uuid).toBeUndefined();
      expect(harness.results()).toEqual([initial, peerResult, taskResult]);
      expect(harness.results().map((result) => result.session_id))
        .toEqual([harness.sessionId, harness.sessionId, harness.sessionId]);
      expect(harness.results().every((result) => result.is_error === false)).toBe(true);

      const entries = await harness.waitForNativeEntries((native) =>
        JSON.stringify(native).includes(settled), 'peer and task native continuations');
      for (const kind of ['peer', 'task-notification']) {
        expect(entries.some((entry) => entry.type === 'user' && asRecord(entry.origin).kind === kind))
          .toBe(true);
      }
      const reloaded = convertClaudeEntries(entries);
      expect(reloaded.flatMap((message) => message.type === 'user-message' ? [message.content] : []))
        .toEqual([prompt]);
      expect(reloaded.flatMap((message) => message.type === 'assistant-message' ? [message.content] : []))
        .toEqual([launched, peerReply, settled]);
      harness.model.assertSettled();
    } finally {
      childGate.resolve();
      reportGate.resolve();
    }
  }, 30_000);

  test('queues following guidance before replay and keeps result boundaries', async () => {
    const harness = await createHarness();
    const originalId = crypto.randomUUID();
    const steerId = crypto.randomUUID();
    const original = marker('FOLLOWING_ORIGINAL');
    const steering = marker('FOLLOWING_STEER');
    const held = harness.model.scriptHeldTurn([claudeText(marker('FOLLOWING_REPLY'))]);
    harness.model.scriptTurn([claudeText(marker('FOLLOWING_STEER_REPLY'))]);

    await harness.send(userFrame(harness.sessionId, originalId, original));
    await held.requested;
    await harness.send(userFrame(
      harness.sessionId,
      steerId,
      `${STEERING_PREFIX}${steering}`,
      'next',
    ));
    await harness.waitFor(commandLifecycle(steerId, 'queued'), 'steering queued');
    held.release();
    await harness.waitFor(commandLifecycle(steerId, 'completed'), 'steering completed');
    await harness.waitFor(providerState('idle'), 'provider idle');

    const queuedAt = harness.messages.findIndex(commandLifecycle(steerId, 'queued'));
    const replayAt = harness.messages.findIndex(userReplay(steerId));
    const startedAt = harness.messages.findIndex(commandLifecycle(steerId, 'started'));
    expect(queuedAt).toBeGreaterThanOrEqual(0);
    expect(replayAt).toBeGreaterThan(queuedAt);
    expect(startedAt).toBeGreaterThan(queuedAt);
    expect(harness.results().map((result) => result.user_message_uuid)).toEqual([
      originalId,
      steerId,
    ]);
    expect(harness.model.requests().map((request) => request.lastUserText).at(-1))
      .toContain(`${STEERING_PREFIX}${steering}`);
    harness.model.assertSettled();
  }, 30_000);

  test.each(['', '\n'])('batches following guidance with trailing input %j in FIFO native history order', async (trailing) => {
    const harness = await createHarness();
    const originalId = crypto.randomUUID();
    const firstId = crypto.randomUUID();
    const secondId = crypto.randomUUID();
    const first = `${marker('BATCH_FIRST')}${trailing}`;
    const second = marker('BATCH_SECOND');
    const reply = marker('BATCH_REPLY');
    const held = harness.model.scriptHeldTurn([claudeText(marker('BATCH_ORIGINAL_REPLY'))]);
    harness.model.scriptTurn([claudeText(reply)]);

    await harness.send(userFrame(harness.sessionId, originalId, marker('BATCH_ORIGINAL')));
    await held.requested;
    await harness.send(userFrame(harness.sessionId, firstId, `${STEERING_PREFIX}${first}`, 'next'));
    await harness.send(userFrame(harness.sessionId, secondId, `${STEERING_PREFIX}${second}`, 'next'));
    await harness.waitFor(commandLifecycle(firstId, 'queued'), 'first steering queued');
    await harness.waitFor(commandLifecycle(secondId, 'queued'), 'second steering queued');
    held.release();
    await harness.waitFor(commandLifecycle(secondId, 'completed'), 'batched steering completed');
    const result = await harness.waitFor((message) => message.type === 'result'
      && message.result === reply, 'batched steering result');
    await harness.waitFor(providerState('idle'), 'provider idle');

    const firstReplay = harness.messages.findIndex(userReplay(firstId));
    const secondReplay = harness.messages.findIndex(userReplay(secondId));
    expect(harness.messages.findIndex(commandLifecycle(firstId, 'queued'))).toBeLessThan(firstReplay);
    expect(harness.messages.findIndex(commandLifecycle(secondId, 'queued'))).toBeLessThan(firstReplay);
    expect(secondReplay).toBeGreaterThan(firstReplay);
    expect(result).toMatchObject({
      user_message_uuid: secondId,
      user_message_uuids: [firstId, secondId],
    });
    const firstInput = new ClaudeTurnState(firstId);
    firstInput.observeInput({ ...harness.messages[firstReplay], type: 'user' });
    expect(firstInput.correlateResult({ ...result, type: 'result' })).toBe('input');
    const modelText = harness.model.requests().at(-1)?.lastUserText ?? '';
    expect(modelText.split(`${STEERING_PREFIX}${first}`)).toHaveLength(2);
    expect(modelText.split(`${STEERING_PREFIX}${second}`)).toHaveLength(2);
    expect(modelText.indexOf(first)).toBeLessThan(modelText.indexOf(second));
    expect(modelText.slice(modelText.indexOf(first) + first.length, modelText.indexOf(`${STEERING_PREFIX}${second}`)))
      .toMatch(/^\n+$/);

    const entries = await harness.waitForNativeEntries((nativeEntries) => (
      nativeEntries.some((entry) => (
        entry.type === 'user'
        && Array.isArray(asRecord(entry.message).content)
        && (asRecord(entry.message).content as unknown[]).length === 2
      ))
    ), 'batched steering native entry');
    const batched = entries.find((entry) => (
      entry.type === 'user'
      && Array.isArray(asRecord(entry.message).content)
      && (asRecord(entry.message).content as unknown[]).length === 2
    ));
    expect(asRecord(batched?.message).content).toEqual([
      { type: 'text', text: `${STEERING_PREFIX}${first}\n` },
      { type: 'text', text: `${STEERING_PREFIX}${second}` },
    ]);
    // Reload preserves Claude's merge separator as well as the input's own trailing LF.
    if (!batched) throw new Error('Batched steering native entry was not found.');
    expect(convertClaudeEntries([batched]).flatMap((message) =>
      message.type === 'user-message' ? [message.content] : []))
      .toEqual([`${first}\n`, second]);
    harness.model.assertSettled();
  }, 30_000);

  test('delivers inline guidance at the tool boundary and persists queued attachments', async () => {
    const harness = await createHarness();
    const originalId = crypto.randomUUID();
    const firstId = crypto.randomUUID();
    const secondId = crypto.randomUUID();
    const first = marker('INLINE_FIRST');
    const second = marker('INLINE_SECOND');
    const toolOutput = marker('INLINE_TOOL_OUTPUT');
    const held = harness.model.scriptHeldTurn([
      claudeToolUse('toolu_inline_protocol', 'Bash', { command: `printf %s ${toolOutput}` }),
    ]);
    harness.model.scriptTurn([claudeText(marker('INLINE_REPLY'))]);

    await harness.send(userFrame(harness.sessionId, originalId, marker('INLINE_ORIGINAL')));
    await held.requested;
    await harness.send(userFrame(harness.sessionId, firstId, `${STEERING_PREFIX}${first}`, 'next'));
    await harness.send(userFrame(harness.sessionId, secondId, `${STEERING_PREFIX}${second}`, 'next'));
    await harness.waitFor(commandLifecycle(firstId, 'queued'), 'first inline steering queued');
    await harness.waitFor(commandLifecycle(secondId, 'queued'), 'second inline steering queued');
    held.release();
    await harness.waitFor(commandLifecycle(secondId, 'completed'), 'inline steering completed');
    await harness.waitFor(providerState('idle'), 'provider idle');

    expect(harness.model.requests()).toHaveLength(2);
    const request = harness.model.requests().at(-1)!;
    const toolResult = request.toolResults.find(
      (result) => result.toolUseId === 'toolu_inline_protocol',
    );
    expect(toolResult?.content).toContain(toolOutput);
    const modelText = claudeModelInputText(request);
    expect(modelText.split(`${STEERING_PREFIX}${first}`)).toHaveLength(2);
    expect(modelText.split(`${STEERING_PREFIX}${second}`)).toHaveLength(2);
    expect(modelText.indexOf(toolOutput)).toBeLessThan(modelText.indexOf(first));
    expect(modelText.indexOf(first)).toBeLessThan(modelText.indexOf(second));
    expect(harness.results()).toHaveLength(1);
    expect(harness.results()[0]?.user_message_uuid).toBe(originalId);

    const entries = await harness.waitForNativeEntries((nativeEntries) => (
      JSON.stringify(nativeEntries).includes(first)
      && JSON.stringify(nativeEntries).includes(second)
    ), 'inline queued-command attachments');
    const queued = entries.filter((entry) => (
      entry.type === 'attachment'
      && asRecord(entry.attachment).type === 'queued_command'
    ));
    expect(queued.map((entry) => asRecord(entry.attachment).prompt)).toEqual([
      [{ type: 'text', text: `${STEERING_PREFIX}${first}` }],
      [{ type: 'text', text: `${STEERING_PREFIX}${second}` }],
    ]);
    harness.model.assertSettled();
  }, 30_000);

  test('deduplicates queued native UUIDs without sampling replacement content', async () => {
    const harness = await createHarness();
    const originalId = crypto.randomUUID();
    const duplicateId = crypto.randomUUID();
    const first = marker('DUPLICATE_FIRST');
    const skipped = marker('DUPLICATE_SKIPPED');
    const held = harness.model.scriptHeldTurn([claudeText(marker('DUPLICATE_ORIGINAL_REPLY'))]);
    harness.model.scriptTurn([claudeText(marker('DUPLICATE_STEER_REPLY'))]);

    await harness.send(userFrame(harness.sessionId, originalId, marker('DUPLICATE_ORIGINAL')));
    await held.requested;
    await harness.send(userFrame(harness.sessionId, duplicateId, `${STEERING_PREFIX}${first}`, 'next'));
    await harness.send(userFrame(harness.sessionId, duplicateId, `${STEERING_PREFIX}${skipped}`, 'next'));
    await harness.waitFor(commandLifecycle(duplicateId, 'queued'), 'duplicate input queued');
    held.release();
    await harness.waitFor(commandLifecycle(duplicateId, 'completed'), 'first duplicate input completed');
    await harness.waitFor(providerState('idle'), 'provider idle');

    expect(harness.messages.filter(commandLifecycle(duplicateId, 'queued'))).toHaveLength(1);
    expect(harness.messages.filter(commandLifecycle(duplicateId, 'started'))).toHaveLength(1);
    expect(harness.messages.filter(userReplay(duplicateId))).toHaveLength(1);
    const requests = harness.model.requests();
    expect(requests.filter((request) => request.userTexts.some((text) => text.includes(first))))
      .toHaveLength(1);
    expect(requests.every((request) => request.userTexts.every((text) => !text.includes(skipped))))
      .toBe(true);
    harness.model.assertSettled();
  }, 30_000);

  test('keeps prefixed slash guidance on the model-input path', async () => {
    const harness = await createHarness();
    const originalId = crypto.randomUUID();
    const steerId = crypto.randomUUID();
    const slash = `/review ${marker('LITERAL_SLASH')}`;
    const held = harness.model.scriptHeldTurn([claudeText(marker('SLASH_ORIGINAL_REPLY'))]);
    harness.model.scriptTurn([claudeText(marker('SLASH_STEER_REPLY'))]);

    await harness.send(userFrame(harness.sessionId, originalId, marker('SLASH_ORIGINAL')));
    await held.requested;
    await harness.send(userFrame(harness.sessionId, steerId, `${STEERING_PREFIX}${slash}`, 'next'));
    await harness.waitFor(commandLifecycle(steerId, 'queued'), 'slash steering queued');
    held.release();
    await harness.waitFor(commandLifecycle(steerId, 'completed'), 'slash steering completed');
    await harness.waitFor(providerState('idle'), 'provider idle');

    expect(harness.model.requests().at(-1)?.lastUserText)
      .toContain(`${STEERING_PREFIX}${slash}`);
    harness.model.assertSettled();
  }, 30_000);

  test('discovers and expands the built-in code-review command', async () => {
    const harness = await createHarness();
    const requestId = crypto.randomUUID();
    await harness.send({
      type: 'control_request',
      request_id: requestId,
      request: { subtype: 'initialize' },
    });
    const init = await harness.waitFor((message) => message.type === 'control_response'
      && asRecord(message.response).request_id === requestId, 'command discovery');
    const catalog = asRecord(asRecord(init.response).response);
    const commandNames = parseInitSlashCommands(catalog.commands, catalog.skills)
      .map((command) => command.name);
    expect(commandNames).toContain('code-review');
    expect(commandNames).not.toContain('clear');

    const originalId = crypto.randomUUID();
    const steerId = crypto.randomUUID();
    const bareMarker = marker('BARE_SLASH');
    const invocation = `/code-review ${bareMarker}`;
    const held = harness.model.scriptHeldTurn([claudeText(marker('BARE_SLASH_ORIGINAL_REPLY'))]);
    harness.model.scriptTurn([claudeText(marker('BARE_SLASH_REVIEW_REPLY'))]);

    await harness.send(userFrame(harness.sessionId, originalId, marker('BARE_SLASH_ORIGINAL')));
    await held.requested;
    await harness.send(userFrame(harness.sessionId, steerId, invocation, 'next'));
    await harness.waitFor(commandLifecycle(steerId, 'queued'), 'bare slash queued');
    held.release();
    await harness.waitFor(userReplay(steerId), 'bare slash replay');
    await harness.waitFor(commandLifecycle(steerId, 'completed'), 'bare slash completed');
    await harness.waitFor(providerState('idle'), 'provider idle');

    expect(harness.model.requests()).toHaveLength(2);
    const expandedReview = harness.model.requests()[1]?.lastUserText;
    expect(expandedReview).toContain(bareMarker);
    expect(expandedReview).not.toContain(invocation);
    expect(expandedReview).not.toContain(STEERING_PREFIX);
    expect(harness.results().map((result) => result.user_message_uuid)).toEqual([
      originalId, steerId,
    ]);
    expect(harness.results().map((result) => result.session_id)).toEqual([
      harness.sessionId, harness.sessionId,
    ]);
    harness.model.assertSettled();
  }, 30_000);

  test('reports queued steering UUIDs cancelled by interrupt', async () => {
    const harness = await createHarness();
    const originalId = crypto.randomUUID();
    const steerId = crypto.randomUUID();
    const requestId = crypto.randomUUID();
    const held = harness.model.scriptHeldTurn([claudeText(marker('INTERRUPT_ORIGINAL_REPLY'))]);

    await harness.send(userFrame(harness.sessionId, originalId, marker('INTERRUPT_ORIGINAL')));
    await held.requested;
    await harness.send(userFrame(
      harness.sessionId,
      steerId,
      `${STEERING_PREFIX}${marker('INTERRUPT_STEER')}`,
      'next',
    ));
    await harness.waitFor(commandLifecycle(steerId, 'queued'), 'interrupt steering queued');
    await harness.send({
      type: 'control_request',
      request_id: requestId,
      request: { subtype: 'interrupt', cancel_queued: true },
    });
    const response = await harness.waitFor(
      (message) => message.type === 'control_response'
        && asRecord(message.response).request_id === requestId,
      'interrupt receipt',
    );
    held.release();

    const receipt = asRecord(asRecord(response.response).response);
    expect(receipt.cancelled).toContain(steerId);
    expect(receipt.still_queued).not.toContain(steerId);
    expect(harness.messages.filter(commandLifecycle(steerId, 'started'))).toEqual([]);
    harness.allowNonzeroExit();
  }, 30_000);
});

type JsonRecord = Record<string, unknown>;

class DirectClaudeHarness {
  readonly model = FakeClaudeModel.start();
  readonly sessionId = crypto.randomUUID();
  readonly messages: JsonRecord[] = [];
  readonly #root: string;
  readonly project: string;
  readonly #configHome: string;
  readonly #process: Bun.Subprocess<'pipe', 'pipe', 'pipe'>;
  readonly #stdout: Promise<void>;
  readonly #stderr: Promise<string>;
  #parseFailure: Error | null = null;
  #disposed = false;
  #nonzeroExitAllowed = false;
  #inputClosed = false;

  private constructor(root: string, project: string, configHome: string) {
    this.#root = root;
    this.project = project;
    this.#configHome = configHome;
    const environment = { ...process.env };
    delete environment.CLAUDECODE;
    delete environment.CLAUDE_CONFIG_DIR;
    delete environment.CLAUDE_CODE_DISABLE_TERMINAL_TITLE;
    Object.assign(environment, {
      HOME: join(root, 'home'),
      CLAUDE_CONFIG_DIR: configHome,
      ANTHROPIC_API_KEY: 'garcon-scripted-claude-key',
      ANTHROPIC_AUTH_TOKEN: '',
      ANTHROPIC_BASE_URL: this.model.baseUrl,
      CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: '1',
      CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS: '1',
    });
    this.#process = Bun.spawn([
      CLAUDE_BINARY,
      '--print',
      '--output-format', 'stream-json',
      '--input-format', 'stream-json',
      '--replay-user-messages',
      '--verbose',
      '--model', 'haiku',
      '--permission-mode', 'bypassPermissions',
      '--effort', 'low',
      `--session-id=${this.sessionId}`,
      '-p', '',
    ], {
      cwd: project,
      env: environment,
      stdin: 'pipe',
      stdout: 'pipe',
      stderr: 'pipe',
    });
    this.#stdout = this.#readStdout();
    this.#stderr = new Response(this.#process.stderr).text();
  }

  static async create(): Promise<DirectClaudeHarness> {
    const root = await mkdtemp(join(tmpdir(), 'garcon-claude-steering-protocol-'));
    const project = join(root, 'project');
    const configHome = join(root, 'claude-config');
    await Promise.all([
      mkdir(project, { recursive: true }),
      mkdir(configHome, { recursive: true }),
      mkdir(join(root, 'home'), { recursive: true }),
    ]);
    return new DirectClaudeHarness(root, project, configHome);
  }

  async send(message: JsonRecord): Promise<void> {
    const input = this.#process.stdin;
    if (typeof input === 'number') throw new Error('Claude stdin was not piped.');
    input.write(`${JSON.stringify(message)}\n`);
    await input.flush();
  }

  async closeInput(): Promise<void> {
    if (this.#inputClosed) return;
    this.#inputClosed = true;
    const input = this.#process.stdin;
    if (typeof input !== 'number') await input.end();
  }

  async waitFor(
    predicate: (message: JsonRecord, index: number) => boolean,
    description: string,
    timeoutMs = 10_000,
  ): Promise<JsonRecord> {
    const deadline = Date.now() + timeoutMs;
    while (Date.now() < deadline) {
      const match = this.messages.find(predicate);
      if (match) return match;
      if (this.#parseFailure) throw this.#parseFailure;
      await Bun.sleep(10);
    }
    throw new Error(`Timed out waiting for ${description}`);
  }

  results(): JsonRecord[] {
    return this.messages.filter((message) => message.type === 'result');
  }

  async nativeEntries(): Promise<JsonRecord[]> {
    const projectKey = resolve(this.project).normalize('NFC').replace(/[^a-zA-Z0-9]/g, '-');
    const filePath = join(this.#configHome, 'projects', projectKey, `${this.sessionId}.jsonl`);
    const content = await readFile(filePath, 'utf8');
    return content.split('\n').filter(Boolean).map((line) => JSON.parse(line) as JsonRecord);
  }

  async waitForNativeEntries(
    predicate: (entries: JsonRecord[]) => boolean,
    description: string,
    timeoutMs = 10_000,
  ): Promise<JsonRecord[]> {
    const deadline = Date.now() + timeoutMs;
    while (Date.now() < deadline) {
      try {
        const entries = await this.nativeEntries();
        if (predicate(entries)) return entries;
      } catch {
        // The CLI creates the transcript lazily after the first persisted entry.
      }
      await Bun.sleep(10);
    }
    throw new Error(`Timed out waiting for ${description}`);
  }

  allowNonzeroExit(): void {
    this.#nonzeroExitAllowed = true;
  }

  async dispose(): Promise<void> {
    if (this.#disposed) return;
    this.#disposed = true;
    await this.closeInput();
    const exited = await Promise.race([
      this.#process.exited.then(() => true),
      Bun.sleep(5_000).then(() => false),
    ]);
    if (!exited) {
      this.#process.kill();
      await this.#process.exited;
    }
    await this.#stdout;
    const stderr = await this.#stderr;
    this.model.stop();
    await rm(this.#root, { recursive: true, force: true });
    if (this.#parseFailure) throw this.#parseFailure;
    if (
      !this.#nonzeroExitAllowed
      && this.#process.exitCode
      && this.#process.exitCode !== 0
      && !stderr.includes('Interrupted')
    ) {
      throw new Error(`Claude protocol probe exited ${this.#process.exitCode}: ${stderr}`);
    }
  }

  async #readStdout(): Promise<void> {
    try {
      const output = this.#process.stdout;
      if (typeof output === 'number') throw new Error('Claude stdout was not piped.');
      const reader = output.getReader();
      const decoder = new TextDecoder();
      let buffer = '';
      while (true) {
        const { done, value } = await reader.read();
        if (done) break;
        buffer += decoder.decode(value, { stream: true });
        const lines = buffer.split('\n');
        buffer = lines.pop() ?? '';
        for (const line of lines) {
          if (line.trim()) this.messages.push(JSON.parse(line) as JsonRecord);
        }
      }
      buffer += decoder.decode();
      if (buffer.trim()) this.messages.push(JSON.parse(buffer) as JsonRecord);
    } catch (error) {
      this.#parseFailure = error instanceof Error ? error : new Error(String(error));
    }
  }
}

async function createHarness(): Promise<DirectClaudeHarness> {
  const harness = await DirectClaudeHarness.create();
  createdHarnesses.push(harness);
  return harness;
}

function userFrame(
  sessionId: string,
  uuid: string,
  text: string,
  priority?: 'next',
): JsonRecord {
  return {
    type: 'user',
    message: { role: 'user', content: [{ type: 'text', text }] },
    parent_tool_use_id: null,
    session_id: sessionId,
    uuid,
    ...(priority ? { priority } : {}),
  };
}

function commandLifecycle(uuid: string, state: string): (message: JsonRecord) => boolean {
  return (message) => message.type === 'command_lifecycle'
    && message.command_uuid === uuid
    && message.state === state;
}

function userReplay(uuid: string): (message: JsonRecord) => boolean {
  return (message) => message.type === 'user'
    && message.uuid === uuid
    && message.isReplay === true;
}

function providerState(state: string): (message: JsonRecord) => boolean {
  return (message) => message.type === 'system'
    && message.subtype === 'session_state_changed'
    && message.state === state;
}

function asRecord(value: unknown): JsonRecord {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
    ? value as JsonRecord
    : {};
}

function marker(label: string): string {
  return `CLAUDE_PROTOCOL_STEER_${label}_${crypto.randomUUID().replaceAll('-', '')}`;
}

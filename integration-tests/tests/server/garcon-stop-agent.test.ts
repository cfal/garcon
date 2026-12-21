import { setExecutorScriptRules } from '../../support/garcon-script.js';
import { cliConnectionArguments, spawnCli } from '../../support/cli-fixture.js';
import { expect, test } from 'bun:test';
import { fileURLToPath } from 'node:url';
import type { ChatMessagesMessage, ServerWsMessage } from '../../../contract/ws-events.js';
import { messagesOfType, userContents } from '../../support/chat-assertions.js';
import { cliEnvironment } from '../../support/cli-environment.js';
import { withCliFixture, type IntegrationFixture } from '../../support/cli-fixture.js';
import { throwingRejectionOf } from '../../support/promise-assertions.js';

const WORKSPACE = 'stop-agent';

async function childOutcome(fixture: IntegrationFixture, parent: string, ref: string, status: string, afterIndex: number) {
  const event = await fixture.client.waitForEvent(
    (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === parent
      && event.messages.some(({ message }) => message.type === 'transcript-notice'
        && message.detail && 'ref' in message.detail && message.detail.ref === ref
        && 'status' in message.detail && message.detail.status === status),
    `child ${ref} ${status}`, { afterIndex },
  );
  const detail = messagesOfType(event.messages, 'transcript-notice').find((message) =>
    message.detail && 'ref' in message.detail && message.detail.ref === ref)?.detail;
  if (!detail || !('chatId' in detail) || typeof detail.chatId !== 'string') throw new Error('Missing child identity');
  return detail;
}

for (const creation of ['markup', 'cli'] as const) for (const remove of [false, true]) {
  test(`${creation} delegated child can be ${remove ? 'removed while active' : 'stopped and resumed'} without a stop reply`, async () => {
    await withCliFixture(`stop-agent-${creation}-${remove}`, async (fixture) => {
      await setExecutorScriptRules(fixture, { start_chat: 'allow', resume_chat: 'allow', stop_chat: 'allow', delete_chat: 'allow', change_target: 'allow' });
      const agent = fixture.directAgents.openAiResponses;
      const model = fixture.fakeProviders.openAiResponses;
      const parent = fixture.newChatId();
      const initial = model.holdNext({ lastUserText: 'Synthetic parent task.' });
      const cursor = fixture.client.markEvents();
      const started = await fixture.client.startDirectChat({ chatId: parent, projectPath: fixture.executionDirs.project,
        content: 'Synthetic parent task.', agent });
      await initial.received;
      initial.releaseText('Synthetic parent ready.');
      await fixture.client.waitForTurnTerminal(parent, started.turnId!, { afterIndex: cursor });

      const heldChild = model.holdNext({ lastUserText: 'Synthetic child task.' });
      let child: string;
      if (creation === 'cli') {
        const processRun = spawnCli([...cliConnectionArguments(fixture), 'start-async', '--cwd', fixture.executionDirs.project, '--agent', agent.agentId,
          '--provider', agent.provider.providerId, '--endpoint', agent.provider.endpointId,
          '--model', agent.provider.model, '--parent', parent, 'Synthetic child task.'], {
          cwd: fileURLToPath(new URL('../../..', import.meta.url)),
          env: cliEnvironment(), stdout: 'pipe', stderr: 'pipe',
        });
        const [code, stdout, stderr] = await Promise.all([processRun.exited,
          new Response(processRun.stdout).text(), new Response(processRun.stderr).text()]);
        expect(stderr).toBe('');
        expect(code).toBe(0);
        const id = /^chat id: (\d{16})$/m.exec(stdout)?.[1];
        if (!id) throw new Error('CLI omitted child identity');
        child = id;
      } else {
        const emission = model.holdNext({ lastUserText: 'Delegate synthetic work.' });
        const ack = model.holdNext({ lastUserTextIncludes: 'status="accepted"' });
        await fixture.client.runDirectChat({ chatId: parent, content: 'Delegate synthetic work.', agent });
        await emission.received;
        emission.releaseText(`<garcon-start-agent ref="child" async="true" agent="${agent.agentId}" provider="${agent.provider.providerId}" model="${agent.provider.model}">Synthetic child task.</garcon-start-agent>`);
        child = (await childOutcome(fixture, parent, 'child', 'accepted', cursor)).chatId as string;
        await ack.received;
        const ackCursor = fixture.client.markEvents();
        ack.releaseText('Synthetic delegation acknowledged.');
        await fixture.client.waitForProcessing(parent, false, { afterIndex: ackCursor });
      }
      await heldChild.received;
      expect((await fixture.client.listChats()).sessions.find((chat) => chat.id === child)?.parentChatId)
        .toEqual(parent);

      const stopEmission = model.holdNext({ lastUserText: 'Stop synthetic child.' });
      const beforeStop = model.requests().length;
      const stopCursor = fixture.client.markEvents();
      const stop = await fixture.client.runDirectChat({ chatId: parent, content: 'Stop synthetic child.', agent });
      await stopEmission.received;
      const childAborted = heldChild.expectAbort();
      stopEmission.releaseText(`Synthetic stop issued.\n<garcon-stop-agent chat-id="${child}"${remove ? ' remove="true"' : ''} />`);
      await Promise.all([
        childAborted,
        remove
          ? fixture.client.waitForEvent((event): event is ServerWsMessage => event.type === 'chat-session-deleted' && event.chatId === child,
            'delegated child deleted', { afterIndex: stopCursor })
          : fixture.client.waitForSessionStopped(child, { afterIndex: stopCursor }),
      ]);
      if (remove) {
        expect((await fixture.client.listChats()).sessions.some((chat) => chat.id === child)).toBe(false);
        expect(await throwingRejectionOf(fixture.client.getMessages(child))).toThrow();
      } else {
        expect(userContents((await fixture.client.getMessages(child)).messages)).toEqual(['Synthetic child task.']);
      }
      await fixture.client.waitForTurnTerminal(parent, stop.turnId!, { afterIndex: stopCursor });
      expect(model.requests()).toHaveLength(beforeStop + 1);
      const history = await fixture.client.getMessages(parent);
      expect(JSON.stringify(history)).not.toContain('agent-stop-request');
      expect(JSON.stringify(history)).not.toContain('stop-agent-result');
      expect(messagesOfType(history.messages, 'assistant-message').at(-1)?.content).toBe('Synthetic stop issued.');

      if (!remove) {
        const next = model.holdNext({ lastUserTextIncludes: 'Synthetic resumed task.' });
        const emission = model.holdNext({ lastUserText: 'Resume synthetic child.' });
        const ack = model.holdNext({ lastUserTextIncludes: 'status="accepted"' });
        const resumeCursor = fixture.client.markEvents();
        await fixture.client.runDirectChat({ chatId: parent, content: 'Resume synthetic child.', agent });
        await emission.received;
        emission.releaseText(`<garcon-resume-agent ref="resumed" async="true" chat-id="${child}">Synthetic resumed task.</garcon-resume-agent>`);
        expect(await childOutcome(fixture, parent, 'resumed', 'accepted', resumeCursor)).toMatchObject({ chatId: child });
        await next.received;
        await ack.received;
        const ackCursor = fixture.client.markEvents();
        ack.releaseText('Synthetic resume acknowledged.');
        next.releaseText('Synthetic resumed final.');
        await fixture.client.waitForProcessing(child, false, { afterIndex: resumeCursor });
        expect(userContents((await fixture.client.getMessages(child)).messages))
          .toEqual(['Synthetic child task.', 'Synthetic resumed task.']);
        await fixture.client.waitForTurnTerminal(child, undefined, { afterIndex: resumeCursor });
        await fixture.client.waitForTurnTerminal(parent, undefined, { afterIndex: ackCursor });
        await fixture.client.waitForProcessing(parent, false, { afterIndex: ackCursor });
      }
    }, { namedWorkspace: WORKSPACE });
  }, 60_000);
}

for (const remove of [false, true]) test(`stop with remove=${remove} releases parent locks before a synchronous child result`, async () => {
  await withCliFixture(`stop-child-waiter-${remove}`, async (fixture) => {
    await setExecutorScriptRules(fixture, { start_chat: 'allow', resume_chat: 'allow', stop_chat: 'allow', delete_chat: 'allow', change_target: 'allow' });
    const agent = fixture.directAgents.openAiResponses;
    const model = fixture.fakeProviders.openAiResponses;
    const parent = fixture.newChatId();
    const emission = model.holdNext({ lastUserText: 'Delegate pending work.' });
    const childRun = model.holdNext({ lastUserText: 'Pending child work.' });
    const ack = model.holdNext({ lastUserTextIncludes: 'status="accepted"' });
    const terminal = model.holdNext({ lastUserTextIncludes: 'status="interrupted"' });
    const cursor = fixture.client.markEvents();
    await fixture.client.startDirectChat({ chatId: parent, projectPath: fixture.executionDirs.project, content: 'Delegate pending work.', agent });
    await emission.received;
    emission.releaseText(`<garcon-start-agent ref="pending" agent="${agent.agentId}" provider="${agent.provider.providerId}" model="${agent.provider.model}">Pending child work.</garcon-start-agent>`);
    const admitted = await childOutcome(fixture, parent, 'pending', 'accepted', cursor);
    const child = admitted.chatId as string;
    await childRun.received;
    await ack.received;
    await fixture.client.enqueueNew(child, 'Synthetic queued work.');
    const pending = await fixture.client.getExecutionControl(child);
    const childAborted = childRun.expectAbort();
    ack.releaseText(`<garcon-stop-agent chat-id="${child}" remove="${remove}" />`);
    const [, interrupted] = await Promise.all([childAborted, childOutcome(fixture, parent, 'pending', 'interrupted', cursor)]);
    expect(interrupted).toMatchObject({ reason: remove ? 'chat-deleted' : 'user-stop',
      output: { availability: 'unavailable', reason: 'no-final-response' } });
    await terminal.received;
    const terminalCursor = fixture.client.markEvents();
    terminal.releaseText('Synthetic terminal observed.');
    await fixture.client.waitForProcessing(parent, false, { afterIndex: terminalCursor });
    if (remove) {
      expect((await fixture.client.listChats()).sessions.some((chat) => chat.id === child)).toBe(false);
      const answerEvent = await fixture.client.waitForEvent(
        (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === parent
          && event.messages.some(({ message }) => message.type === 'assistant-message'
            && message.content === 'Synthetic terminal observed.'),
        'parent reply to interrupted child result', { afterIndex: terminalCursor },
      );
      const answer = answerEvent.messages.find(({ message }) => message.type === 'assistant-message'
        && message.content === 'Synthetic terminal observed.')!;
      const span = await fixture.client.waitForEvent(
        (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === parent
          && event.transcriptViewId === answerEvent.transcriptViewId && event.lastOrdinal > answer.ordinal
          && event.turnId !== undefined,
        'identified parent terminal row', { afterIndex: terminalCursor },
      );
      expect(await fixture.client.waitForTurnTerminal(parent, span.turnId!, { afterIndex: terminalCursor }))
        .toMatchObject({ type: 'agent-run-finished', outcome: 'finished' });
      return;
    }

    const stopped = await fixture.client.getExecutionControl(child);
    expect(stopped.queue.entries).toEqual(pending.queue.entries);
    expect(stopped.queue.pause).toMatchObject({ kind: 'manual' });
    const resume = model.holdNext({ lastUserText: 'Try a child resume.' });
    const rejected = model.holdNext({ lastUserTextIncludes: 'status="rejected"' });
    const resumeCursor = fixture.client.markEvents();
    await fixture.client.runDirectChat({ chatId: parent, content: 'Try a child resume.', agent });
    await resume.received;
    resume.releaseText(`<garcon-resume-agent ref="busy" chat-id="${child}">Must not overtake the queue.</garcon-resume-agent>`);
    expect(await childOutcome(fixture, parent, 'busy', 'rejected', resumeCursor)).toMatchObject({ reason: 'busy' });
    await rejected.received;
    const rejectedCursor = fixture.client.markEvents();
    rejected.releaseText('Synthetic busy rejection observed.');
    expect((await fixture.client.getExecutionControl(child)).queue.pause).toEqual(stopped.queue.pause);
    expect(model.requests().some((request) => request.lastUserText.includes('Must not overtake'))).toBe(false);
    const queued = model.holdNext({ lastUserTextIncludes: 'Synthetic queued work.' });
    const queueCursor = fixture.client.markEvents();
    if (!stopped.queue.pause) throw new Error('Missing stop pause');
    await fixture.client.resumeQueue(child, stopped.queue.pause.id);
    await queued.received;
    queued.releaseText('Synthetic queued work completed.');
    await fixture.client.waitForProcessing(child, false, { afterIndex: queueCursor });
    expect((await fixture.client.getExecutionControl(child)).queue.entries).toEqual([]);
    expect(JSON.stringify(await fixture.client.getMessages(parent))).not.toContain('stop-agent-result');
    await fixture.client.waitForTurnTerminal(parent, undefined, { afterIndex: rejectedCursor });
  }, { namedWorkspace: WORKSPACE });
}, 60_000);

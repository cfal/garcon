import { expect, it } from 'bun:test';
import { CommandLedger, PRE_SCHEDULE_FAILURE_ERROR_CODE } from '../command-ledger.js';

const chatId = 'chat-1';
const input = (id: string) => ({ commandType: 'agent-run', chatId, clientRequestId: id, turnId: id, payload: {} });

it('publishes a captured deletion without disarming the successor deletion fence', async () => {
  const ledger = new CommandLedger();
  await ledger.accept(input('old'));
  ledger.beginChatDeletion(chatId);
  const removed = ledger.captureChatDeletion(chatId);
  await ledger.accept(input('successor'));
  ledger.beginChatDeletion(chatId);
  await ledger.settleChatDeletion(removed);
  expect(await ledger.getTurnRecord(chatId, 'old')).toMatchObject({ interruptionReason: 'chat-deleted' });
  const held = await ledger.markPublicTerminal(chatId, 'successor', 'chat-deleted');
  expect(held?.publicTerminalAt).toBeUndefined();
  await ledger.cancelChatDeletion(chatId);
  const next = await ledger.getTurnRecord(chatId, 'successor');
  expect(next?.publicTerminalAt).toBeDefined();
  expect(next?.interruptionReason).toBe('user-stop');
});

it('does not retarget a captured deletion to a reaccepted pre-schedule failure', async () => {
  const ledger = new CommandLedger();
  const first = await ledger.accept(input('retry'));
  await ledger.update(first.record.key, { status: 'failed', errorCode: PRE_SCHEDULE_FAILURE_ERROR_CODE });
  ledger.beginChatDeletion(chatId);
  const removed = ledger.captureChatDeletion(chatId);
  expect(await ledger.accept(input('retry'))).toMatchObject({ kind: 'accepted' });
  await ledger.settleChatDeletion(removed);
  const retry = await ledger.getRecord(first.record.key);
  expect(retry?.status).toBe('accepted');
  expect(retry?.interruptionReason).toBeUndefined();
  expect(retry?.publicTerminalAt).toBeUndefined();
});

it('does not retarget a captured deletion after eviction of a private terminal', async () => {
  const ledger = new CommandLedger({ recordLimit: 0 });
  const request = input('first');
  const old = await ledger.accept(request);
  ledger.beginChatDeletion(chatId);
  const removed = ledger.captureChatDeletion(chatId);
  // A retained private terminal can be trimmed without public settlement.
  await ledger.update(old.record.key, { status: 'failed', retainedPrivateTerminal: true });
  expect(await ledger.getRecord(old.record.key)).toBeNull();

  const successor = await ledger.accept(request);
  expect(successor).toMatchObject({ kind: 'accepted', record: { key: old.record.key } });
  await ledger.settleChatDeletion(removed);
  expect(await ledger.getRecord(old.record.key)).toEqual(successor.record);
});

it('does not retarget a captured deletion after a turn identity update', async () => {
  const ledger = new CommandLedger();
  const old = await ledger.accept(input('first'));
  ledger.beginChatDeletion(chatId);
  const removed = ledger.captureChatDeletion(chatId);
  const replacement = await ledger.update(old.record.key, { turnId: 'replacement' });
  expect(replacement?.turnId).toBe('replacement');

  await ledger.settleChatDeletion(removed);
  expect(await ledger.getRecord(old.record.key)).toEqual(replacement);
});

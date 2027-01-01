import type { PrimaryWsServerMessage } from '../../contract/ws-protocol.js';

export interface ExpectedTurn {
  chatId: string;
  turnId: string;
  outcome: 'finished' | 'interrupted';
}

export function terminalOutcomesMatch(expected: ExpectedTurn[], events: readonly PrimaryWsServerMessage[]): boolean {
  if (new Set(expected.map(turn => JSON.stringify([turn.chatId, turn.turnId]))).size !== expected.length) return false;
  const terminals = events.filter(event => event.type === 'agent-run-finished' || event.type === 'agent-run-failed');
  return terminals.length === expected.length && expected.every(turn => {
    const matching = terminals.filter(event => event.chatId === turn.chatId && event.turnId === turn.turnId);
    return matching.length === 1 && matching[0].type === 'agent-run-finished'
      && matching[0].exitCode === 0 && matching[0].outcome === turn.outcome;
  });
}

export function terminalOutcomesComplete(
  expected: readonly ExpectedTurn[],
  totalExpectedTerminals: number,
  extraFinished: { chatId: string; count: number },
  events: readonly PrimaryWsServerMessage[],
): boolean {
  if (new Set(expected.map(turn => turn.turnId)).size !== expected.length) return false;
  const terminals = events.filter(event => event.type === 'agent-run-finished' || event.type === 'agent-run-failed');
  if (terminals.length !== totalExpectedTerminals || terminals.some(event => event.type === 'agent-run-failed')) return false;
  const finished = terminals.filter(event => event.type === 'agent-run-finished');
  const turnIds = finished.map(event => event.turnId);
  if (new Set(turnIds).size !== turnIds.length) return false;
  if (!expected.every(turn => {
    const matching = finished.filter(event => event.turnId === turn.turnId);
    return matching.length === 1 && matching[0].chatId === turn.chatId
      && matching[0].outcome === turn.outcome && matching[0].exitCode === 0;
  })) return false;
  const known = new Set(expected.map(turn => turn.turnId));
  const extras = finished.filter(event => event.turnId === undefined || !known.has(event.turnId));
  return extras.length === extraFinished.count && extras.every(event =>
    event.chatId === extraFinished.chatId && event.outcome === 'finished' && event.exitCode === 0);
}

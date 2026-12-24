import { parseAgentTurnReceipt } from '../../../../contract/agent-turn-receipt.ts';

export function hasTurnReceipt(value: unknown): boolean {
  try {
    parseAgentTurnReceipt(value);
    return true;
  } catch {
    return false;
  }
}

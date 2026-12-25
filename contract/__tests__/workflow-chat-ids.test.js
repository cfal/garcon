import { expect, it } from 'bun:test';
import {
  isSimulatedWorkflowChatId,
  isSimulatedWorkflowTurnId,
  liveWorkflowChatId,
} from '../workflow-types.ts';

it('keeps live workflow chat IDs separate from simulations and invalid timestamps', () => {
  expect(liveWorkflowChatId('1700000000000000')).toBe('1700000000000000');
  for (const value of ['sim:sim/a:1', '0000000000000000', '9999999999999999', 1700000000000000]) {
    expect(liveWorkflowChatId(value)).toBeNull();
  }
});

it('checks simulated chat and turn prefixes, attempt bounds and address length', () => {
  const suffix = 'sim/' + 'a'.repeat(93) + ':4294967295';
  expect(isSimulatedWorkflowChatId('sim:' + suffix)).toBe(true);
  expect(isSimulatedWorkflowTurnId('sim-turn:' + suffix)).toBe(true);
  expect(isSimulatedWorkflowTurnId('sim:' + suffix)).toBe(false);
  expect(isSimulatedWorkflowChatId('sim-turn:' + suffix)).toBe(false);
  for (const invalid of ['sim/a:0', 'sim/a:4294967296', 'sim/a:1\n', 'sim/a' + suffix.slice(4)]) {
    expect(isSimulatedWorkflowChatId('sim:' + invalid)).toBe(false);
    expect(isSimulatedWorkflowTurnId('sim-turn:' + invalid)).toBe(false);
  }
});

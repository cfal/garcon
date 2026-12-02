import { describe, expect, it } from 'vitest';
import type { QueueEntry } from '$shared/queue-state';
import * as m from '$lib/paraglide/messages.js';
import { agentOwnerLabel, effectiveTailOwner } from '../effective-agent-owner.js';

const remote = '22222222-2222-4222-8222-222222222222';

function entry(id: string, agentSwitch?: QueueEntry['agentSwitch']): QueueEntry {
	return {
		id,
		content: 'Synthetic queued prompt',
		kind: 'turn',
		attachments: [],
		...(agentSwitch ? { agentSwitch } : {}),
		revision: 1,
		createdAt: '2026-08-04T00:00:00.000Z',
		updatedAt: '2026-08-04T00:00:00.000Z',
	};
}

const sources = {
	catalogs: { forExecutor: () => ({ getAgentLabel: (agentId: string) => `Agent ${agentId}` }) },
	executors: { label: (executorId: string) => `Executor ${executorId}` },
};

describe('effective agent owner', () => {
	it('follows the last queued switch, else the durable owner', () => {
		const durable = { agentId: 'claude', executorId: 'local' };
		const queue = (entries: QueueEntry[]) => ({
			queue: { entries, steeringEntryId: null, recentlyDispatched: [], pause: null, reorderRevision: 0 },
		});
		expect(effectiveTailOwner(durable, null)).toBe(durable);
		expect(effectiveTailOwner(durable, queue([entry('a')]))).toBe(durable);
		expect(
			effectiveTailOwner(
				durable,
				queue([
					entry('a', { agentId: 'codex', executorId: 'local', model: 'gpt-5.5' }),
					entry('b', { agentId: 'amp', executorId: remote, model: 'smart' }),
					entry('c'),
				]),
			),
		).toMatchObject({ agentId: 'amp', executorId: remote });
	});

	it('names the executor only when it differs from the chat', () => {
		expect(agentOwnerLabel({ agentId: 'codex', executorId: 'local' }, null, sources)).toBe(
			'Agent codex',
		);
		expect(agentOwnerLabel({ agentId: 'codex', executorId: remote }, 'local', sources)).toBe(
			m.chat_agent_owner_on_executor({ agent: 'Agent codex', executor: `Executor ${remote}` }),
		);
	});
});

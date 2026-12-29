import type { Preamble } from '$shared/preambles';

export function globalPreamble(id: string, title: string, content: string): Preamble {
	return {
		id,
		enabled: true,
		title,
		content,
		scope: { type: 'global' },
		agentIds: [],
		tagFilter: { mode: 'any', tags: [] },
		createdAt: '2029-01-01T00:00:00.000Z',
		updatedAt: '2029-01-01T00:00:00.000Z',
	};
}

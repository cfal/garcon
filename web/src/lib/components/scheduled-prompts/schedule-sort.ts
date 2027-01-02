import { createListSort } from '$lib/utils/list-sort';
import { LOCAL_STORAGE_KEYS } from '$lib/utils/local-persistence';
import { scheduledPromptTargetLabel, type ScheduledPromptView } from './scheduled-prompt-view';

export const createScheduleSort = () =>
	createListSort<ScheduledPromptView>(
		LOCAL_STORAGE_KEYS.scheduledPromptsSort,
		{ name: 'asc', target: 'asc', nextRun: 'asc', lastRun: 'desc', active: 'desc' },
		(view, key) => {
			const p = view.prompt;
			if (key === 'name') return view.title;
			if (key === 'target') return scheduledPromptTargetLabel(view);
			if (key === 'nextRun') {
				const exhausted = p.target.type === 'published-workflow' && p.target.remainingFirings === 0;
				return p.enabled && !exhausted && p.schedule.nextRunAt
					? Date.parse(p.schedule.nextRunAt)
					: null;
			}
			if (key === 'lastRun') return view.lastRun ? Date.parse(view.lastRun.at) : null;
			return p.enabled ? 1 : 0;
		},
	);

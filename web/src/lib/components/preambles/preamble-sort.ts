import type { Preamble, PreamblesSnapshot } from '$shared/preambles';
import { createListSort } from '$lib/utils/list-sort';
import { LOCAL_STORAGE_KEYS } from '$lib/utils/local-persistence';
import { isManualOnly } from '$lib/preambles/preamble-filter.js';

type ErrorMaps = Pick<PreamblesSnapshot, 'textErrors' | 'scriptErrors'> | null | undefined;

export function createPreambleSort(errors: () => ErrorMaps) {
	return createListSort<Preamble>(
		LOCAL_STORAGE_KEYS.preamblesSort,
		{ name: 'asc', alias: 'asc', automatic: 'desc', updatedAt: 'desc' },
		(p, key) => {
			if (key === 'name') return p.title;
			if (key === 'alias') return p.snippetShortName ?? null;
			if (key === 'automatic') {
				if (isManualOnly(p)) return null;
				const map = errors();
				return p.enabled && !map?.textErrors?.[p.id] && !map?.scriptErrors?.[p.id] ? 1 : 0;
			}
			return Date.parse(p.updatedAt);
		},
	);
}

import { describe, expect, it } from 'vitest';
import { CARRYOVER_NOT_IMPORTED } from '$shared/chat-view';
import { displayLocalNotices } from '../degraded-history-notice.js';
import type { LocalNoticeRow } from '../local-notice.js';

const localNotice: LocalNoticeRow = {
	kind: 'local-notice',
	id: 'synthetic-local-notice',
	noticeType: 'info',
	content: 'Synthetic local notice.',
	timestamp: '',
};

describe('displayLocalNotices', () => {
	it('tells the user which release imports a refused chat carryover', () => {
		const notices = displayLocalNotices(false, {
			kind: 'degraded',
			errorCode: CARRYOVER_NOT_IMPORTED,
			retryable: false,
		}, [localNotice]);

		expect(notices).toEqual([
			expect.objectContaining({ kind: 'local-notice', noticeType: 'error' }),
			localNotice,
		]);
		expect(notices[0].content).toContain('Open it once with Garcon 0.4.2');
	});

	it('keeps the generic notice for other degraded history', () => {
		const [notice] = displayLocalNotices(false, {
			kind: 'degraded',
			errorCode: 'TRANSCRIPT_UNAVAILABLE',
			retryable: true,
		}, []);

		expect(notice.content).toBe('Archived history for this chat is unavailable.');
	});

	it('shows no history notice for complete history or once later messages load', () => {
		expect(displayLocalNotices(false, { kind: 'complete' }, [localNotice])).toEqual([localNotice]);
		expect(displayLocalNotices(true, {
			kind: 'degraded',
			errorCode: CARRYOVER_NOT_IMPORTED,
			retryable: false,
		}, [localNotice])).toEqual([]);
	});
});

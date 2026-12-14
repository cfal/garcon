import { describe, expect, it } from 'vitest';
import { workflowScheduleCadence, type WorkflowScheduleCadenceInput } from '../triggers/workflow-schedule-cadence.js';

const first = new Date(2027, 0, 12, 9);
const now = new Date(2027, 0, 11, 9).getTime();
const recurring: WorkflowScheduleCadenceInput = {
	type: 'recurring', firstDate: '2027-01-12', firstTime: '09:00', intervalMinutes: 60, maxFirings: 7,
};

describe('workflow schedule cadence', () => {
	it('pins a single UTC slot and one firing for a one-off', () => {
		expect(workflowScheduleCadence({ ...recurring, type: 'once', maxFirings: undefined }, now)).toEqual({
			ok: true, schedule: { type: 'once', runAtUtc: first.toISOString() }, maxFirings: 1,
		});
	});

	it('preserves exact cadence and requires a finite positive firing allowance', () => {
		expect(workflowScheduleCadence(recurring, now)).toEqual({
			ok: true,
			schedule: { type: 'recurring', firstRunAtUtc: first.toISOString(), intervalMinutes: 60, endAtUtc: null },
			maxFirings: 7,
		});
		expect(workflowScheduleCadence({ ...recurring, maxFirings: Infinity }, now)).toEqual({ ok: false, issue: 'firings' });
		expect(workflowScheduleCadence({ ...recurring, intervalMinutes: 0 }, now)).toEqual({ ok: false, issue: 'interval' });
		expect(workflowScheduleCadence(recurring, first.getTime())).toEqual({ ok: false, issue: 'past' });
		expect(workflowScheduleCadence({ ...recurring, firstDate: '2027-02-31' }, now)).toEqual({ ok: false, issue: 'time' });
	});
});

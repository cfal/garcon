import { pendingScriptPolicyAndSettings } from './script-policy-write-barrier.js';

type SubmissionCheck = 'chat' | 'ownership' | 'executor' | 'agent' | 'selection' | 'draft' | 'handoff';
type SubmissionChecks = Partial<Record<SubmissionCheck, () => boolean>>;

export function failedSubmissionCheck(checks: SubmissionChecks): SubmissionCheck | null {
	for (const name of Object.keys(checks) as SubmissionCheck[]) {
		if (checks[name]?.() === false) return name;
	}
	return null;
}

export function waitForSubmission<T>(
	waitFor: { scriptPolicy?: string; settings?: Promise<boolean> | null },
	recheck: SubmissionChecks,
	resume: (failure: SubmissionCheck | 'write' | null) => T | PromiseLike<T>,
): Promise<T> | null {
	const pending = waitFor.scriptPolicy === undefined
		? waitFor.settings
		: pendingScriptPolicyAndSettings(waitFor.scriptPolicy, waitFor.settings ?? null);
	if (!pending) return null;
	return pending.then(accepted => resume(accepted ? failedSubmissionCheck(recheck) : 'write'));
}

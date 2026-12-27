import { untrack } from 'svelte';
import { getAuth } from '$lib/context';

export function discardCredentialsOnSessionChange(discard: () => void): void {
	const auth = getAuth();
	let draftSession = auth.acceptedSession;
	$effect(() => {
		const session = auth.acceptedSession;
		if (session === null || (draftSession !== null && session !== draftSession)) untrack(discard);
		draftSession = session;
	});
}

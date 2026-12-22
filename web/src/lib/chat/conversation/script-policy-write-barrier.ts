const writes = new Map<string, Set<Promise<boolean>>>();

export function trackScriptPolicyWrite(
	chatId: string,
	operation: Promise<void>,
): Promise<boolean> {
	const settlement = operation.then(
		() => true,
		() => false,
	);
	let pending = writes.get(chatId);
	if (!pending) {
		pending = new Set();
		writes.set(chatId, pending);
	}
	pending.add(settlement);
	void settlement.then(() => {
		const current = writes.get(chatId);
		if (!current?.delete(settlement)) return;
		if (current.size === 0) writes.delete(chatId);
	});
	return settlement;
}

export function pendingScriptPolicyChanges(chatId: string): Promise<boolean> | null {
	return writes.has(chatId) ? waitForScriptPolicyChanges(chatId) : null;
}

export function pendingScriptPolicyAndSettings(
	chatId: string,
	pendingSettings: Promise<boolean> | null,
): Promise<boolean> | null {
	const pendingPolicy = pendingScriptPolicyChanges(chatId);
	if (!pendingSettings) return pendingPolicy;
	if (!pendingPolicy) return pendingSettings;
	return Promise.all([pendingSettings, pendingPolicy]).then(
		([settingsAccepted, policyAccepted]) => settingsAccepted && policyAccepted,
	);
}

export async function waitForScriptPolicyChanges(chatId: string): Promise<boolean> {
	while (true) {
		const pending = writes.get(chatId);
		if (!pending?.size) return true;
		const outcomes = await Promise.all([...pending]);
		if (outcomes.some((outcome) => !outcome)) return false;
	}
}

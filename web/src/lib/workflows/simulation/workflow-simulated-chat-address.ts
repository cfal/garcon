const ADDRESS_SUFFIX = /^sim\/[a-zA-Z0-9_~.%/:\-]+:([1-9]\d{0,9})$/;
const MAX_SIMULATED_CHAT_ID_BYTES = 112;
const MAX_WORKFLOW_ATTEMPT = 0xffff_ffff;

function hasSimulatedAddress(value: unknown, prefix: string, maxLength: number): value is string {
	if (typeof value !== 'string' || value.length > maxLength || !value.startsWith(prefix)) return false;
	const suffix = value.slice(prefix.length);
	const match = ADDRESS_SUFFIX.exec(suffix);
	return match !== null && match[0] === suffix && Number(match[1]) <= MAX_WORKFLOW_ATTEMPT;
}

export function isSimulatedWorkflowChatId(value: unknown): value is string {
	return hasSimulatedAddress(value, 'sim:', MAX_SIMULATED_CHAT_ID_BYTES);
}

export function isSimulatedWorkflowTurnId(value: unknown): value is string {
	return hasSimulatedAddress(value, 'sim-turn:', MAX_SIMULATED_CHAT_ID_BYTES + 'sim-turn:'.length - 'sim:'.length);
}

/** Bounds what one distro's script keeps in local storage. */
export const STARTUP_SCRIPT_MAX_LENGTH = 16_384;

export interface StartupCommand {
	/** The one-based editor line the command starts on. */
	readonly line: number;
	readonly command: string;
}

const RUN_PREFIX = /^RUN(?:\s+|$)/i;

/**
 * Reads a Dockerfile-like startup script: each line is one shell command run
 * on its own, as a Dockerfile `RUN` is, so `cd` and exports do not carry over.
 * The `RUN` prefix is optional, `#` starts a comment line, and a trailing `\`
 * continues the command on the next line.
 */
export function parseStartupScript(text: string): readonly StartupCommand[] {
	const commands: StartupCommand[] = [];
	let pending: { line: number; parts: string[] } | null = null;
	const lines = text.split(/\r?\n/);
	for (let index = 0; index < lines.length; index += 1) {
		const trimmed = lines[index]!.trim();
		if (!pending && (trimmed === '' || trimmed.startsWith('#'))) continue;
		// Comment lines inside a continuation are dropped, as Docker drops them.
		if (pending && trimmed.startsWith('#')) continue;
		const continues = trimmed.endsWith('\\');
		const part = continues ? trimmed.slice(0, -1).trimEnd() : trimmed;
		pending ??= { line: index + 1, parts: [] };
		if (part) pending.parts.push(part);
		if (continues) continue;
		pushCommand(commands, pending);
		pending = null;
	}
	if (pending) pushCommand(commands, pending);
	return commands;
}

function pushCommand(
	commands: StartupCommand[],
	pending: { line: number; parts: readonly string[] },
): void {
	const command = pending.parts.join(' ').replace(RUN_PREFIX, '').trim();
	if (command) commands.push({ line: pending.line, command });
}

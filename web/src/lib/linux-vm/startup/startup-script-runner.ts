import type { StartupCommand } from './startup-script.js';

export interface StartupCommandResult {
	/** Null when a signal ended the command or its session was lost. */
	readonly exitCode: number | null;
	readonly signal: number | null;
}

export interface StartupScriptHost {
	run(
		command: string,
		onOutput: (bytes: Uint8Array) => void,
		signal: AbortSignal,
	): Promise<StartupCommandResult>;
}

export type StartupScriptEvent =
	| { readonly type: 'step'; readonly index: number; readonly command: StartupCommand }
	| { readonly type: 'output'; readonly bytes: Uint8Array };

export type StartupScriptOutcome =
	| { readonly status: 'succeeded' }
	| { readonly status: 'cancelled' }
	| {
			readonly status: 'failed';
			readonly index: number;
			readonly command: StartupCommand;
			readonly result: StartupCommandResult | null;
			readonly error: string | null;
	  };

/** Runs the commands in order and stops at the first that does not exit with 0. */
export async function runStartupScript(
	commands: readonly StartupCommand[],
	host: StartupScriptHost,
	onEvent: (event: StartupScriptEvent) => void,
	signal: AbortSignal,
): Promise<StartupScriptOutcome> {
	for (let index = 0; index < commands.length; index += 1) {
		if (signal.aborted) return { status: 'cancelled' };
		const command = commands[index]!;
		onEvent({ type: 'step', index, command });
		let result: StartupCommandResult;
		try {
			result = await host.run(
				command.command,
				(bytes) => onEvent({ type: 'output', bytes }),
				signal,
			);
		} catch (error) {
			if (signal.aborted) return { status: 'cancelled' };
			const message = error instanceof Error ? error.message : String(error);
			return { status: 'failed', index, command, result: null, error: message };
		}
		if (signal.aborted) return { status: 'cancelled' };
		if (result.exitCode !== 0) {
			return { status: 'failed', index, command, result, error: null };
		}
	}
	return { status: 'succeeded' };
}

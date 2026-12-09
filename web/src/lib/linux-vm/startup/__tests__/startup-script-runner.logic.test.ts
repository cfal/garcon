import { describe, expect, it } from 'vitest';
import {
	runStartupScript,
	type StartupCommandResult,
	type StartupScriptEvent,
	type StartupScriptHost,
} from '../startup-script-runner.js';
import { parseStartupScript } from '../startup-script.js';

function scriptedHost(results: Record<string, StartupCommandResult | Error>) {
	const ran: string[] = [];
	const host = {
		async run(command, onOutput) {
			ran.push(command);
			onOutput(new TextEncoder().encode(`${command}\n`));
			const result = results[command] ?? { exitCode: 0, signal: null };
			if (result instanceof Error) throw result;
			return result;
		},
	} satisfies StartupScriptHost;
	return { host, ran };
}

function collect() {
	const events: string[] = [];
	const decoder = new TextDecoder();
	return {
		events,
		onEvent: (event: StartupScriptEvent) =>
			events.push(
				event.type === 'step' ? `step ${event.index}` : `out ${decoder.decode(event.bytes).trim()}`,
			),
	};
}

describe('runStartupScript', () => {
	it('runs every command in order and reports each step and its output', async () => {
		const { host, ran } = scriptedHost({});
		const { events, onEvent } = collect();
		const outcome = await runStartupScript(
			parseStartupScript('RUN a\nRUN b'),
			host,
			onEvent,
			new AbortController().signal,
		);
		expect(outcome).toEqual({ status: 'succeeded' });
		expect(ran).toEqual(['a', 'b']);
		expect(events).toEqual(['step 0', 'out a', 'step 1', 'out b']);
	});

	it('stops at the first command that does not exit with 0', async () => {
		const { host, ran } = scriptedHost({ b: { exitCode: 2, signal: null } });
		const commands = parseStartupScript('a\nb\nc');
		const outcome = await runStartupScript(
			commands,
			host,
			() => undefined,
			new AbortController().signal,
		);
		expect(outcome).toEqual({
			status: 'failed',
			index: 1,
			command: commands[1],
			result: { exitCode: 2, signal: null },
			error: null,
		});
		expect(ran).toEqual(['a', 'b']);
	});

	it('reports a command that could not run', async () => {
		const { host } = scriptedHost({ a: new Error('no terminal server') });
		const outcome = await runStartupScript(
			parseStartupScript('a'),
			host,
			() => undefined,
			new AbortController().signal,
		);
		expect(outcome).toMatchObject({ status: 'failed', index: 0, error: 'no terminal server' });
	});

	it('stops quietly once cancelled', async () => {
		const abort = new AbortController();
		const ran: string[] = [];
		const host = {
			async run(command) {
				ran.push(command);
				abort.abort();
				throw new Error('aborted');
			},
		} satisfies StartupScriptHost;
		const outcome = await runStartupScript(
			parseStartupScript('a\nb'),
			host,
			() => undefined,
			abort.signal,
		);
		expect(outcome).toEqual({ status: 'cancelled' });
		expect(ran).toEqual(['a']);
	});
});

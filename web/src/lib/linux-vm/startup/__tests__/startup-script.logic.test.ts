import { describe, expect, it } from 'vitest';
import { parseStartupScript } from '../startup-script.js';

describe('parseStartupScript', () => {
	it('reads one command per line, with or without the RUN prefix', () => {
		expect(parseStartupScript('RUN apk add htop\necho ready\nrun  ls /')).toEqual([
			{ line: 1, command: 'apk add htop' },
			{ line: 2, command: 'echo ready' },
			{ line: 3, command: 'ls /' },
		]);
	});

	it('skips comments, blank lines and a bare RUN', () => {
		expect(
			parseStartupScript('# packages\n\n   \nRUN\n  # indented comment\nRUN true\r\n'),
		).toEqual([{ line: 6, command: 'true' }]);
	});

	it('keeps a # that is not at the start of the line for the shell', () => {
		expect(parseStartupScript('echo "#1" # trailing')).toEqual([
			{ line: 1, command: 'echo "#1" # trailing' },
		]);
	});

	it('joins continued lines and drops comments inside a continuation', () => {
		expect(
			parseStartupScript('RUN apt-get install -y \\\n  # editors\n  vim \\\n  foot\necho done'),
		).toEqual([
			{ line: 1, command: 'apt-get install -y vim foot' },
			{ line: 5, command: 'echo done' },
		]);
	});

	it('keeps a continuation that runs to the end of the script', () => {
		expect(parseStartupScript('echo a \\\n  b \\')).toEqual([{ line: 1, command: 'echo a b' }]);
	});

	it('does not treat a word starting with RUN as the prefix', () => {
		expect(parseStartupScript('RUNNER=1 env')).toEqual([{ line: 1, command: 'RUNNER=1 env' }]);
	});
});

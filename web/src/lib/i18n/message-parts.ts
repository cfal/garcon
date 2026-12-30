const SLOT = '\uFFFC';

export function messageParts(message: (slot: string) => string): readonly [string, string] {
	const [before = '', after = ''] = message(SLOT).split(SLOT);
	return [before, after];
}

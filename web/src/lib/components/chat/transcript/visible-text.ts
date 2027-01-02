function marks(plain: string): RegExp {
	const hidden = `(?![${plain}])[\\p{C}\\p{Z}\\p{DI}\\u2800]`;
	return new RegExp(`(?<!\\\\)\\\\+(?=u[\\dA-F]{4}|${hidden})|${hidden}`, 'gu');
}

const LINE_MARKS = marks(' \\u3000');
const SOURCE_MARKS = marks(' \\u3000\\n\\t');

export function visibleText(text: string, source = false): string {
	return text.replace(source ? SOURCE_MARKS : LINE_MARKS, (c) => {
		if (c.startsWith('\\')) return c + c;
		return c.split('').map(unit => '\\u' + unit.charCodeAt(0).toString(16).toUpperCase().padStart(4, '0')).join('');
	});
}

export function readableText(text: string): string {
	return text.replace(/[\p{Cc}\p{Cf}\p{Co}\p{Cn}\p{Zl}\p{Zp}\u115F\u1160\u2800\u3164\uFFA0]/gu,
		c => c === '\n' || c === '\t' || c === '\u200C' || c === '\u200D' ? c : visibleText(c));
}

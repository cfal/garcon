function isHighSurrogate(code: number): boolean {
	return code >= 0xd800 && code <= 0xdbff;
}

export function dropTrailingHighSurrogate(text: string): string {
	return isHighSurrogate(text.charCodeAt(text.length - 1)) ? text.slice(0, -1) : text;
}

export function truncateToLength(text: string, maxLength: number): string {
	if (!(maxLength > 0)) return '';
	if (text.length <= maxLength) return text;
	return dropTrailingHighSurrogate(text.slice(0, maxLength));
}

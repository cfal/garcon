function isHighSurrogate(code: number): boolean {
	return code >= 0xd800 && code <= 0xdbff;
}

export function truncateToLength(text: string, maxLength: number): string {
	if (text.length <= maxLength) return text;
	const end = isHighSurrogate(text.charCodeAt(maxLength - 1)) ? maxLength - 1 : maxLength;
	return text.slice(0, end);
}

import type { WorkflowSourceRef } from '$shared/workflow-types';

export interface WorkflowTextRange {
	readonly from: number;
	readonly to: number;
}

function utf8Length(codePoint: number): number {
	if (codePoint <= 0x7f) return 1;
	if (codePoint <= 0x7ff) return 2;
	if (codePoint <= 0xffff) return 3;
	return 4;
}

export function canonicalLfText(content: string): string {
	return content.replace(/\r\n?/g, '\n');
}

export function utf8OffsetToUtf16(text: string, byteOffset: number): number | null {
	if (byteOffset < 0) return null;
	let bytes = 0;
	let index = 0;
	while (index < text.length) {
		if (bytes === byteOffset) return index;
		if (bytes > byteOffset) return null;
		const codePoint = text.codePointAt(index) ?? 0;
		bytes += utf8Length(codePoint);
		index += codePoint > 0xffff ? 2 : 1;
	}
	return bytes === byteOffset ? index : null;
}

export function lineRange(text: string, line: number): WorkflowTextRange | null {
	if (line < 1) return null;
	let from = 0;
	for (let current = 1; current < line; current += 1) {
		const next = text.indexOf('\n', from);
		if (next < 0) return null;
		from = next + 1;
	}
	const end = text.indexOf('\n', from);
	return { from, to: end < 0 ? text.length : end };
}

export function sourceRefRange(text: string, ref: WorkflowSourceRef): WorkflowTextRange | null {
	if (ref.range) {
		const from = utf8OffsetToUtf16(text, ref.range.start);
		const to = utf8OffsetToUtf16(text, ref.range.end);
		if (from !== null && to !== null && to >= from) return { from, to };
	}
	return lineRange(text, ref.line);
}

export function columnOf(text: string, offset: number): number {
	const lineStart = text.lastIndexOf('\n', offset - 1) + 1;
	return offset - lineStart + 1;
}

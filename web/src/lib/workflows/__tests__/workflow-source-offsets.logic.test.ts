import { describe, expect, it } from 'vitest';
import {
	canonicalLfText,
	columnOf,
	lineRange,
	sourceRefRange,
	utf8OffsetToUtf16,
} from '../source/workflow-source-offsets.js';

const DIGEST = 'synthetic-digest';

describe('workflow source offsets', () => {
	it('maps UTF-8 byte offsets onto UTF-16 positions across multi-byte characters', () => {
		const text = 'aé中😀b';
		expect(utf8OffsetToUtf16(text, 0)).toBe(0);
		expect(utf8OffsetToUtf16(text, 1)).toBe(1);
		expect(utf8OffsetToUtf16(text, 3)).toBe(2);
		expect(utf8OffsetToUtf16(text, 6)).toBe(3);
		expect(utf8OffsetToUtf16(text, 10)).toBe(5);
		expect(utf8OffsetToUtf16(text, 11)).toBe(6);
	});

	it('rejects offsets inside a multi-byte character or past the end', () => {
		const text = 'éx';
		expect(utf8OffsetToUtf16(text, 1)).toBeNull();
		expect(utf8OffsetToUtf16(text, 4)).toBeNull();
		expect(utf8OffsetToUtf16(text, -1)).toBeNull();
	});

	it('normalizes CRLF and CR line breaks before mapping', () => {
		expect(canonicalLfText('one\r\ntwo\rthree\n')).toBe('one\ntwo\nthree\n');
	});

	it('uses the exact byte range when present and valid', () => {
		const text = canonicalLfText('value_x = 1\r\nvalue_é = 2\r\n');
		const range = sourceRefRange(text, {
			bundleDigest: DIGEST,
			relativeFile: 'workflow.py',
			line: 2,
			range: { start: 18, end: 20 },
		});
		expect(range).toEqual({ from: 18, to: 19 });
		expect(text.slice(range!.from, range!.to)).toBe('é');
	});

	it('locates a Python helper call after a multiline Unicode string', () => {
		const prefix = canonicalLfText('prompt = """café\\r\\n中"""\\r\\nasync def helper(wf):\\r\\n    ');
		const call = 'await wf.start_chat("Draft")';
		const start = new TextEncoder().encode(prefix).length;
		const range = sourceRefRange(prefix + call, {
			bundleDigest: DIGEST,
			relativeFile: 'lib/helper.py',
			line: 4,
			range: { start, end: start + call.length },
		});
		expect(range).toEqual({ from: prefix.length, to: prefix.length + call.length });
	});

	it('falls back to the whole line when the range is missing or invalid', () => {
		const text = 'first\nsecond\nthird';
		expect(sourceRefRange(text, { bundleDigest: DIGEST, relativeFile: 'w.py', line: 2 })).toEqual({
			from: 6,
			to: 12,
		});
		expect(
			sourceRefRange(text, {
				bundleDigest: DIGEST,
				relativeFile: 'w.py',
				line: 3,
				range: { start: 400, end: 401 },
			}),
		).toEqual({ from: 13, to: 18 });
		expect(lineRange(text, 9)).toBeNull();
	});

	it('reports one-based columns', () => {
		expect(columnOf('ab\ncd', 4)).toBe(2);
		expect(columnOf('ab', 0)).toBe(1);
	});
});

import { describe, expect, it } from 'bun:test';
import { isRecord, parseWellFormedJson, stableJsonStringify } from '../json.ts';

describe('isRecord', () => {
  it('accepts keyed objects', () => {
    expect(isRecord({ value: 1 })).toBe(true);
    expect(isRecord(Object.create(null))).toBe(true);
  });

  it('rejects non-record JSON values', () => {
    expect(isRecord(null)).toBe(false);
    expect(isRecord([])).toBe(false);
    expect(isRecord('value')).toBe(false);
  });
});

describe('parseWellFormedJson', () => {
  it('accepts paired surrogate escapes, escaped backslashes and a genuine replacement character', () => {
    const text = String.raw`["\ud83D\uDe00","\\ud800","\ufffd"]`;
    expect(parseWellFormedJson(text)).toEqual(['\u{1f600}', String.raw`\ud800`, '\ufffd']);
  });

  it('does not count brackets, braces or escaped quotes inside strings as containers', () => {
    const value = { message: '\\"[{'.repeat(3_073) };
    expect(parseWellFormedJson(JSON.stringify(value))).toEqual(value);
  });

  it.each([
    String.raw`{"value":"\ud800","value":"valid"}`,
    String.raw`{"\uDc00":null}`,
    String.raw`["\ud800 \udc00"]`,
    String.raw`["\\\ud800"]`,
    '"\ud800"',
  ])('refuses unpaired surrogates in %j', (text) => {
    expect(() => parseWellFormedJson(text)).toThrow(SyntaxError);
  });
});

describe('stableJsonStringify', () => {
  it('sorts object keys recursively while preserving array order and JSON semantics', () => {
    const first = { z: 1, nested: { b: 2, a: 1 }, rows: [{ y: 2, x: 1 }, 3] };
    const second = { rows: [{ x: 1, y: 2 }, 3], nested: { a: 1, b: 2 }, z: 1 };
    expect(stableJsonStringify(first)).toBe(stableJsonStringify(second));
    expect(stableJsonStringify([2, 1])).not.toBe(stableJsonStringify([1, 2]));
    expect(stableJsonStringify({ omitted: undefined, kept: null })).toBe('{"kept":null}');
  });
});

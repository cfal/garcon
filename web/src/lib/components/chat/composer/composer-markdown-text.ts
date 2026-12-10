import type { JSONContent } from '@tiptap/core';

const SPECIAL_CHARACTERS = '\\`*_[]~&<>';
const BACKSLASH_ESCAPED = '<>';
const PRIVATE_USE_START = 0xe000;
const PRIVATE_USE_END = 0xf8ff;

const ASCII_PUNCTUATION = /[!-/:-@[-`{-~]/;
const WORD_CHARACTER = /[\p{L}\p{N}]/u;
const AUTOLINK = /^<(?:[a-z][a-z0-9+.-]{1,31}:|[^\s<>@]+@)/i;
const TASK_MARKER = /^\[[ xX]\](?:\s|$)/;

export class MarkdownPrivateUseCharacters {
	readonly used = new Set<number>();
	#strings = new Map<string, boolean>();
	#objects = new WeakMap<object, boolean>();

	scan(value: unknown): boolean {
		if (typeof value === 'string') {
			const cached = this.#strings.get(value);
			if (cached !== undefined) return cached;
			let found = false;
			for (let index = 0; index < value.length; index++) {
				const unit = value.charCodeAt(index);
				if (unit >= PRIVATE_USE_START && unit <= PRIVATE_USE_END) {
					this.used.add(unit);
					found = true;
				}
			}
			this.#strings.set(value, found);
			return found;
		}
		if (value === null || typeof value !== 'object') return false;
		const cached = this.#objects.get(value);
		if (cached !== undefined) return cached;
		let found = false;
		for (const child of Object.values(value)) {
			if (this.scan(child)) found = true;
		}
		this.#objects.set(value, found);
		return found;
	}
}

export interface TextContext {
	lineStart: boolean;
	link: boolean;
}

function literalProseAt(text: string, context: TextContext): (index: number) => boolean {
	const leading = context.lineStart ? text.search(/\S/) : -1;
	let close = -1;
	return (index) => {
		const previous = text[index - 1];
		const next = text[index + 1];
		switch (text[index]) {
			case '\\':
				return next !== undefined && !ASCII_PUNCTUATION.test(next);
			case '*':
				if (index === leading || previous === undefined || next === undefined) return false;
				return /\s/.test(previous) && /\s/.test(next);
			case '_':
				if (previous === undefined || next === undefined) return false;
				return (
					(WORD_CHARACTER.test(previous) && WORD_CHARACTER.test(next)) ||
					(/\s/.test(previous) && /\s/.test(next))
				);
			case '~':
				return text.indexOf('~', index + 1) === -1 && text.indexOf('~') === index;
			case '[': {
				if (context.link || (index === leading && TASK_MARKER.test(text.slice(index)))) return false;
				if (index > close) {
					close = text.indexOf(']', index + 1);
					if (close === -1) close = text.length;
				}
				const after = text[close + 1];
				return after !== '(' && after !== '[' && after !== ':';
			}
			case ']':
				return !context.link;
			case '&':
				return true;
			case '<':
				return !AUTOLINK.test(text.slice(index));
			case '>':
				return index !== leading;
			default:
				return false;
		}
	};
}

export interface TextProtection {
	verbatim(text: string): string;
	prose(text: string, context: TextContext): string;
	restore(markdown: string): string;
}

export function createTextProtection(draft: JSONContent | string): TextProtection | null {
	const characters = new MarkdownPrivateUseCharacters();
	characters.scan(draft);
	const width = SPECIAL_CHARACTERS.length + BACKSLASH_ESCAPED.length;
	let base = PRIVATE_USE_START;
	const occupied = (start: number) => {
		for (let offset = 0; offset < width; offset += 1) if (characters.used.has(start + offset)) return true;
		return false;
	};
	while (base + width - 1 <= PRIVATE_USE_END && occupied(base)) base += width;
	if (base + width - 1 > PRIVATE_USE_END) return null;

	const sentinel = (character: string) =>
		String.fromCharCode(base + SPECIAL_CHARACTERS.indexOf(character));
	const sentinels = new RegExp(
		`[\\u${base.toString(16)}-\\u${(base + width - 1).toString(16)}]`,
		'g',
	);
	const escaped = (character: string) =>
		String.fromCharCode(base + SPECIAL_CHARACTERS.length + BACKSLASH_ESCAPED.indexOf(character));
	const protect = (text: string, literal: (index: number) => boolean) => {
		let output = '';
		for (let index = 0; index < text.length; index += 1) {
			const character = text[index];
			if (!SPECIAL_CHARACTERS.includes(character)) output += character;
			else if (literal(index)) output += sentinel(character);
			else output += BACKSLASH_ESCAPED.includes(character) ? escaped(character) : character;
		}
		return output;
	};
	return {
		verbatim: (text) => protect(text, () => true),
		prose: (text, context) => protect(text, literalProseAt(text, context)),
		restore: (markdown) =>
			markdown.replace(sentinels, (character) => {
				const index = character.charCodeAt(0) - base;
				return index < SPECIAL_CHARACTERS.length
					? SPECIAL_CHARACTERS.charAt(index)
					: `\\${BACKSLASH_ESCAPED.charAt(index - SPECIAL_CHARACTERS.length)}`;
			}),
	};
}

import type { JSONContent } from '@tiptap/core';
import type { Node } from '@tiptap/pm/model';
import { MarkdownPrivateUseCharacters } from './composer-markdown-text.js';

export class ComposerMarkdownCache {
	#blockMarkdown = new WeakMap<Node, string>();
	#rowLines = new WeakMap<Node, string[]>();
	#privateUseContent = new WeakMap<Node, boolean>();

	constructor(private readonly serialize: (document: JSONContent) => string) {}

	run(nodes: readonly Node[]): string {
		const characters = new MarkdownPrivateUseCharacters();
		if (nodes.some((node) => this.#containsPrivateUse(node, characters))) {
			return this.serialize({ type: 'doc', content: nodes.map((node) => node.toJSON()) });
		}
		const blocks = nodes.filter(
			(node, index) => !this.#isEmptyParagraph(node) || !this.#isEmptyParagraph(nodes[index - 1]),
		);
		const rendered = blocks.map((node) => this.#block(node));
		if (rendered.some((source, index) => source === '' && !this.#isEmptyParagraph(blocks[index]))) {
			return this.serialize({ type: 'doc', content: nodes.map((node) => node.toJSON()) });
		}
		return rendered.join('\n\n');
	}

	#containsPrivateUse(node: Node, characters: MarkdownPrivateUseCharacters): boolean {
		const cached = this.#privateUseContent.get(node);
		if (cached !== undefined) return cached;
		const contains =
			characters.scan(node.text) ||
			characters.scan(node.attrs) ||
			node.marks.some((mark) => characters.scan(mark.attrs)) ||
			node.children.some((child) => this.#containsPrivateUse(child, characters));
		this.#privateUseContent.set(node, contains);
		return contains;
	}

	#isEmptyParagraph(node: Node | undefined): boolean {
		return node?.type.name === 'paragraph' && node.childCount === 0;
	}

	#block(node: Node): string {
		const cached = this.#blockMarkdown.get(node);
		if (cached !== undefined) return cached;
		const source =
			node.type.name === 'table'
				? this.#table(node)
				: this.serialize({ type: 'doc', content: [node.toJSON()] });
		this.#blockMarkdown.set(node, source);
		return source;
	}

	#table(table: Node): string {
		const lines: string[] = [];
		table.forEach((row, _offset, index) => {
			let rendered = this.#rowLines.get(row);
			if (!rendered) {
				rendered = this.serialize({
					type: 'doc',
					content: [{ type: 'table', content: [row.toJSON()] }],
				}).split('\n');
				this.#rowLines.set(row, rendered);
			}
			lines.push(...(index === 0 ? rendered : rendered.slice(0, 1)));
		});
		return lines.join('\n');
	}
}

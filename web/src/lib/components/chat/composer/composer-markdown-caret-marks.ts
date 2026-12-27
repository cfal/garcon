import { Extension, type JSONContent } from '@tiptap/core';
import type { Node } from '@tiptap/pm/model';
import { Plugin, PluginKey } from '@tiptap/pm/state';

const composerMarkdownCaretMarksKey = new PluginKey('composerMarkdownCaretMarks');

export interface ComposerMarkdownCaretMarks {
	position: number;
	marks: JSONContent['marks'];
	document: Node;
}

export function composerMarkdownCaretMarks(ref: {
	current: ComposerMarkdownCaretMarks | undefined;
}) {
	return Extension.create({
		name: 'composerMarkdownCaretMarks',
		priority: 1,
		addProseMirrorPlugins() {
			return [
				new Plugin({
					key: composerMarkdownCaretMarksKey,
					props: {
						handleTextInput(view, from, to, text) {
							const target = ref.current;
							if (!target || view.composing) return false;
							ref.current = undefined;
							if (
								from !== target.position ||
								to !== target.position ||
								view.state.doc !== target.document
							)
								return false;
							view.dispatch(
								view.state.tr
									.setStoredMarks(
										(target.marks ?? []).map((mark) => view.state.schema.markFromJSON(mark)),
									)
									.insertText(text, from, to),
							);
							return true;
						},
					},
				}),
			];
		},
	});
}

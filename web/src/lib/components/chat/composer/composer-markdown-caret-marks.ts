import { Extension, type JSONContent } from '@tiptap/core';
import { Plugin } from '@tiptap/pm/state';

export function composerMarkdownCaretMarks(position: number, marks: JSONContent['marks'] = []) {
	return Extension.create({
		name: 'composerMarkdownCaretMarks',
		priority: 1,
		addProseMirrorPlugins() {
			const { schema } = this.editor;
			let pending = true;
			let initial: unknown;
			return [
				new Plugin({
					view(view) {
						initial = view.state.doc;
						return {};
					},
					props: {
						handleTextInput(view, from, to, text) {
							if (!pending || view.composing) return false;
							pending = false;
							if (from !== position || to !== position || view.state.doc !== initial) return false;
							view.dispatch(
								view.state.tr
									.setStoredMarks(marks.map((mark) => schema.markFromJSON(mark)))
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

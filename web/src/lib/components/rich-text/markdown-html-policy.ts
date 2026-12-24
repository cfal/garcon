import { Lexer, type MarkedExtension, type TokenizerExtension } from 'marked';

const INLINE_HTML_TAG = Lexer.rules.inline.gfm.tag;
const ANGLE_AUTOLINK = Lexer.rules.inline.gfm.autolink;
const HTML_COMMENT = /^ {0,3}<!--(?:-?>|[\s\S]*?-->)/;

const literalHtmlTextTokenizer: TokenizerExtension = {
	name: 'text',
	level: 'inline',
	tokenizer(source) {
		if (HTML_COMMENT.test(source)) return;

		let match = INLINE_HTML_TAG.exec(source);
		if (!match && this.lexer.state.inLink) match = ANGLE_AUTOLINK.exec(source);
		if (!match) return;

		return {
			type: 'text',
			raw: match[0],
			text: match[0],
		};
	},
};

export function createLiteralHtmlMarkdownExtension(): MarkedExtension {
	return {
		extensions: [literalHtmlTextTokenizer],
		tokenizer: {
			html(source) {
				const comment = HTML_COMMENT.exec(source);
				if (comment) {
					return {
						type: 'html',
						raw: comment[0],
						text: comment[0],
						block: true,
						pre: false,
					};
				}

				return undefined;
			},
		},
	};
}

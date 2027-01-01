import type { SnippetApproval } from '$shared/script-permissions';
import { getLocale } from '$lib/paraglide/runtime.js';
import * as m from '$lib/paraglide/messages.js';

function marks(plain: string): RegExp {
	const hidden = `(?![${plain}])[\\p{C}\\p{Z}\\p{DI}\\u2800]`;
	return new RegExp(`(?<!\\\\)\\\\+(?=u[\\dA-F]{4}|${hidden})|${hidden}`, 'gu');
}

const LINE_MARKS = marks(' \\u3000');
const SOURCE_MARKS = marks(' \\u3000\\n\\t');

function visibleText(text: string, source = false): string {
	return text.replace(source ? SOURCE_MARKS : LINE_MARKS, (c) => {
		if (c.startsWith('\\')) return c + c;
		return c.split('').map(unit => '\\u' + unit.charCodeAt(0).toString(16).toUpperCase().padStart(4, '0')).join('');
	});
}

export function snippetPresentation(entry: SnippetApproval) {
	const create = entry.previousSource === null;
	const script = entry.kind === 'script';
	const question = create
		? script ? m.script_approval_snippet_create_script : m.script_approval_snippet_create_text
		: script ? m.script_approval_snippet_update_script : m.script_approval_snippet_update_text;
	const details: string[] = [];
	const alias = entry.alias ? ` (/s ${visibleText(entry.alias)})` : '';
	if (create && entry.defaultArguments) {
		details.push(m.snippets_default_arguments_label() + ' · ' + visibleText(entry.defaultArguments));
	}
	if (create) {
		details.push(m.script_approval_snippet_manual());
	} else {
		const users = [];
		if (entry.chats) users.push(m.script_approval_snippet_chats({ count: entry.chats }));
		if (entry.schedules) users.push(m.script_approval_snippet_schedules({ count: entry.schedules }));
		if (users.length) {
			const usage = new Intl.ListFormat(getLocale()).format(users);
			const effect = script ? m.script_approval_snippet_next() : m.script_approval_snippet_delivery();
			details.push([m.script_approval_snippet_usage({ usage }), effect].join(' '));
		}
		if (entry.automatic === 'all-projects') {
			details.push(entry.filtered ? m.script_approval_snippet_all_filtered() : m.script_approval_snippet_all());
		} else if (entry.automatic === 'selected-projects') {
			details.push(entry.filtered ? m.script_approval_snippet_selected_filtered() : m.script_approval_snippet_selected());
		}
		for (const group of entry.removedGroups) {
			details.push(m.script_approval_snippet_removed({ name: visibleText(group) }));
		}
	}
	return {
		summary: question({ title: visibleText(entry.title), alias }),
		details,
		source: visibleText(entry.source, true),
		previousSource: entry.previousSource === null ? undefined : visibleText(entry.previousSource, true),
		label: script ? m.prompts_kind_script() : m.preambles_text(),
	};
}

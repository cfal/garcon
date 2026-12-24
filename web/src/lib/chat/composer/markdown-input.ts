import { literalInputFormat, type InputFormatByModel } from '$shared/input-format';

export type ComposerInputMode = 'source' | 'formatted';

interface MarkdownInputAgent {
	executionPolicy: 'conversation' | 'literal';
	inputFormatByModel: InputFormatByModel;
}

export function acceptsMarkdownInput(
	agent: MarkdownInputAgent | null | undefined,
	model: string,
): boolean {
	if (!agent) return false;
	return (
		agent.executionPolicy !== 'literal' ||
		literalInputFormat(agent.inputFormatByModel, model) === 'markdown'
	);
}

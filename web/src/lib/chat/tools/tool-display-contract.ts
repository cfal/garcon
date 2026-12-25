import type { ToolUseChatMessage } from '$shared/chat-types';

export type ToolPayload = Record<string, unknown>;

export type ToolDisplayMode = 'inline' | 'collapsible' | 'hidden';

export type ToolInlineAction = 'copyValue' | 'openFile' | 'jumpToResult' | 'none';

export type ToolContentKind =
	| 'code'
	| 'diff'
	| 'markdown'
	| 'fileList'
	| 'todoList'
	| 'text'
	| 'task'
	| 'successMessage';

export interface ToolInputDisplayRule<TInput = ToolPayload> {
	mode: ToolDisplayMode;
	label?: string;
	getLabel?: (input: TInput) => string;
	getValue?: (input: TInput) => string;
	getSecondary?: (input: TInput) => string | undefined;
	getPattern?: (input: TInput) => string | undefined;
	getLanguage?: (input: TInput) => string;
	action?: ToolInlineAction;
	style?: string;
	wrapText?: boolean;
	language?: string;
	colorScheme?: {
		primary?: string;
		secondary?: string;
		background?: string;
		border?: string;
	};
	title?: string | ((input: TInput) => string);
	inlineWhen?: (input: TInput) => boolean;
	defaultOpen?: boolean;
	contentKind?: ToolContentKind;
	getContentProps?: (
		input: TInput,
		helpers?: Record<string, unknown>,
	) => Record<string, unknown>;
	actionButton?: 'file-button' | 'none';
}

export interface ToolResultDisplayRule {
	hidden?: boolean;
	reportsStatus?: boolean;
	hideOnSuccess?: boolean;
	mode?: Extract<ToolDisplayMode, 'inline' | 'collapsible'> | 'special';
	title?: string | ((result: ToolPayload) => string);
	defaultOpen?: boolean;
	contentKind?: ToolContentKind;
	getMessage?: (result: ToolPayload) => string;
	getContentProps?: (result: ToolPayload) => Record<string, unknown>;
}

export interface ToolDisplayRule {
	input: ToolInputDisplayRule;
	result?: ToolResultDisplayRule;
}

export type ToolMessageInput<TMessage extends ToolUseChatMessage> = Partial<
	Omit<TMessage, 'type' | 'toolId' | 'timestamp'>
>;

export type ToolDisplayRuleFor<TType extends ToolUseChatMessage['type']> = {
	input: ToolInputDisplayRule<ToolMessageInput<Extract<ToolUseChatMessage, { type: TType }>>>;
	result?: ToolResultDisplayRule;
};

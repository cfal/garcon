import type { AgentSettingDescriptor } from '$shared/agent-integration';
import type { ResendCandidate } from '$shared/chat-view';
import type { MissingSessionNotice, ComposerAvailabilityNoticePresentation } from '$lib/chat/composer/composer-availability.js';
import type { JsonValue } from '$shared/json';
import type { PermissionMode, ThinkingMode } from '$lib/types/chat';
import type { ModelSelectorChange } from '$lib/components/model-selector/model-selector-types';
import type { RecallPrompt } from '$lib/chat/composer/prompt-recall';
import type { ComposerToolbarSettings } from './composer-toolbar-types';

export interface PromptComposerProps {
	onsubmit: () => void;
	onSteerPreferredSubmit: () => void;
	onModelChange?: (selection: ModelSelectorChange) => void;
	onExecutorChange?: (executorId: string) => void;
	onPermissionModeChange?: (mode: PermissionMode) => void;
	scriptPermission?: ComposerToolbarSettings['scriptPermission'];
	onThinkingModeChange?: (mode: ThinkingMode) => void;
	onAgentSettingChange?: (descriptor: AgentSettingDescriptor, value: JsonValue) => void;
	resendCandidates?: readonly ResendCandidate[];
	recallPrompts?: readonly RecallPrompt[];
	recallIdentity?: string | null;
	onExcludeResendCandidate?: (ordinal: number) => void;
	missingSession?: MissingSessionNotice;
	directAdmissionPending?: boolean;

	pendingAgentSwitchLabel?: string | null;
	onCancelPendingAgentSwitch?: () => void;

	executionSettingsLocked?: boolean;

	inheritsQueuedOwner?: boolean;
	restoringQueuedSettings?: boolean;
	requiresQueuedSubmission?: boolean;
	isVisible?: boolean;
	isPresented?: boolean;
	composerEditorOpenRequestId?: number;
	onChooseProjectFolder?: (chatId: string) => void;
	onAvailabilityNoticeChange?: (notice: ComposerAvailabilityNoticePresentation | null) => void;
}

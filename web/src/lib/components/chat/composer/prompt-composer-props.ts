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
	// Names the owner the next message hands the chat off to while a pick is pending.
	pendingAgentSwitchLabel?: string | null;
	onCancelPendingAgentSwitch?: () => void;
	// Disables owner-specific settings while the picker shows a queued switch target.
	executionSettingsLocked?: boolean;
	// The next message queues on a queued switch's owner, whose availability does not gate sending.
	inheritsQueuedOwner?: boolean;
	requiresQueuedSubmission?: boolean;
	isVisible?: boolean;
	isPresented?: boolean;
	composerEditorOpenRequestId?: number;
	onChooseProjectFolder?: (chatId: string) => void;
	onAvailabilityNoticeChange?: (notice: ComposerAvailabilityNoticePresentation | null) => void;
}

export interface ComposerCapReservation {
	feed: boolean;
	queue: boolean;
	notice: boolean;
}

export interface ComposerCapSlotState {
	hasProjectPath: boolean;
	isProcessing: boolean;
}

export function shouldReserveComposerCapSlot({
	hasProjectPath,
	isProcessing,
}: ComposerCapSlotState): boolean {
	return hasProjectPath || isProcessing;
}

export function composerCapReservation(
	capVisible: boolean,
	queueVisible: boolean,
	noticeVisible: boolean,
): ComposerCapReservation {
	if (!capVisible) return { feed: false, queue: false, notice: false };
	if (noticeVisible) return { feed: false, queue: false, notice: true };
	return { feed: !queueVisible, queue: queueVisible, notice: false };
}

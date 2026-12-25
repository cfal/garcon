import { TRANSCRIPT_ANCHOR_TARGET } from '$shared/transcript-anchor-page';

export const VISIBLE_PAGE_SIZE = 50;

const visibleRows = {
	anchorTarget: null,
	windowVisibleRows: true,
	measureCoverage: false,
	preemptPages: false,
	parkWindows: false,
	restoreLimit: (minimum = 0) => Math.max(0, Math.floor(minimum)),
} as const;

const combined = {
	anchorTarget: TRANSCRIPT_ANCHOR_TARGET,
	windowVisibleRows: false,
	measureCoverage: true,
	preemptPages: true,
	parkWindows: true,
	restoreLimit: () => 0,
} as const;

export type TranscriptPagingPolicy = typeof visibleRows | typeof combined;

export function transcriptPagingPolicy(combineMessages = false): TranscriptPagingPolicy {
	return combineMessages ? combined : visibleRows;
}

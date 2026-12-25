import type { SavedChatSearch } from '$lib/api/settings';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import type { WorkflowSidebarRun } from '$shared/workflow-types';
import type { SidebarSearchResult } from '$lib/sidebar/search/search-result-order.js';
import type {
	ChatSearchIndexStatus,
	ChatSearchResult,
	ChatSearchSort,
	TranscriptSearchStatusV1,
} from '$shared/chat-search';

export const SIDEBAR_SEARCH_DIALOG_CONTENT_CLASS =
	'top-[var(--app-sheet-center-y,50%)] flex h-[var(--app-sheet-height,100dvh)] max-h-[var(--app-sheet-height,100dvh)] w-[var(--app-width,100%)] max-w-none flex-col gap-0 overflow-hidden rounded-none border-0 p-0 sm:w-[var(--app-width,100%)] sm:max-w-none min-[769px]:pointer-fine:top-[50%] min-[769px]:pointer-fine:h-[min(44rem,calc(var(--app-height)-2rem))] min-[769px]:pointer-fine:max-h-[44rem] min-[769px]:pointer-fine:w-[calc(var(--app-width,100%)-2rem)] min-[769px]:pointer-fine:max-w-3xl min-[769px]:pointer-fine:rounded-2xl min-[769px]:pointer-fine:border';

export interface SidebarSearchPanelProps {
	query: string;
	filteredChats: ChatSessionRecord[];
	results?: readonly SidebarSearchResult[];
	workflowRuns?: readonly WorkflowSidebarRun[];
	sidebarOrder?: readonly string[];
	workflowRunsAvailable?: boolean;
	emptyResultsLabel?: string;
	savedSearches: SavedChatSearch[];
	transcriptMatchesByChatId?: Map<string, ChatSearchResult>;
	transcriptSearchEnabled?: boolean;
	transcriptSearchLoading?: boolean;
	transcriptSearchIndexing?: boolean;
	transcriptSearchIndex?: ChatSearchIndexStatus | null;
	transcriptSearchStatus?: TranscriptSearchStatusV1 | null;
	transcriptSearchError?: string | null;
	sort?: ChatSearchSort;
	showTranscriptPagination?: boolean;
	hasMoreTranscriptResults?: boolean;
	loadingMoreTranscriptResults?: boolean;
	transcriptSearchPageError?: string | null;
	transcriptSearchRevalidating?: boolean;
	transcriptSearchRevalidationError?: string | null;
	transcriptSearchLimitReached?: boolean;
	transcriptSearchAnnouncement?: string;
	transcriptSearchAnnouncementVersion?: number;
	resultsResetVersion?: number;
	revalidationVersion?: number;
	currentTime: Date;
	highlightedIndex: number;
	onQueryChange: (query: string) => void;
	onSelectChat: (chatId: string) => void;
	onSelectRun?: (runId: string) => void;
	onApplySavedSearch: (search: SavedChatSearch) => void;
	onCreateSavedSearch: () => void;
	onOpenManager: () => void;
	onHighlightChange: (index: number) => void;
	onRetryTranscriptSearch?: () => void;
	onSortChange?: (sort: ChatSearchSort) => void;
	onLoadMoreTranscriptResults?: () => Promise<void> | void;
	onRetryTranscriptSearchRevalidation?: () => Promise<void> | void;
	onClose: () => void;
	showSavedSearchActions?: boolean;
	reduceMotion?: boolean;
}

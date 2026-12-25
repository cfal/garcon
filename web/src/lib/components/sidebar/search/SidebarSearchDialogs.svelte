<script lang="ts">
	import { hasWorkflowFilter } from '$lib/sidebar/display/sidebar-workflow-rows';
	import { filterWorkflowRunSearchResults } from '$lib/sidebar/search/workflow-run-search.js';
	import { mergeSidebarSearchResults } from '$lib/sidebar/search/search-result-order.js';
	import { onMount, untrack } from 'svelte';
	import type { SearchResultSelection } from '$lib/sidebar/search/search-result-navigation-controller.js';
	import { Button } from '$lib/components/ui/button';
	import * as Dialog from '$lib/components/ui/dialog';
	import {
		getAppShell,
		getChatSessions,
		getLocalSettings,
		getMinuteClock,
		getRemoteSettings,
		getSidebarSearch,
	} from '$lib/context';
	import * as m from '$lib/paraglide/messages.js';
	import {
		EMPTY_TRANSCRIPT_SEARCH_INVALIDATION,
		transcriptSearchInvalidationProjection,
	} from '$lib/sidebar/search/transcript-search-invalidation.js';
	import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
	import type { SavedChatSearch } from '$lib/api/settings';
	import type { ChatSearchSort } from '$shared/chat-search';
	import SavedSearchEditorDialog from './SavedSearchEditorDialog.svelte';
	import SavedSearchManagerDialog from './SavedSearchManagerDialog.svelte';
	import SidebarSearchDialog from './SidebarSearchDialog.svelte';

	interface SidebarSearchDialogsProps {
		chats: ChatSessionRecord[];
		onSelectResult: (selection: SearchResultSelection) => void;
		onSelectRun: (runId: string) => void;
	}

	let { chats, onSelectResult, onSelectRun }: SidebarSearchDialogsProps = $props();
	const appShell = getAppShell();
	const chatSessions = getChatSessions();
	const localSettings = getLocalSettings();
	const minuteClock = getMinuteClock();
	const remoteSettings = getRemoteSettings();
	const sidebarSearch = getSidebarSearch();
	let deleteButtonRef = $state<HTMLButtonElement | null>(null);
	let transcriptSearchRetryVersion = $state(0);
	let currentTime = $derived(minuteClock.currentTime);
	let transcriptSearchTarget = $derived(
		sidebarSearch.searchDialogOpen ? sidebarSearch.draftQuery : sidebarSearch.activeQuery,
	);
	const dialogWorkflowFilter = $derived(hasWorkflowFilter(sidebarSearch.draftQuery));
	const transcriptWorkflowFilter = $derived(
		sidebarSearch.searchDialogOpen
			? dialogWorkflowFilter
			: hasWorkflowFilter(sidebarSearch.activeQuery),
	);
	const matchingWorkflowRuns = $derived(
		filterWorkflowRunSearchResults(chatSessions.workflowRuns, sidebarSearch.draftQuery),
	);
	const searchResults = $derived(
		mergeSidebarSearchResults(
			dialogWorkflowFilter ? [] : sidebarSearch.dialogDisplayChats,
			matchingWorkflowRuns,
			chatSessions.sidebarOrder,
			localSettings.sidebarSearchResultSort,
		),
	);
	let transcriptSearchEnabled = $derived(
		!transcriptWorkflowFilter &&
			remoteSettings.snapshot?.features?.transcriptSearch.enabled === true,
	);
	let transcriptSearchInvalidation = $derived.by(() => {
		if (!transcriptSearchEnabled) return EMPTY_TRANSCRIPT_SEARCH_INVALIDATION;
		return transcriptSearchInvalidationProjection(
			chats,
			transcriptSearchTarget,
			localSettings.sidebarSearchResultSort,
		);
	});
	let transcriptSearchHasTerms = $derived(transcriptSearchInvalidation.hasTranscriptTerms);
	let transcriptSearchCandidateSet = $derived(transcriptSearchInvalidation.candidateSignature);
	let transcriptSearchContentRevision = $derived(transcriptSearchInvalidation.contentSignature);
	let transcriptSearchTimeOrder = $derived(transcriptSearchInvalidation.timeOrderSignature);

	$effect(() => {
		if (!sidebarSearch.searchDialogOpen) return;
		const results = searchResults;
		untrack(() => sidebarSearch.syncDialogHighlight(results));
	});

	$effect(() => {
		const query = transcriptSearchTarget;
		const enabled = transcriptSearchEnabled;
		const candidateSignature = transcriptSearchCandidateSet;
		localSettings.sidebarSearchResultSort;
		transcriptSearchRetryVersion;
		untrack(() =>
			sidebarSearch.transcript.updateTranscriptSearchCandidateSignature(candidateSignature),
		);
		if (!enabled || !transcriptSearchHasTerms) {
			untrack(() => sidebarSearch.transcript.clearTranscriptSearch());
			return;
		}

		const controller = new AbortController();
		const timeoutId = setTimeout(() => {
			void sidebarSearch.transcript.refreshTranscriptSearch(query, { signal: controller.signal });
		}, 150);

		return () => {
			clearTimeout(timeoutId);
			controller.abort();
		};
	});

	$effect(() => {
		const query = transcriptSearchTarget;
		transcriptSearchContentRevision;
		transcriptSearchTimeOrder;
		if (query !== untrack(() => sidebarSearch.transcript.transcriptSearchQuery)) return;
		untrack(() => sidebarSearch.transcript.scheduleTranscriptSearchRevalidation());
	});

	function handleSearchSelectChat(chatId: string): void {
		const target = sidebarSearch.transcript.transcriptResultTarget(chatId);
		sidebarSearch.confirmSearchDialog();
		onSelectResult({ chatId, target });
	}

	function handleSearchSelectRun(runId: string): void {
		sidebarSearch.confirmSearchDialog();
		onSelectRun(runId);
	}

	function handleApplySavedSearch(search: SavedChatSearch): void {
		sidebarSearch.updateDraftQuery(search.query);
	}

	function handleSetSearchResultSort(sort: ChatSearchSort): void {
		if (sort === localSettings.sidebarSearchResultSort) return;
		localSettings.set('sidebarSearchResultSort', sort);
		sidebarSearch.resetTranscriptSearchForSortChange();
	}

	onMount(() => {
		const unbindResults = sidebarSearch.bindDialogResults(() => searchResults);
		const unbindRequest = appShell.onSidebarSearchRequested(() => {
			sidebarSearch.toggleSearchDialog();
		});
		return () => {
			unbindRequest();
			unbindResults();
		};
	});
</script>

{#if sidebarSearch.searchDialogOpen}
	<SidebarSearchDialog
		open={sidebarSearch.searchDialogOpen}
		query={sidebarSearch.draftQuery}
		filteredChats={dialogWorkflowFilter ? [] : sidebarSearch.dialogDisplayChats}
		results={searchResults}
		workflowRunsAvailable={chatSessions.workflowRunsAvailable}
		emptyResultsLabel={m.sidebar_workflow_filter_no_matches()}
		savedSearches={sidebarSearch.searchDialogSavedSearches}
		transcriptMatchesByChatId={sidebarSearch.transcript.transcriptSearchResultsByChatId}
		{transcriptSearchEnabled}
		transcriptSearchLoading={sidebarSearch.transcript.transcriptSearchLoading}
		transcriptSearchIndexing={sidebarSearch.transcript.transcriptSearchIndexing}
		transcriptSearchIndex={sidebarSearch.transcript.transcriptSearchIndex}
		transcriptSearchStatus={sidebarSearch.transcript.transcriptSearchStatus}
		transcriptSearchError={sidebarSearch.transcript.transcriptSearchError}
		sort={localSettings.sidebarSearchResultSort}
		showTranscriptPagination={sidebarSearch.transcript.transcriptSearchPage !== null}
		hasMoreTranscriptResults={sidebarSearch.transcript.transcriptSearchPage?.hasMore === true &&
			!sidebarSearch.transcript.transcriptSearchLimitReached}
		loadingMoreTranscriptResults={sidebarSearch.transcript.transcriptSearchLoadingMore}
		transcriptSearchPageError={sidebarSearch.transcript.transcriptSearchPageError}
		transcriptSearchRevalidating={sidebarSearch.transcript.transcriptSearchRevalidating}
		transcriptSearchRevalidationError={sidebarSearch.transcript.transcriptSearchRevalidationError}
		transcriptSearchLimitReached={sidebarSearch.transcript.transcriptSearchLimitReached}
		transcriptSearchAnnouncement={sidebarSearch.transcript.transcriptSearchAnnouncement}
		transcriptSearchAnnouncementVersion={sidebarSearch.transcript
			.transcriptSearchAnnouncementVersion}
		resultsResetVersion={sidebarSearch.transcript.transcriptSearchResultsResetVersion}
		revalidationVersion={sidebarSearch.transcript.transcriptSearchRevalidationVersion}
		{currentTime}
		highlightedIndex={sidebarSearch.highlightedResultIndex}
		onQueryChange={(query) => sidebarSearch.updateDraftQuery(query)}
		onSelectChat={handleSearchSelectChat}
		onSelectRun={handleSearchSelectRun}
		onApplySavedSearch={handleApplySavedSearch}
		onOpenManager={() => sidebarSearch.openManagerFromSearchDialog()}
		onCreateSavedSearch={() => sidebarSearch.openEditorForCreateFromSearchDialog()}
		onHighlightChange={(index) => {
			sidebarSearch.highlightedResultIndex = index;
		}}
		onRetryTranscriptSearch={() => {
			transcriptSearchRetryVersion += 1;
		}}
		onSortChange={handleSetSearchResultSort}
		onLoadMoreTranscriptResults={() => sidebarSearch.transcript.loadMoreTranscriptResults()}
		onRetryTranscriptSearchRevalidation={() =>
			sidebarSearch.transcript.retryTranscriptSearchRevalidation()}
		reduceMotion={localSettings.reduceMotion}
		onClose={() => sidebarSearch.closeSearchDialog()}
	/>
{/if}

{#if sidebarSearch.managerOpen}
	<SavedSearchManagerDialog
		open={sidebarSearch.managerOpen}
		searches={sidebarSearch.savedSearches}
		onClose={() => sidebarSearch.closeManager()}
		onAdd={() => sidebarSearch.openEditorForCreate()}
		onEdit={(search) => sidebarSearch.openEditorForEdit(search)}
		onDelete={(id) => sidebarSearch.requestDelete(id)}
		onReorder={(oldOrder, newOrder) => {
			void sidebarSearch.reorder(oldOrder, newOrder);
		}}
	/>
{/if}

{#if sidebarSearch.editorState}
	<SavedSearchEditorDialog
		editorState={sidebarSearch.editorState}
		onClose={() => sidebarSearch.closeEditor()}
		onSave={(data, searchId) => sidebarSearch.saveEditor(data, searchId)}
	/>
{/if}

{#if sidebarSearch.deleteConfirmation}
	<Dialog.Root
		open={sidebarSearch.deleteConfirmation !== null}
		onOpenChange={(open) => {
			if (!open) sidebarSearch.clearDeleteConfirmation();
		}}
	>
		<Dialog.Content
			onOpenAutoFocus={(event) => {
				event.preventDefault();
				deleteButtonRef?.focus();
			}}
		>
			<Dialog.Header>
				<Dialog.Title>{m.sidebar_saved_searches_confirm_delete()}</Dialog.Title>
				<Dialog.Description>
					{m.sidebar_saved_searches_confirm_delete_description()}
				</Dialog.Description>
			</Dialog.Header>
			<Dialog.Footer>
				<Button variant="outline" onclick={() => sidebarSearch.clearDeleteConfirmation()}>
					{m.sidebar_actions_cancel()}
				</Button>
				<Button
					variant="destructive"
					onclick={() => {
						void sidebarSearch.confirmDelete();
					}}
					bind:ref={deleteButtonRef}
				>
					{m.sidebar_actions_delete()}
				</Button>
			</Dialog.Footer>
		</Dialog.Content>
	</Dialog.Root>
{/if}

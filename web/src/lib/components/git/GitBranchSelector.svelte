<script lang="ts">
	import type { Snippet } from 'svelte';
	import ChevronDown from '@lucide/svelte/icons/chevron-down';
	import GitBranch from '@lucide/svelte/icons/git-branch';
	import LoaderCircle from '@lucide/svelte/icons/loader-circle';
	import Plus from '@lucide/svelte/icons/plus';
	import Search from '@lucide/svelte/icons/search';
	import * as Popover from '$lib/components/ui/popover';
	import * as Dialog from '$lib/components/ui/dialog/index.js';
	import type {
		GitRefKind,
		GitRefOption,
		GitRefSort,
		GitRefSortKey,
		GitRemoteStatus,
	} from '$lib/api/git';
	import * as m from '$lib/paraglide/messages.js';
	import { cn } from '$lib/utils/cn';
	import GitBranchRefList from './GitBranchRefList.svelte';

	type DropdownSide = 'top' | 'bottom';
	type DropdownAlign = 'start' | 'end';

	interface Props {
		refreshIcon?: Snippet<[string]>;
		currentBranch: string;
		refs: GitRefOption[];
		sort: GitRefSort;
		remoteStatus?: GitRemoteStatus | null;
		isOpen: boolean;
		isLoading?: boolean;
		disabled?: boolean;
		isMobile?: boolean;
		side?: DropdownSide;
		align?: DropdownAlign;
		showCreateBranch?: boolean;
		folded?: boolean;
		overflowAnchor?: HTMLElement | null;
		triggerClass?: string;
		iconClass?: string;
		labelClass?: string;
		chevronClass?: string;
		menuClass?: string;
		onToggle: () => void;
		onClose: () => void;
		onCreateBranch?: () => void;
		onSwitchBranch: (branch: string, refKind?: GitRefKind) => void | Promise<void>;
		onSearchRefs?: (query: string) => void | Promise<void>;
		onSortRefs: (key: GitRefSortKey, query: string) => void | Promise<void>;
		onSwitchDialogClose?: () => void;
	}

	let {
		currentBranch,
		refreshIcon,
		refs,
		sort,
		remoteStatus = null,
		isOpen,
		isLoading = false,
		disabled = false,
		isMobile = false,
		side = 'bottom',
		align = 'start',
		showCreateBranch = true,
		folded = false,
		overflowAnchor,
		triggerClass,
		iconClass,
		labelClass,
		chevronClass,
		menuClass,
		onToggle,
		onClose,
		onCreateBranch,
		onSwitchBranch,
		onSearchRefs,
		onSortRefs,
		onSwitchDialogClose,
	}: Props = $props();

	let searchInput = $state<HTMLInputElement | null>(null);
	let triggerRef = $state<HTMLElement | null>(null);
	let searchQuery = $state('');
	let searchRequestTimeout: ReturnType<typeof setTimeout> | null = null;
	let pendingSwitchRef = $state<GitRefOption | null>(null);
	let isSwitchingBranch = $state(false);
	const isSwitchDialogOpen = $derived(pendingSwitchRef !== null);
	let wasOpen = false;
	let selectedCurrentRef = false;

	const listboxId = $props.id();
	const currentBranchLabel = $derived(currentBranch || remoteStatus?.branch || 'Branch');
	const resolvedTriggerClass = $derived(
		cn(
			'min-w-0 flex items-center hover:bg-accent rounded-lg transition-colors duration-150',
			isMobile ? 'gap-1.5 px-2 py-1' : 'gap-1.5 px-3 py-1.5',
			triggerClass,
		),
	);
	const resolvedIconClass = $derived(cn('text-muted-foreground w-4 h-4', iconClass));
	const resolvedLabelClass = $derived(
		cn(
			'text-sm font-medium truncate sm:max-w-64',
			isMobile ? 'max-w-[6rem]' : 'max-w-[140px]',
			labelClass,
		),
	);
	const resolvedChevronClass = $derived(
		cn(
			'w-3.5 h-3.5 text-muted-foreground transition-transform',
			isOpen ? 'rotate-180' : '',
			chevronClass,
		),
	);
	const resolvedMenuClass = $derived(
		cn(
			'w-[min(36rem,calc(var(--app-width,100vw)-1rem))] max-h-[min(28rem,var(--bits-popover-content-available-height))] overflow-hidden rounded-lg border-border p-0 shadow-lg',
			menuClass,
		),
	);
	const switchBranchTitle = $derived(
		pendingSwitchRef
			? `${pendingSwitchRef.kind === 'local-branch' ? m.git_branch_switch_title_before() : m.git_ref_checkout_title_before()}${pendingSwitchRef.name}${m.git_branch_switch_title_after()}`
			: '',
	);
	const confirmSwitchLabel = $derived(
		pendingSwitchRef?.kind === 'local-branch'
			? m.git_branch_switch_confirm()
			: m.git_ref_checkout_confirm(),
	);
	const switchingLabel = $derived(
		pendingSwitchRef?.kind === 'local-branch'
			? m.git_branch_switch_switching()
			: m.git_ref_checkout_checking_out(),
	);

	$effect(() => {
		const opening = isOpen && !wasOpen;
		wasOpen = isOpen;
		if (opening) {
			selectedCurrentRef = false;
			if (!isMobile) queueMicrotask(() => searchInput?.focus());
			return;
		}
		if (isOpen) return;
		if (searchRequestTimeout) {
			clearTimeout(searchRequestTimeout);
			searchRequestTimeout = null;
		}
		searchQuery = '';
	});

	$effect(() => {
		return () => {
			if (searchRequestTimeout) clearTimeout(searchRequestTimeout);
		};
	});

	function handleOpenChange(open: boolean): void {
		if (open === isOpen) return;
		if (open) onToggle();
		else onClose();
	}

	function handleMenuKeydown(event: KeyboardEvent): void {
		if (event.key !== 'Escape') return;
		event.preventDefault();
		onClose();
	}

	function scheduleRefSearch(query: string): void {
		if (!onSearchRefs) return;
		if (searchRequestTimeout) clearTimeout(searchRequestTimeout);
		searchRequestTimeout = setTimeout(() => {
			searchRequestTimeout = null;
			void onSearchRefs(query.trim());
		}, 150);
	}

	function sortRefs(key: GitRefSortKey): void {
		if (searchRequestTimeout) {
			clearTimeout(searchRequestTimeout);
			searchRequestTimeout = null;
		}
		void onSortRefs(key, searchQuery.trim());
	}

	function isCurrentRef(ref: GitRefOption): boolean {
		return (
			ref.isCurrent === true || ref.name === currentBranchLabel || ref.ref === currentBranchLabel
		);
	}

	function requestSwitchRef(ref: GitRefOption): void {
		selectedCurrentRef = isCurrentRef(ref);
		onClose();
		if (!selectedCurrentRef) pendingSwitchRef = ref;
	}

	function focusTarget() {
		return overflowAnchor ?? triggerRef;
	}

	function handlePickerCloseAutoFocus(event: Event) {
		if (!selectedCurrentRef) return;
		event.preventDefault();
		focusTarget()?.focus({ preventScroll: true });
	}

	async function confirmSwitchBranch(): Promise<void> {
		const ref = pendingSwitchRef;
		if (!ref || isSwitchingBranch) return;

		isSwitchingBranch = true;
		try {
			await onSwitchBranch(ref.ref, ref.kind);
		} finally {
			isSwitchingBranch = false;
			pendingSwitchRef = null;
		}
	}

	function cancelSwitchBranch(): void {
		if (isSwitchingBranch) return;
		pendingSwitchRef = null;
	}

	function handleSwitchDialogCloseAutoFocus(event: Event): void {
		event.preventDefault();
		if (onSwitchDialogClose) {
			onSwitchDialogClose();
			return;
		}
		focusTarget()?.focus();
	}
</script>

{#snippet branchSearchBox()}
	<div class="relative">
		<Search class="absolute left-2 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-muted-foreground" />
		<input
			bind:this={searchInput}
			type="text"
			value={searchQuery}
			oninput={(event) => {
				searchQuery = event.currentTarget.value;
				scheduleRefSearch(searchQuery);
			}}
			placeholder={m.git_branch_selector_find_ref()}
			class={cn(
				'w-full rounded border border-border bg-background py-1.5 pl-7 pr-2 text-base text-foreground placeholder:text-muted-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-interactive-accent',
				isMobile ? 'leading-6' : 'sm:pointer-fine:text-xs',
			)}
			aria-label={m.git_branch_selector_find_ref_label()}
			role="combobox"
			aria-controls={listboxId}
			aria-expanded="true"
			aria-autocomplete="list"
		/>
	</div>
{/snippet}

{#snippet createBranchAction()}
	<div class="border-t border-border py-1">
		<button
			type="button"
			onclick={() => {
				onCreateBranch?.();
				onClose();
			}}
			class="w-full text-left px-4 py-2 text-sm hover:bg-accent flex items-center space-x-2"
		>
			<Plus class="w-3.5 h-3.5" />
			<span>{m.git_header_create_branch()}</span>
		</button>
	</div>
{/snippet}

<Popover.Root open={isOpen} onOpenChange={handleOpenChange}>
	<Popover.Trigger
		bind:ref={triggerRef}
		hidden={folded}
		data-composer-control="branch"
		aria-busy={refreshIcon ? true : undefined}
		type="button"
		aria-haspopup="listbox"
		aria-expanded={isOpen}
		aria-label={m.git_branch_selector_trigger_label({ branch: currentBranchLabel })}
		{disabled}
		class={resolvedTriggerClass}
		title={currentBranchLabel}
	>
		{#if refreshIcon}
			{@render refreshIcon(resolvedIconClass)}
		{:else}
			<GitBranch class={resolvedIconClass} />
		{/if}
		<span class={resolvedLabelClass}>{currentBranchLabel}</span>
		{#if remoteStatus?.hasRemote}
			<div class="flex items-center gap-0.5 text-xs">
				{#if (remoteStatus.ahead ?? 0) > 0}
					<span class="text-status-success-foreground">↑{remoteStatus.ahead}</span>
				{/if}
				{#if (remoteStatus.behind ?? 0) > 0}
					<span class="text-interactive-accent">↓{remoteStatus.behind}</span>
				{/if}
				{#if remoteStatus.isUpToDate}
					<span class="text-muted-foreground">✓</span>
				{/if}
			</div>
		{/if}
		<ChevronDown class={resolvedChevronClass} />
	</Popover.Trigger>

	<Popover.Content
		customAnchor={overflowAnchor ?? undefined}
		getFocusReturnTarget={focusTarget}
		onCloseAutoFocus={handlePickerCloseAutoFocus}
		class={resolvedMenuClass}
		{align}
		{side}
		sideOffset={4}
		collisionPadding={8}
		sticky="always"
		onkeydown={handleMenuKeydown}
		role="dialog"
		aria-label={m.git_branch_selector_checkout_refs()}
		tabindex={-1}
	>
		<div class="flex max-h-[inherit] min-h-0 flex-col overflow-hidden">
			<div class="shrink-0 border-b border-border px-3 py-2">
				<div class="{isMobile ? '' : 'mb-2'} text-xs font-medium text-foreground">
					{m.git_branch_selector_checkout_refs()}
				</div>
				{#if !isMobile}{@render branchSearchBox()}{/if}
			</div>
			<GitBranchRefList
				{listboxId}
				{refs}
				currentRef={currentBranchLabel}
				query={searchQuery}
				{sort}
				{isOpen}
				{isLoading}
				onSelect={requestSwitchRef}
				onSort={sortRefs}
			/>
			{#if showCreateBranch && onCreateBranch}
				{@render createBranchAction()}
			{/if}
			{#if isMobile}
				<div class="border-t border-border px-3 py-2">
					{@render branchSearchBox()}
				</div>
			{/if}
		</div>
	</Popover.Content>
</Popover.Root>

<Dialog.Root
	open={isSwitchDialogOpen}
	onOpenChange={(open) => {
		if (!open) cancelSwitchBranch();
	}}
>
	<Dialog.Content
		class="w-[calc(var(--app-width,100%)-2rem)] sm:max-w-2xl"
		showCloseButton={!isSwitchingBranch}
		onCloseAutoFocus={handleSwitchDialogCloseAutoFocus}
	>
		{#if pendingSwitchRef}
			<Dialog.Header class="min-w-0 max-w-full">
				<div class="flex min-w-0 max-w-full items-center">
					<div class="mr-3 shrink-0 rounded-full bg-diff-modified p-2">
						<GitBranch class="h-5 w-5 text-diff-modified-foreground" />
					</div>
					<Dialog.Title
						aria-label={switchBranchTitle}
						class="flex min-w-0 max-w-full flex-1 items-baseline overflow-hidden text-left whitespace-nowrap"
					>
						<span aria-hidden="true" class="shrink-0"
							>{pendingSwitchRef.kind === 'local-branch'
								? m.git_branch_switch_title_before()
								: m.git_ref_checkout_title_before()}</span
						>
						<span aria-hidden="true" class="flex min-w-0 flex-1 items-baseline">
							<span class="min-w-0 flex-1 truncate" title={pendingSwitchRef.name}>
								{pendingSwitchRef.name}
							</span>
							<span class="shrink-0">{m.git_branch_switch_title_after()}</span>
						</span>
					</Dialog.Title>
				</div>
				<Dialog.Description class="text-left">
					{m.git_branch_switch_description()}
				</Dialog.Description>
			</Dialog.Header>

			<Dialog.Footer>
				<button
					type="button"
					onclick={cancelSwitchBranch}
					disabled={isSwitchingBranch}
					class="rounded-md px-4 py-2 text-sm text-muted-foreground hover:bg-accent disabled:cursor-not-allowed disabled:opacity-50"
				>
					{m.git_confirm_cancel()}
				</button>
				<button
					type="button"
					onclick={confirmSwitchBranch}
					disabled={isSwitchingBranch}
					class="flex items-center gap-2 rounded-md bg-git-action-commit px-4 py-2 text-sm text-git-action-foreground hover:bg-git-action-commit-hover disabled:cursor-not-allowed disabled:opacity-70"
				>
					{#if isSwitchingBranch}
						<LoaderCircle class="h-4 w-4 animate-spin" />
						<span>{switchingLabel}</span>
					{:else}
						<GitBranch class="h-4 w-4" />
						<span>{confirmSwitchLabel}</span>
					{/if}
				</button>
			</Dialog.Footer>
		{/if}
	</Dialog.Content>
</Dialog.Root>

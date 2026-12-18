<script lang="ts">
	import * as Dialog from '$lib/components/ui/dialog/index.js';
	import * as Tabs from '$lib/components/ui/tabs';
	import * as m from '$lib/paraglide/messages.js';
	import { tick, untrack } from 'svelte';
	import { Input } from '$lib/components/ui/input';
	import { Button } from '$lib/components/ui/button';
	import {
		searchSettings,
		settingsSearchEntries,
		type SettingsSearchEntry,
	} from './settings-search';
	import { getAppShell, getLocalSettings, getRemoteSettings, getExecutors } from '$lib/context';
	import { isServerSettingsTab, type PermissionSettingsTarget } from '$lib/stores/app-shell.svelte';
	import Network from '@lucide/svelte/icons/network';
	import KeyRound from '@lucide/svelte/icons/key-round';
	import LockKeyhole from '@lucide/svelte/icons/lock-keyhole';
	import AuthenticationSection from './AuthenticationSection.svelte';
	import Bot from '@lucide/svelte/icons/bot';
	import Bell from '@lucide/svelte/icons/bell';
	import GitPullRequest from '@lucide/svelte/icons/git-pull-request';
	import SlidersHorizontal from '@lucide/svelte/icons/sliders-horizontal';
	import Sparkles from '@lucide/svelte/icons/sparkles';
	import Palette from '@lucide/svelte/icons/palette';
	import Keyboard from '@lucide/svelte/icons/keyboard';
	import ApiProvidersSection from './ApiProvidersSection.svelte';
	import AutomationSettingsSection from './AutomationSettingsSection.svelte';
	import ExecutorAgentSettings from './ExecutorAgentSettings.svelte';
	import SettingsExecutorSections from './SettingsExecutorSections.svelte';
	import GeneralSettingsSection from './GeneralSettingsSection.svelte';
	import GitHubCliSettingsCard from './GitHubCliSettingsCard.svelte';
	import GitHubRepositoriesSettingsSection from './GitHubRepositoriesSettingsSection.svelte';
	import NotificationsSettingsSection from './NotificationsSettingsSection.svelte';
	import ExecutorsSection from '../executors/ExecutorsSection.svelte';
	import SidebarDisplayDialog from '../sidebar/SidebarDisplayDialog.svelte';
	import type { SidebarDisplaySection } from '$lib/sidebar/display/sidebar-display-options';
	import AppearanceSettingsSection from './AppearanceSettingsSection.svelte';
	import BehaviorSettingsSection from './BehaviorSettingsSection.svelte';
	import MousePointer from '@lucide/svelte/icons/mouse-pointer';
	import KeyboardShortcutsSection from './KeyboardShortcutsSection.svelte';
	import Globe from '@lucide/svelte/icons/globe';
	import ShieldCheck from '@lucide/svelte/icons/shield-check';
	import BrowserPolicySettingsSection from './BrowserPolicySettingsSection.svelte';
	import PermissionsSettingsSection from './PermissionsSettingsSection.svelte';

	const appShell = getAppShell();
	const remoteSettings = getRemoteSettings();
	const executors = getExecutors();
	let searchQuery = $state('');
	let sidebarSection = $state<SidebarDisplaySection>();
	const searchEntries = $derived(
		settingsSearchEntries({ isMobile: appShell.isMobile, executors: executors.executors }),
	);
	const searchResults = $derived(searchSettings(searchEntries, searchQuery));
	let scrollContainer = $state<HTMLDivElement | null>(null);
	const tabGroups = $derived([
		{
			id: 'app',
			label: m.settings_group_app(),
			tabs: [
				{ value: 'appearance', label: m.settings_tab_appearance(), icon: Palette },
				{ value: 'behavior', label: m.settings_tab_behavior(), icon: MousePointer },
				{ value: 'shortcuts', label: m.settings_tab_shortcuts(), icon: Keyboard },
			],
		},
		{
			id: 'server',
			label: m.settings_group_server(),
			tabs: [
				{ value: 'providers', label: m.settings_tab_providers(), icon: KeyRound },
				{ value: 'other-agents', label: m.settings_tab_other_agents(), icon: Bot },
				{ value: 'authentication', label: m.settings_tab_authentication(), icon: LockKeyhole },
				{ value: 'general', label: m.settings_tab_general(), icon: SlidersHorizontal },
				{ value: 'automation', label: m.settings_tab_automation(), icon: Sparkles },
				{ value: 'notifications', label: m.settings_tab_notifications(), icon: Bell },
				{ value: 'github', label: m.settings_tab_github(), icon: GitPullRequest },
				{ value: 'executors', label: m.settings_tab_executors(), icon: Network },
				{ value: 'permissions', label: m.settings_permissions_nav_tab(), icon: ShieldCheck },
				{ value: 'browser', label: m.settings_tab_browser(), icon: Globe },
			],
		},
	]);

	let serverDataRefreshed = false;
	$effect(() => {
		if (!appShell.showSettings) {
			serverDataRefreshed = false;
			return;
		}
		if (serverDataRefreshed) return;
		if (!isServerSettingsTab(appShell.settingsTab)) return;
		serverDataRefreshed = true;
		untrack(() => {
			void remoteSettings.refreshInBackground();
			void executors.refresh();
		});
	});

	let discardCancelButton = $state<HTMLButtonElement | null>(null);

	const localSettings = getLocalSettings();
	let snippetTriggerDraft = $state(localSettings.snippetTrigger);
	let snippetTriggerError = $state<string | null>(null);

	$effect(() => {
		const stored = localSettings.snippetTrigger;
		untrack(() => {
			if (stored !== snippetTriggerDraft && snippetTriggerError === null) {
				snippetTriggerDraft = stored;
			}
		});
	});

	let navigationToken = 0;

	function searchResultKey(result: SettingsSearchEntry): string {
		const target = result.permissionTarget;
		return `${result.tab}:${result.label}:${target?.section ?? ''}:${target?.executorId ?? ''}:${target?.ruleKey ?? ''}`;
	}

	function navigateToTab(
		value: string,
		target?: PermissionSettingsTarget,
	): {
		token: number;
		hasFocusTarget: boolean;
	} {
		searchQuery = '';
		const token = ++navigationToken;
		if (target) appShell.openSettings(value, target);
		else appShell.setSettingsTab(value);
		const hasFocusTarget = untrack(
			() => appShell.settingsTab === 'permissions' && appShell.permissionTarget !== null,
		);
		if (!hasFocusTarget) {
			requestAnimationFrame(() => {
				if (token !== navigationToken) return;
				scrollContainer?.scrollTo({ top: 0 });
			});
		}
		return { token, hasFocusTarget };
	}

	async function performOpenSearchResult(result: SettingsSearchEntry): Promise<void> {
		const { token, hasFocusTarget } = navigateToTab(result.tab, result.permissionTarget);
		if (hasFocusTarget) return;
		await tick();
		if (token !== navigationToken) return;
		scrollContainer
			?.closest('[role="dialog"]')
			?.querySelector<HTMLElement>(`[data-settings-tab="${result.tab}"]`)
			?.focus();
	}

	function openSearchResult(result: SettingsSearchEntry): void {
		if (result.sidebar) {
			sidebarSection = result.sidebar;
			return;
		}
		if (result.tab === 'permissions' && appShell.settingsTab === 'permissions') {
			void performOpenSearchResult(result);
			return;
		}
		appShell.requestSettingsExit(() => {
			void performOpenSearchResult(result);
		});
	}

	function handleTabChange(value: string): void {
		if (value === appShell.settingsTab) return;
		appShell.requestSettingsExit(() => {
			navigateToTab(value);
		});
	}
</script>

<Dialog.Root open={appShell.showSettings} requestClose={() => appShell.closeSettings()}>
	<Dialog.Content
		preventBodyPointerEvents={false}
		class="safe-viewport-dialog h-[85dvh] max-h-[50rem] max-w-[calc(100%-1rem)] sm:max-w-5xl flex flex-col gap-0 p-0 overflow-hidden"
		showCloseButton={true}
	>
		<Dialog.Header class="px-6 py-3 border-b border-border">
			<Dialog.Title class="text-lg font-semibold">{m.settings_title()}</Dialog.Title>
			<Dialog.Description class="sr-only">{m.settings_title()}</Dialog.Description>
			<Input
				type="search"
				class="mt-2"
				bind:value={searchQuery}
				aria-label={m.settings_search_label()}
				placeholder={m.settings_search_placeholder()}
			/>
		</Dialog.Header>

		<Tabs.Root
			bind:value={() => appShell.settingsTab, (value) => handleTabChange(value)}
			orientation="vertical"
			class="min-h-0 flex-1 flex-row gap-0"
		>
			<Tabs.List
				aria-label={m.settings_title()}
				class="h-full w-14 shrink-0 flex-col items-stretch justify-start gap-1 overflow-y-auto rounded-none border-r border-border bg-muted/30 p-1.5 sm:w-[calc(12rem*max(1,var(--interface-font-scale,1)))] sm:p-3"
			>
				{#each tabGroups as group, index (group.id)}
					{#if index > 0}
						<div aria-hidden="true" class="mx-1 my-1 border-t border-border sm:hidden"></div>
					{/if}
					<div
						id="settings-tab-group-{group.id}"
						aria-hidden="true"
						class="hidden px-2 pb-1 text-xs font-medium text-muted-foreground sm:block {index > 0
							? 'pt-3'
							: ''}"
					>
						{group.label}
					</div>
					{#each group.tabs as tab (tab.value)}
						<Tabs.Trigger
							value={tab.value}
							data-settings-tab={tab.value}
							aria-label={tab.label}
							aria-describedby="settings-tab-group-{group.id}"
							title={tab.label}
							class="h-auto min-h-10 flex-none px-2 py-2 sm:justify-start sm:gap-2 sm:whitespace-normal sm:text-left"
						>
							<tab.icon class="size-4" />
							<span class="hidden min-w-0 break-words sm:inline">{tab.label}</span>
						</Tabs.Trigger>
					{/each}
				{/each}
			</Tabs.List>

			<div class="min-w-0 flex-1 min-h-0 overflow-y-auto p-3 sm:p-6" bind:this={scrollContainer}>
				{#if searchQuery.trim()}
					<div class="space-y-2" aria-label={m.settings_search_results()}>
						<p role="status" class="text-sm text-muted-foreground">
							{searchResults.length
								? m.settings_search_result_count({ count: searchResults.length })
								: m.settings_search_empty()}
						</p>
						{#each searchResults as result (searchResultKey(result))}
							<Button
								variant="ghost"
								class="h-auto w-full justify-start whitespace-normal text-left"
								onclick={() => openSearchResult(result)}
							>
								<span
									><span class="block">{result.label}</span><span
										class="block text-xs text-muted-foreground">{result.section}</span
									></span
								>
							</Button>
						{/each}
					</div>
				{/if}
				<div hidden={Boolean(searchQuery.trim())}>
					<Tabs.Content value="authentication" class="mt-0">
						{#if appShell.settingsTab === 'authentication'}<AuthenticationSection />{/if}
					</Tabs.Content>
					<Tabs.Content value="appearance" class="mt-0 space-y-6">
						{#if appShell.settingsTab === 'appearance'}
							<p class="text-sm text-muted-foreground">{m.settings_scope_local_description()}</p>
							<AppearanceSettingsSection onConfigureSidebar={() => (sidebarSection = 'overview')} />
						{/if}
					</Tabs.Content>

					<Tabs.Content value="behavior" class="mt-0 space-y-6">
						{#if appShell.settingsTab === 'behavior'}
							<p class="text-sm text-muted-foreground">{m.settings_scope_local_description()}</p>
							<BehaviorSettingsSection bind:snippetTriggerDraft bind:snippetTriggerError />
						{/if}
					</Tabs.Content>

					<Tabs.Content value="shortcuts" class="mt-0 space-y-6">
						{#if appShell.settingsTab === 'shortcuts'}
							<KeyboardShortcutsSection />
						{/if}
					</Tabs.Content>

					<Tabs.Content value="providers" class="mt-0 space-y-6">
						{#if appShell.settingsTab === 'providers'}
							<ApiProvidersSection />
						{/if}
					</Tabs.Content>

					<Tabs.Content value="other-agents" class="mt-0 space-y-6">
						{#if appShell.settingsTab === 'other-agents'}
							<p class="text-sm text-muted-foreground">{m.settings_other_agents_description()}</p>
							<SettingsExecutorSections>
								{#snippet children(executorId)}<ExecutorAgentSettings
										{executorId}
										section="other-agents"
									/>{/snippet}
							</SettingsExecutorSections>
						{/if}
					</Tabs.Content>

					<Tabs.Content value="general" class="mt-0 space-y-6">
						{#if appShell.settingsTab === 'general'}
							<GeneralSettingsSection />
						{/if}
					</Tabs.Content>

					<Tabs.Content value="automation" class="mt-0 space-y-6">
						{#if appShell.settingsTab === 'automation'}
							<AutomationSettingsSection />
						{/if}
					</Tabs.Content>

					<Tabs.Content value="notifications" class="mt-0 space-y-6">
						{#if appShell.settingsTab === 'notifications'}
							<NotificationsSettingsSection />
						{/if}
					</Tabs.Content>

					<Tabs.Content value="github" class="mt-0 space-y-6">
						{#if appShell.settingsTab === 'github'}
							<SettingsExecutorSections>
								{#snippet children(executorId)}<GitHubCliSettingsCard {executorId} />{/snippet}
							</SettingsExecutorSections>
							<GitHubRepositoriesSettingsSection />
						{/if}
					</Tabs.Content>

					<Tabs.Content value="executors" class="mt-0 space-y-6">
						{#if appShell.settingsTab === 'executors'}
							<ExecutorsSection />
						{/if}
					</Tabs.Content>

					<Tabs.Content value="permissions" class="mt-0 space-y-6">
						{#if appShell.settingsTab === 'permissions'}
							<PermissionsSettingsSection />
						{/if}
					</Tabs.Content>

					<Tabs.Content value="browser" class="mt-0 space-y-6">
						{#if appShell.settingsTab === 'browser'}
							<BrowserPolicySettingsSection />
						{/if}
					</Tabs.Content>
				</div>
			</div>
		</Tabs.Root>
	</Dialog.Content>
	{#if sidebarSection}
		<SidebarDisplayDialog
			initialSection={sidebarSection}
			onClose={() => (sidebarSection = undefined)}
		/>
	{/if}
</Dialog.Root>

{#if appShell.pendingSettingsDiscard}
	{@const pending = appShell.pendingSettingsDiscard}
	{#key pending.id}
		<Dialog.Root
			open
			onOpenChange={(open) => {
				if (!open) appShell.cancelSettingsDiscard(pending.id);
			}}
		>
			<Dialog.Content
				class="sm:max-w-md"
				showCloseButton={false}
				onOpenAutoFocus={(event) => {
					event.preventDefault();
					discardCancelButton?.focus();
				}}
			>
				<Dialog.Header class="min-w-0">
					<Dialog.Title>{m.settings_permissions_section_discard_title()}</Dialog.Title>
					<Dialog.Description>
						{m.settings_permissions_section_discard_description()}
					</Dialog.Description>
				</Dialog.Header>
				<Dialog.Footer>
					<Button
						bind:ref={discardCancelButton}
						variant="ghost"
						onclick={() => appShell.cancelSettingsDiscard(pending.id)}
					>
						{m.common_cancel()}
					</Button>
					<Button
						variant="destructive"
						onclick={(event) => {
							if (!event.currentTarget.isConnected || event.detail > 1) return;
							appShell.confirmSettingsDiscard(pending.id);
						}}
					>
						{m.settings_permissions_section_discard_confirm()}
					</Button>
				</Dialog.Footer>
			</Dialog.Content>
		</Dialog.Root>
	{/key}
{/if}

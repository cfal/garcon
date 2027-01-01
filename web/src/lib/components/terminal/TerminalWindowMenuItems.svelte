<script lang="ts">
	import { fontSizeLabel, typographySizeLabel } from '$lib/components/shared/typography-labels.js';
	import Clipboard from '@lucide/svelte/icons/clipboard';
	import Pencil from '@lucide/svelte/icons/pencil';
	import RefreshCw from '@lucide/svelte/icons/refresh-cw';
	import Settings from '@lucide/svelte/icons/settings';
	import Square from '@lucide/svelte/icons/square';
	import {
		dropdownMenuPrimitives,
		type MenuPrimitives,
	} from '$lib/components/ui/menu-primitives.js';
	import {
		getLocalSettings,
		getNotifications,
		getTerminalRegistry,
		getWorkspaceCoordinator,
	} from '$lib/context';
	import { TYPOGRAPHY_SIZE_OPTIONS, parseFontSizePreference } from '$lib/theme/typography.js';
	import { canPasteTerminalSession } from '$lib/terminal/sessions/terminal-registry-types.js';
	import { terminalSurfaceId } from '$lib/workspace/surface-types.js';
	import * as m from '$lib/paraglide/messages.js';

	let {
		menu = dropdownMenuPrimitives,
		terminalId,
		onRename,
	}: {
		menu?: MenuPrimitives;
		terminalId: string;
		onRename: () => void;
	} = $props();

	const terminals = getTerminalRegistry();
	const workspace = getWorkspaceCoordinator();
	const localSettings = getLocalSettings();
	const notifications = getNotifications();
	const session = $derived(terminals.sessions[terminalId] ?? null);
	const canReattach = $derived(
		session?.attachmentState === 'taken-over' ||
			session?.attachmentState === 'unavailable' ||
			session?.attachmentState === 'detached',
	);

	function notifyFailure(error: unknown): void {
		notifications.error(error instanceof Error ? error.message : m.terminal_unavailable());
	}

	async function paste(): Promise<void> {
		if (!canPasteTerminalSession(session)) return;
		try {
			const terminalRuntime = await terminals.ensureRuntime(terminalId);
			if (!(await terminalRuntime.pasteFromClipboard())) {
				notifications.error(terminalRuntime.clipboardMessage || m.shell_errors_clipboard_failed());
			}
		} catch (error) {
			notifyFailure(error);
		}
	}

	function setFontSize(size: string): void {
		localSettings.set('terminalFontSize', parseFontSizePreference(size));
	}

	function terminate(): void {
		void workspace.terminateTerminalSession(terminalId).catch(notifyFailure);
	}
</script>

<menu.Label>{terminals.executorLabel(terminals.executorIdFor(terminalId))}</menu.Label>
{#if canReattach}
	<menu.Item onSelect={() => terminals.reattach(terminalId)}>
		<RefreshCw />
		{m.terminal_reattach()}
	</menu.Item>
{/if}
<menu.Item disabled={!session} onSelect={onRename}>
	<Pencil />
	{m.terminal_rename()}
</menu.Item>
<menu.Item disabled={!canPasteTerminalSession(session)} onSelect={() => void paste()}>
	<Clipboard />
	{m.terminal_paste()}
</menu.Item>
<menu.Sub>
	<menu.SubTrigger>
		<Settings />
		<span class="flex min-w-0 flex-1 items-center justify-between gap-4">
			<span>{m.terminal_font_size()}</span>
			<span class="text-xs text-muted-foreground"
				>{typographySizeLabel('terminal', localSettings.terminalFontSize)}</span
			>
		</span>
	</menu.SubTrigger>
	<menu.SubContent class="w-max min-w-36 max-w-[calc(var(--app-width,100vw)-2rem)]">
		<menu.RadioGroup value={localSettings.terminalFontSize} onValueChange={setFontSize}>
			{#each TYPOGRAPHY_SIZE_OPTIONS as size (size)}
				<menu.RadioItem value={size} closeOnSelect={false}>
					{fontSizeLabel(size, 'terminal')}
				</menu.RadioItem>
			{/each}
		</menu.RadioGroup>
	</menu.SubContent>
</menu.Sub>
<menu.Separator />
<menu.Item
	variant="destructive"
	disabled={!session || workspace.isSurfaceCloseBlocked(terminalSurfaceId(terminalId))}
	onSelect={terminate}
>
	<Square />
	{m.terminal_terminate()}
</menu.Item>

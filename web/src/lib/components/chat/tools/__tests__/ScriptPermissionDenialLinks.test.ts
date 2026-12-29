import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { ScriptResultContent } from '$shared/chat-types';
import type { AppShellStore } from '$lib/stores/app-shell.svelte';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures';
import { ScriptPermissionDenialNavigationController } from '$lib/chat/conversation/script-permission-denial-navigation.svelte.js';
import GarconScriptResultSummary from '../../transcript/rows/GarconScriptResultSummary.svelte';
import ScriptDenialNavigationTestHost from './ScriptDenialNavigationTestHost.svelte';

const VIEW = '3502b645-222b-49d2-ac39-1c91f9fb1174';
const OTHER_VIEW = '11111111-1111-4111-8111-111111111111';
const baseContent: ScriptResultContent = {
	type: 'garcon-script-result',
	requestViewId: VIEW,
	requestOrdinal: 6,
	status: 'error',
	returnKind: 'silent',
	effectCount: 1,
	denialCause: 'rule',
	executorId: remoteExecutor.id,
};
const target = {
	chatId: 'chat-1',
	transcriptViewId: VIEW,
	agentOwnershipEpoch: 'epoch-1',
};

function setup() {
	const openSettings = vi.fn();
	const appShell = { openSettings } satisfies Pick<AppShellStore, 'openSettings'>;
	const executors = new ExecutorsStore();
	executors.applySnapshot([localExecutor, remoteExecutor]);
	const navigation = new ScriptPermissionDenialNavigationController({ appShell, executors });
	return { navigation, executors, openSettings };
}

afterEach(() => {
	document.body.replaceChildren();
});

describe('script permission denial links', () => {
	it('opens the captured executor for an executor-limit denial', async () => {
		const { navigation, openSettings } = setup();
		const { container } = render(ScriptDenialNavigationTestHost, {
			navigation,
			content: { ...baseContent, denialCause: 'executor-limit' },
		});

		const button = await screen.findByRole('button', { name: 'Review Worker permissions' });
		expect(
			container.querySelector('[data-script-denial-guidance="executor-limit"]')?.textContent,
		).toBe('Worker limits where Script can work.');
		await fireEvent.click(button);
		expect(openSettings).toHaveBeenCalledWith('executors', {
			section: 'executors',
			executorId: remoteExecutor.id,
		});
	});

	it('reports an executor-limit denial as unavailable when the captured host is missing or deleted', async () => {
		const { navigation, executors } = setup();
		const missing = render(ScriptDenialNavigationTestHost, {
			navigation,
			content: { ...baseContent, denialCause: 'executor-limit', executorId: undefined },
		});
		expect(
			missing.container.querySelector('[data-script-denial-guidance="executor-limit"]')
				?.textContent,
		).toBe('The originating executor is unavailable.');
		expect(missing.container.querySelector('[data-script-denial-action]')).toBeNull();
		missing.unmount();

		const deleted = render(ScriptDenialNavigationTestHost, {
			navigation,
			content: { ...baseContent, denialCause: 'executor-limit' },
		});
		await screen.findByRole('button', { name: 'Review Worker permissions' });
		executors.applySnapshot([localExecutor]);
		await waitFor(() =>
			expect(screen.queryByRole('button', { name: 'Review Worker permissions' })).toBeNull(),
		);
		expect(
			deleted.container.querySelector('[data-script-denial-guidance="executor-limit"]')
				?.textContent,
		).toBe('The originating executor is unavailable.');
	});

	it('opens the current chat editor from matching individual, orphan and tool result rows', async () => {
		const { navigation } = setup();
		const open = vi.fn();
		navigation.registerRuleOpener({ target, ownershipBoundaryOrdinal: 5 }, (origin) =>
			open(origin),
		);

		for (const mode of ['summary', 'orphan', 'tool'] as const) {
			const { unmount } = render(ScriptDenialNavigationTestHost, {
				navigation,
				content: baseContent,
				mode,
			});
			const button = await screen.findByRole('button', {
				name: "Review executor Script rules",
			});
			await fireEvent.click(button);
			expect(open).toHaveBeenLastCalledWith(button);
			unmount();
			open.mockClear();
		}
	});

	it('suppresses the rule editor control for background, stale, combined and orphan rows', async () => {
		const { navigation } = setup();
		const open = vi.fn();
		navigation.registerRuleOpener({ target, ownershipBoundaryOrdinal: 5 }, (origin) =>
			open(origin),
		);

		const otherPanel = render(ScriptDenialNavigationTestHost, {
			navigation,
			content: baseContent,
			panelChatId: 'chat-2',
		});
		expect(otherPanel.container.querySelector('[data-script-denial-action]')).toBeNull();
		otherPanel.unmount();

		const otherView = render(ScriptDenialNavigationTestHost, {
			navigation,
			content: { ...baseContent, requestViewId: OTHER_VIEW },
		});
		expect(otherView.container.querySelector('[data-script-denial-action]')).toBeNull();
		otherView.unmount();

		const previousOwner = render(ScriptDenialNavigationTestHost, {
			navigation,
			content: { ...baseContent, requestOrdinal: 4 },
		});
		expect(previousOwner.container.querySelector('[data-script-denial-action]')).toBeNull();
		previousOwner.unmount();

		const orphan = render(ScriptDenialNavigationTestHost, {
			navigation,
			content: { ...baseContent, requestViewId: OTHER_VIEW },
			mode: 'orphan',
		});
		expect(orphan.container.querySelector('[data-script-denial-action]')).toBeNull();
		expect(open).not.toHaveBeenCalled();
	});

	it('removes the rule editor control when the registered chat scope changes', async () => {
		const { navigation } = setup();
		navigation.registerRuleOpener({ target, ownershipBoundaryOrdinal: 5 }, vi.fn());
		render(ScriptDenialNavigationTestHost, { navigation, content: baseContent });
		await screen.findByRole('button', { name: "Review executor Script rules" });

		navigation.registerRuleOpener(
			{ target: { ...target, chatId: 'chat-2' }, ownershipBoundaryOrdinal: 1 },
			vi.fn(),
		);
		await waitFor(() =>
			expect(
				screen.queryByRole('button', { name: "Review executor Script rules" }),
			).toBeNull(),
		);
	});

	it('explains turn-profile restrictions without opening a settings or chat target', async () => {
		const { navigation, openSettings } = setup();
		navigation.registerRuleOpener({ target, ownershipBoundaryOrdinal: 5 }, vi.fn());
		const { container } = render(ScriptDenialNavigationTestHost, {
			navigation,
			content: { ...baseContent, denialCause: 'turn-profile' },
		});
		expect(
			container.querySelector('[data-script-denial-guidance="turn-profile"]')?.textContent,
		).toBe(
			'Nobody can answer approval requests in this turn. Choose Allow or retry when someone can answer. Changing preamble data without approval also requires an agent that runs tools in Bypass Permissions.',
		);
		expect(container.querySelector('[data-script-denial-action]')).toBeNull();
		expect(openSettings).not.toHaveBeenCalled();
	});

	it('renders no navigation controls without the private workspace context', () => {
		for (const denialCause of [
			'executor-limit',
			'turn-profile',
			'rule',
		] as const) {
			const { container, unmount } = render(GarconScriptResultSummary, {
				content: { ...baseContent, denialCause },
			});
			expect(container.querySelector('[data-script-denial-action]')).toBeNull();
			unmount();
		}
	});
});

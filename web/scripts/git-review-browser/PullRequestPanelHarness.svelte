<script lang="ts">
	import { onDestroy, tick } from 'svelte';
	import type { PullRequestDetail } from '$lib/api/pull-requests.js';
	import PullRequestsPanel from '$lib/components/pr/PullRequestsPanel.svelte';
	import { PullRequestsStore } from '$lib/git/pull-requests/pull-requests-store.svelte.js';
	import {
		setExecutors,
		setMinuteClock,
		setRemoteSettings,
		setTransientLayers,
	} from '$lib/context';
	import { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
	import { createRemoteSettingsStore } from '$lib/stores/remote-settings.svelte.js';
	import { createMinuteClockStore } from '$lib/stores/minute-clock.svelte.js';
	import { TransientLayerRegistry } from '$lib/workspace/transient-layers.svelte.js';
	import { WorkspaceInteractionGate } from '$lib/workspace/workspace-interaction-gate.svelte.js';
	import { fixture } from './fixtures.js';

	const fixtureData = fixture(1, 12000);
	const pull = {
		number: 1,
		title: 'Synthetic change',
		state: 'open' as const,
		isDraft: false,
		author: 'synthetic',
		headRefName: 'synthetic',
		baseRefName: 'main',
		headRefOid: 'a'.repeat(40),
		additions: 12000,
		deletions: 0,
		changedFiles: 1,
		createdAt: '2026-01-01',
		updatedAt: '2026-01-01',
		url: 'https://example.invalid/repository/pull/1',
		reviewDecision: null,
		checksState: 'passing' as const,
		isCrossRepository: false,
		authorAssociation: 'member' as const,
		authorIsBot: false,
		authoredByViewer: false,
		labels: [],
		reviewRequest: null,
	};
	let detail: PullRequestDetail = {
		...pull,
		reviewId: 'executor:repository:1',
		documentId: 'revision:1',
		body: '',
		mergeable: 'mergeable',
		checks: [],
		threads: [],
		files: fixtureData.files,
		fileBodies: Object.fromEntries(fixtureData.bodies.map((body) => [body.path, body])),
	};
	const clock = createMinuteClockStore();
	setMinuteClock(clock);
	onDestroy(() => clock.destroy());
	setRemoteSettings(createRemoteSettingsStore());
	setExecutors(new ExecutorsStore());
	setTransientLayers(new TransientLayerRegistry(new WorkspaceInteractionGate()));
	let revision = 1;
	let summary = pull;
	let pending: ReturnType<typeof Promise.withResolvers<PullRequestDetail>> | null = null;
	const controller = new PullRequestsStore({
		api: {
			list: async () => ({
				executorId: 'local',
				instanceId: 'synthetic',
				repo: {
					nameWithOwner: 'synthetic/repository',
					url: 'https://example.invalid/synthetic/repository',
				},
				viewerLogin: 'synthetic',
				pulls: [summary],
			}),
			detail: async () => (pending ? pending.promise : detail),
		},
	});
	controller.selection.selectResolvedProject({ executorId: 'local', projectPath: '/synthetic' });
	controller.setPresentationVisible(true);
	void tick().then(() => {
		if (controller.entries[0]) {
			controller.select(controller.entries[0]);
			controller.tab = 'changes';
		}
	});
	onDestroy(() => controller.dispose());

	export async function advanceLiveHead(): Promise<void> {
		detail = { ...detail, headRefOid: 'b'.repeat(40), documentId: 'revision:live-head' };
		await controller.loadDetail(true);
		await tick();
		if (controller.selectedEntry?.pull.headRefOid === controller.detail?.headRefOid)
			throw new Error('Live detail must advance before the inbox');
	}

	export async function beginRefresh(): Promise<void> {
		if (pending) throw new Error('Refresh already pending');
		pending = Promise.withResolvers<PullRequestDetail>();
		revision++;
		const updatedAt = `2026-01-${String(revision).padStart(2, '0')}`;
		detail = { ...structuredClone(detail), documentId: `revision:${revision}`, updatedAt };
		summary = { ...pull, headRefOid: detail.headRefOid, updatedAt };
		await controller.refresh();
		await tick();
		await new Promise(requestAnimationFrame);
		if (!controller.isDetailLoading) throw new Error('Inbox refresh did not request detail');
	}

	export async function finishRefresh(): Promise<void> {
		if (!pending) throw new Error('No pending refresh');
		const request = pending;
		request.resolve(detail);
		await request.promise;
		await tick();
		await new Promise(requestAnimationFrame);
		if (controller.isDetailLoading || controller.detail?.documentId !== detail.documentId)
			throw new Error('Inbox refresh did not publish replacement detail');
		pending = null;
	}

	export async function failRefresh(): Promise<void> {
		if (!pending) throw new Error('No pending refresh');
		const request = pending;
		request.reject(new Error('Synthetic PR detail unavailable'));
		await request.promise.catch(() => undefined);
		pending = null;
		await tick();
		await new Promise(requestAnimationFrame);
		if (controller.isDetailLoading || !controller.detailError)
			throw new Error('Inbox refresh did not publish its error');
	}
</script>

<div class="min-h-0 flex-1">
	<PullRequestsPanel {controller} />
</div>

import { describe, expect, it } from 'vitest';
import type { ChatQueueState, QueueEntry } from '$shared/queue-state';
import { QueuedInputEditorTestHost } from './queued-input-editor-test-host.svelte';

function entry(revision = 1, content = 'Original message'): QueueEntry {
	return {
		id: 'entry-1',
		content,
		kind: 'turn',
		attachments: [],
		revision,
		createdAt: '2026-07-16T00:00:00.000Z',
		updatedAt: '2026-07-16T00:00:00.000Z',
	};
}

function queue(entries: QueueEntry[], overrides: Partial<ChatQueueState> = {}): ChatQueueState {
	return {
		entries,
		steeringEntryId: null,
		recentlyDispatched: [],
		pause: null,
		reorderRevision: 0,
		...overrides,
	};
}

describe('QueuedInputEditorState', () => {
	it('keeps the edited owner after dispatch or removal and drops it on close', () => {
		const original = entry();
		const host = new QueuedInputEditorTestHost(queue([original]));
		const { editor } = host;
		const chat = {
			agentId: 'claude', projectPath: '/source', model: 'sonnet', permissionMode: 'default' as const,
			thinkingMode: 'none' as const, agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
		};
		editor.begin(original, chat);
		chat.projectPath = '/moved';
		host.queue = queue([], {
			recentlyDispatched: [{ entryId: original.id, revision: 1, dispatchedAt: original.updatedAt }],
		});
		expect(editor.phase).toBe('sent');
		expect(editor.owner).toMatchObject({ agentId: 'claude', executorId: 'local', projectPath: '/source' });
		editor.close();
		expect(editor.owner).toBeNull();
		const owner = { agentId: 'codex', executorId: 'local', model: 'other', projectPath: '/target' };
		editor.begin({ ...original, owner }, chat);
		host.queue = queue([]);
		expect(editor.phase).toBe('removed');
		expect(editor.owner).toEqual(owner);
	});

	it('preserves the local draft while live snapshots change', () => {
		const host = new QueuedInputEditorTestHost(queue([entry()]));
		const editor = host.editor;
		editor.begin(host.queue!.entries[0]);
		editor.draft = 'My unsaved draft';

		host.queue = queue([entry(2, 'Edited elsewhere')]);

		expect(editor.phase).toBe('conflict');
		expect(editor.draft).toBe('My unsaved draft');
		expect(editor.liveEntry?.content).toBe('Edited elsewhere');
	});

	it('allows empty replacement text only while the live entry keeps attachments', () => {
		const withAttachment = { ...entry(), attachments: [{ name: 'screen.png', mimeType: 'image/png' }] };
		const host = new QueuedInputEditorTestHost(queue([withAttachment]));
		const editor = host.editor;
		editor.begin(withAttachment);
		editor.draft = '  ';

		expect(editor.hasReplacementContent).toBe(true);
		expect(editor.canSave).toBe(true);

		host.queue = queue([entry()]);
		editor.begin(host.queue.entries[0]);
		editor.draft = '  ';
		expect(editor.hasReplacementContent).toBe(false);
		expect(editor.canSave).toBe(false);
	});

	it('reloads or rebases explicitly after a revision conflict', () => {
		const host = new QueuedInputEditorTestHost(queue([entry()]));
		const editor = host.editor;
		editor.begin(host.queue!.entries[0]);
		editor.draft = 'Local draft';
		host.queue = queue([entry(2, 'Latest content')]);

		editor.rebaseOnLatest();
		expect(editor.phase).toBe('editable');
		expect(editor.draft).toBe('Local draft');
		expect(editor.baseRevision).toBe(2);

		host.queue = queue([entry(3, 'Newest content')]);
		editor.reloadLatest();
		expect(editor.phase).toBe('editable');
		expect(editor.draft).toBe('Newest content');
		expect(editor.baseRevision).toBe(3);
	});

	it('distinguishes sent and arbitrary removal without losing the draft', () => {
		const host = new QueuedInputEditorTestHost(queue([entry()]));
		const editor = host.editor;
		editor.begin(host.queue!.entries[0]);
		editor.draft = 'Recover this draft';

		host.queue = queue([], {
			recentlyDispatched: [{
				entryId: 'entry-1',
				revision: 1,
				dispatchedAt: '2026-07-16T00:01:00.000Z',
			}],
		});
		expect(editor.phase).toBe('sent');
		expect(editor.draft).toBe('Recover this draft');

		host.queue = queue([]);
		expect(editor.phase).toBe('removed');
		expect(editor.draft).toBe('Recover this draft');
	});

	it('tells a second editor that a refused steer was not sent', () => {
		const original = entry();
		const sender = new QueuedInputEditorTestHost(queue([original]));
		const secondBrowser = new QueuedInputEditorTestHost(sender.queue!);
		const editors = [sender.editor, secondBrowser.editor];
		for (const editor of editors) editor.begin(original);

		const refused = queue([], {
			recentlyDispatched: [
				{
					entryId: original.id,
					revision: 1,
					dispatchedAt: '2026-07-16T00:01:00.000Z',
					steerOutcome: 'not-sent',
				},
			],
		});
		sender.queue = refused;
		secondBrowser.queue = refused;

		for (const editor of editors) {
			expect(editor.phase).toBe('sent');
			expect(editor.steerOutcome).toBe('not-sent');
			expect(editor.draft).toBe('Original message');
		}
	});

	it('keeps the steer outcome of the dispatched entry with the editor', () => {
		const host = new QueuedInputEditorTestHost(queue([entry()]));
		const editor = host.editor;
		editor.begin(host.queue!.entries[0]);
		for (const steerOutcome of ['submitted', 'confirmed', 'unknown'] as const) {
			host.queue = queue([], {
				recentlyDispatched: [
					{
						entryId: 'entry-1',
						revision: 1,
						dispatchedAt: '2026-07-16T00:01:00.000Z',
						steerOutcome,
					},
				],
			});
			expect(editor.steerOutcome).toBe(steerOutcome);
		}
		host.queue = queue([], {
			recentlyDispatched: [
				{ entryId: 'entry-1', revision: 1, dispatchedAt: '2026-07-16T00:01:00.000Z' },
			],
		});
		expect(editor.steerOutcome).toBeUndefined();
	});

	it('uses one save predicate for content and mutation state', () => {
		const host = new QueuedInputEditorTestHost(queue([entry()]));
		const editor = host.editor;
		editor.begin(host.queue!.entries[0]);

		expect(editor.canSave).toBe(true);
		editor.draft = '   ';
		expect(editor.canSave).toBe(false);
		editor.draft = 'Updated';
		editor.mutation = 'saving';
		expect(editor.canSave).toBe(false);
	});

	it('keeps an ambiguous queue-as-new outcome scoped to one editor session', () => {
		const host = new QueuedInputEditorTestHost(queue([entry()]));
		const editor = host.editor;
		editor.begin(host.queue!.entries[0]);
		editor.markQueueDraftOutcomeUnknown('Check the queue');

		expect(editor.queueDraftOutcomeUnknown).toBe(true);
		expect(editor.error).toBe('Check the queue');

		editor.close();
		expect(editor.queueDraftOutcomeUnknown).toBe(false);
		expect(editor.error).toBeNull();
	});
});

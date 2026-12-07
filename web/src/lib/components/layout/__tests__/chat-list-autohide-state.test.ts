import { afterEach, describe, expect, it } from 'vitest';
import { createAutohideHarness } from './chat-list-autohide-harness.svelte.js';

describe('ChatListAutohideState', () => {
	afterEach(() => {
		document.body.replaceChildren();
	});

	it('reveals and collapses only while autohide is active', () => {
		const harness = createAutohideHarness();

		expect(harness.autohide.collapsed).toBe(true);
		harness.autohide.reveal();
		expect(harness.autohide.revealed).toBe(true);

		harness.setActive(false);
		expect(harness.autohide.revealed).toBe(false);
		expect(harness.autohide.collapsed).toBe(false);

		harness.setActive(true);
		expect(harness.autohide.collapsed).toBe(true);
	});

	it('starts each activation collapsed after a reveal in the previous one', () => {
		const harness = createAutohideHarness();
		harness.autohide.reveal();

		harness.setActive(false);
		expect(harness.autohide.active).toBe(false);
		harness.setActive(true);

		expect(harness.autohide.collapsed).toBe(true);
		harness.autohide.reveal();
		expect(harness.autohide.revealed).toBe(true);
	});

	it('keeps the sidebar revealed while its controls are focused', () => {
		const { autohide } = createAutohideHarness();
		const container = document.createElement('div');
		const button = document.createElement('button');
		container.append(button);
		document.body.append(container);
		button.focus();
		autohide.reveal();

		autohide.collapseUnlessEngaged(container);
		expect(autohide.revealed).toBe(true);

		button.blur();
		autohide.collapseUnlessEngaged(container);
		expect(autohide.collapsed).toBe(true);
	});

	it('keeps the sidebar revealed while a portalled control is open', () => {
		const { autohide } = createAutohideHarness();
		const container = document.createElement('div');
		const trigger = document.createElement('button');
		trigger.setAttribute('aria-haspopup', 'menu');
		trigger.setAttribute('aria-expanded', 'true');
		container.append(trigger);
		document.body.append(container);
		autohide.reveal();

		autohide.collapseUnlessEngaged(container);
		expect(autohide.revealed).toBe(true);

		trigger.setAttribute('aria-expanded', 'false');
		autohide.collapseUnlessEngaged(container);
		expect(autohide.collapsed).toBe(true);
	});

	it('collapses when an expanded control is not a popup trigger', () => {
		const { autohide } = createAutohideHarness();
		const container = document.createElement('div');
		const groupHeader = document.createElement('button');
		groupHeader.setAttribute('aria-expanded', 'true');
		container.append(groupHeader);
		document.body.append(container);
		autohide.reveal();

		autohide.collapseUnlessEngaged(container);

		expect(autohide.collapsed).toBe(true);
	});
});

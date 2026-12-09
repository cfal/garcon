import { cleanup, render, screen } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import { afterEach, beforeEach, expect, it } from 'vitest';
import { createLocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
import AppearanceSettingsSectionTestHost from './AppearanceSettingsSectionTestHost.svelte';

beforeEach(() => localStorage.clear());
afterEach(cleanup);

it('explains that the collapse default is ignored while idle delegates are hidden', () => {
	const localSettings = createLocalSettingsStore();
	render(AppearanceSettingsSectionTestHost, { localSettings });
	const hint = 'Trees stay expanded while idle delegated chats are hidden.';
	expect(screen.getByText(hint)).toBeTruthy();
	flushSync(() => localSettings.set('sidebarHideIdleDelegatedChats', false));
	expect(screen.queryByText(hint)).toBeNull();
	flushSync(() => {
		localSettings.set('sidebarHideIdleDelegatedChats', true);
		localSettings.set('sidebarNestDelegatedChats', false);
	});
	expect(screen.queryByText(hint)).toBeNull();
	localSettings.destroy();
});

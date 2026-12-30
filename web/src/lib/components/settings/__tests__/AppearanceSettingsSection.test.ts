import { fireEvent, cleanup, render, screen } from '@testing-library/svelte';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { createLocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
import AppearanceSettingsSectionTestHost from './AppearanceSettingsSectionTestHost.svelte';

beforeEach(() => localStorage.clear());
afterEach(cleanup);

it('links to sidebar configuration and keeps chat list typography in Appearance', async () => {
	const localSettings = createLocalSettingsStore();
	const onConfigureSidebar = vi.fn();
	render(AppearanceSettingsSectionTestHost, { localSettings, onConfigureSidebar });
	expect(screen.getByRole('button', { name: /Chat List Font/ })).toBeTruthy();
	expect(screen.queryByRole('switch', { name: 'Auto-hide chat sidebar' })).toBeNull();
	await fireEvent.click(screen.getByRole('button', { name: 'Configure sidebar' }));
	expect(onConfigureSidebar).toHaveBeenCalledOnce();
	localSettings.destroy();
});

it('shows the language picker in Appearance settings', () => {
	const localSettings = createLocalSettingsStore();
	render(AppearanceSettingsSectionTestHost, { localSettings, onConfigureSidebar: vi.fn() });
	expect(screen.getByRole('combobox', { name: 'Language' })).toBeTruthy();
	localSettings.destroy();
});

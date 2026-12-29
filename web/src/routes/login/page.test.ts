import { cleanup, render, screen } from '@testing-library/svelte';
import { afterEach, expect, it, vi } from 'vitest';
import * as m from '$lib/paraglide/messages.js';
import Login from './+page.svelte';

vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
vi.mock('$app/state', () => ({ page: { url: new URL('https://example.test/login') } }));
vi.mock('$lib/context', () => ({ getAuth: () => ({ login: vi.fn() }) }));

afterEach(cleanup);

it('offers the language picker on the sign-in page', () => {
	render(Login);
	expect(screen.getByRole('combobox', { name: m.settings_language() })).toBeTruthy();
});

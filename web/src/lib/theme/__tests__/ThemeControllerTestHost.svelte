<script lang="ts">
	import { ThemeController, type ThemeControllerDeps } from '../theme-controller.svelte.js';
	import type { ThemePreference } from '../themes.js';
	import {
		DEFAULT_DISPLAY_DENSITY,
		DEFAULT_UI_ZOOM,
		type DisplayDensityPreference,
		type UiZoomPreference,
	} from '../display-scale.js';
	import { TYPOGRAPHY_DEFAULTS, type TypographyPreferences } from '../typography.js';
	import { untrack } from 'svelte';

	interface ThemeControllerTestHostProps {
		initialPreference: ThemePreference;
		setTerminalPresentation: ThemeControllerDeps['setTerminalPresentation'];
		setEditorPresentation: ThemeControllerDeps['setEditorPresentation'];
		reportError: ThemeControllerDeps['reportError'];
	}

	let {
		initialPreference,
		setTerminalPresentation,
		setEditorPresentation,
		reportError,
	}: ThemeControllerTestHostProps = $props();
	let preference = $state(untrack(() => initialPreference));
	let terminalAppearance = $state(false);
	let uiZoom = $state<UiZoomPreference>(DEFAULT_UI_ZOOM);
	let displayDensity = $state<DisplayDensityPreference>(DEFAULT_DISPLAY_DENSITY);
	const typography = $state({ ...TYPOGRAPHY_DEFAULTS });

	new ThemeController({
		getPreference: () => preference,
		getTerminalAppearance: () => terminalAppearance,
		getUiZoom: () => uiZoom,
		getDisplayDensity: () => displayDensity,
		typography,
		setTerminalPresentation: (presentation) => setTerminalPresentation(presentation),
		setEditorPresentation: (presentation) => setEditorPresentation(presentation),
		reportError: (message) => reportError(message),
	});

	export function setPreference(next: ThemePreference): void {
		preference = next;
	}

	export function setTerminalAppearance(enabled: boolean): void {
		terminalAppearance = enabled;
	}

	export function setUiZoom(next: UiZoomPreference): void {
		uiZoom = next;
	}

	export function setDisplayDensity(next: DisplayDensityPreference): void {
		displayDensity = next;
	}

	export function setTypography(next: Partial<TypographyPreferences>): void {
		Object.assign(typography, next);
	}
</script>

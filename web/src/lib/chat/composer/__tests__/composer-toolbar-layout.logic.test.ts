import { describe, expect, it } from 'vitest';
import { fitComposerToolbar, type ComposerToolbarControls } from '../composer-toolbar-layout';

const chat = {
	prompt: ['snippet', 'image', 'refine', 'expand'],
	settings: ['executor', 'model', 'effort', 'agent:speed', 'permission'],
	send: true,
	bypass: false,
	refining: false,
} satisfies ComposerToolbarControls;
const labels = { model: 7, combined: 15 };

describe('composer toolbar fit', () => {
	it('promotes both groups and both labels without empty menus', () => {
		const fit = fitComposerToolbar(chat, 80, labels, 9);
		expect(fit.inline).toEqual(new Set([...chat.prompt, ...chat.settings]));
		expect(fit).toMatchObject({
			foldedPrompt: [],
			foldedSettings: [],
			fullExecutor: true,
			modelDisplay: 'combined',
		});
	});

	it('compacts the executor, then folds it before sacrificing a readable model', () => {
		const medium = fitComposerToolbar(chat, 26, labels, 9);
		expect(medium.inline.has('executor')).toBe(true);
		expect(medium.fullExecutor).toBe(false);
		const narrow = fitComposerToolbar(chat, 15, labels);
		expect([...narrow.inline]).toEqual(['model']);
		expect(narrow.foldedPrompt).toEqual(chat.prompt);
		expect(narrow.foldedSettings).toEqual(['executor', 'effort', 'agent:speed', 'permission']);
		expect(narrow.modelDisplay).toBe('model');
		expect(fitComposerToolbar(chat, 12, labels).modelDisplay).toBe('overflow');
	});

	it('gives an unplaceable model its menu row, not the space of every other control', () => {
		const fit = fitComposerToolbar(chat, 30, { model: 45, combined: 50 });
		expect(fit.modelDisplay).toBe('overflow');
		expect(fit.inline).toEqual(
			new Set([...chat.prompt, ...chat.settings.filter((id) => id !== 'model')]),
		);
		expect(fit.foldedSettings).toEqual(['model']);
	});

	it('drops the agent prefix before moving a button into either menu', () => {
		for (const [width, modelDisplay] of [[37.75, 'combined'], [29.75, 'model']] as const) {
			const fit = fitComposerToolbar(chat, width, labels);
			expect(fit.inline).toEqual(new Set([...chat.prompt, ...chat.settings]));
			expect(fit).toMatchObject({ foldedPrompt: [], foldedSettings: [], modelDisplay });
		}
	});

	it('lets the executor use spare space when the agent prefix is still too wide', () => {
		expect(fitComposerToolbar(chat, 36.5, labels, 9)).toMatchObject({
			fullExecutor: true, modelDisplay: 'model', foldedSettings: [],
		});
		expect(fitComposerToolbar(chat, 37.75, labels, 9)).toMatchObject({
			fullExecutor: false, modelDisplay: 'combined', foldedSettings: [],
		});
	});

	it.each([3.5, 18.75])('uses the full measured executor width of %s rem', (width) => {
		const controls = { ...chat, settings: ['executor'], prompt: [], send: false } as const;
		expect(fitComposerToolbar(controls, width, undefined, width).fullExecutor).toBe(true);
		expect(fitComposerToolbar(controls, width - 0.01, undefined, width).fullExecutor).toBe(false);
	});

	it('uses spare space for a short prefix without delaying the next button', () => {
		const shortPrefix = { model: 7, combined: 8 };
		const spare = fitComposerToolbar(chat, 15.75, shortPrefix);
		expect([...spare.inline]).toEqual(['model']);
		expect(spare.modelDisplay).toBe('combined');
		const nextButton = fitComposerToolbar(chat, 17.25, shortPrefix);
		expect([...nextButton.inline]).toEqual(['model', 'executor']);
		expect(nextButton.modelDisplay).toBe('model');
	});

	it('preserves cancellation and a configurable bypass ahead of ordinary controls', () => {
		const fit = fitComposerToolbar({ ...chat, refining: true, bypass: true }, 15, labels);
		expect(fit.inline.has('refine')).toBe(true);
		expect(fit.inline.has('permission')).toBe(true);
		expect(fit.inline.has('agent:speed')).toBe(false);
	});

	it('retains an explicit Script restriction ahead of ordinary agent settings', () => {
		const controls = {
			...chat,
			settings: ['agent:speed', 'agent:other', 'script-permission'],
			scriptNarrowed: true,
		} as const;
		const fit = fitComposerToolbar(controls, 15, labels);
		expect(fit.inline.has('script-permission')).toBe(true);
		expect(fit.inline.has('agent:speed')).toBe(false);
	});

	it('only budgets applicable actions, including the no-send scheduling form', () => {
		const fit = fitComposerToolbar(
			{ ...chat, prompt: [], settings: ['model'], send: false },
			7,
			labels,
		);
		expect([...fit.inline]).toEqual(['model']);
		expect(fit).toMatchObject({ foldedPrompt: [], foldedSettings: [], fullExecutor: false });
	});

	it('uses exact label widths and the wider Send gap for both fit transitions', () => {
		const controls = { ...chat, prompt: [], settings: ['model'] } as const;
		const widths = { model: 7.125, combined: 10.5 };
		const fit = (w: number) => fitComposerToolbar(controls, w, widths).modelDisplay;
		expect([13.25, 13.249, 9.875, 9.874, 13.25].map(fit)).toEqual([
			'combined',
			'model',
			'model',
			'overflow',
			'combined',
		]);
		expect(fitComposerToolbar({ ...controls, send: false }, 7.125, widths).modelDisplay).toBe(
			'model',
		);
	});

	it('does not strand a single fixed-size command behind an equally wide menu trigger', () => {
		const fit = fitComposerToolbar({ ...chat, settings: ['permission'] }, 10);
		expect(fit.inline.has('permission')).toBe(true);
		expect(fit.foldedSettings).toEqual([]);
		expect(fit.foldedPrompt.length).toBeGreaterThan(0);
	});
});

import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import type { ProjectTarget } from '$shared/project-resolution';
import ProjectSurfaceGateTestHost from './ProjectSurfaceGateTestHost.svelte';

const retained = {
	retainedProjectPath: '/project',
	retainedEffectiveProjectKey: '/canonical/project',
};

describe('ProjectSurfaceGate', () => {
	it('keeps same-path content visible but inert while a draft resolves', () => {
		const { container } = render(ProjectSurfaceGateTestHost, {
			...retained,
			projectState: {
				kind: 'resolving',
				context: {
					target: { kind: 'chat' as const, chatId: 'draft', projectPath: '/project' },
					chatId: 'draft',
					projectPath: '/project',
				},
			},
		});

		const action = screen.getByRole('button', { name: 'Project action' });
		const interactionLayer = action.parentElement;
		expect(interactionLayer?.hasAttribute('inert')).toBe(true);
		expect(interactionLayer?.classList.contains('invisible')).toBe(false);
		expect(container.firstElementChild?.getAttribute('aria-busy')).toBe('true');
	});

	it('conceals stale content when a different raw project path is resolving', () => {
		const { container } = render(ProjectSurfaceGateTestHost, {
			...retained,
			projectState: {
				kind: 'resolving',
				context: {
					target: { kind: 'chat' as const, chatId: 'draft', projectPath: '/other' },
					chatId: 'draft',
					projectPath: '/other',
				},
			},
		});

		const action = screen.getByRole('button', { name: 'Project action', hidden: true });
		expect(action.parentElement?.classList.contains('invisible')).toBe(true);
		expect(action.parentElement?.getAttribute('aria-hidden')).toBe('true');
		expect(screen.getByRole('status').textContent).toContain('Resolving project...');
		expect(container.firstElementChild?.getAttribute('aria-busy')).toBe('true');
	});

	it('restores interaction only after the retained controller matches the available key', () => {
		const projectState = {
			kind: 'available' as const,
			project: {
				target: { kind: 'chat' as const, chatId: 'chat2', projectPath: '/project' },
				chatId: 'chat2',
				projectPath: '/project',
				effectiveProjectKey: '/canonical/project',
			},
		};
		const { container } = render(ProjectSurfaceGateTestHost, {
			...retained,
			projectState,
		});

		const action = screen.getByRole('button', { name: 'Project action' });
		expect(action.parentElement?.hasAttribute('inert')).toBe(false);
		expect(container.firstElementChild?.getAttribute('aria-busy')).toBe('false');
	});

	it('reports an executor outage instead of folder recovery actions', () => {
		const onChooseFolder = vi.fn();
		render(ProjectSurfaceGateTestHost, {
			...retained,
			onChooseFolder,
			serviceNotice: { kind: 'executor-unavailable', executorLabel: 'Worker' },
			projectState: {
				kind: 'request-failed',
				context: {
					target: {
						kind: 'chat' as const,
						chatId: 'chat',
						projectPath: '/project',
						executorId: 'worker',
					},
					chatId: 'chat',
					executorId: 'worker',
					projectPath: '/project',
				},
				message: 'Files are unavailable on this executor.',
			},
		});

		expect(screen.getByText('Executor unavailable')).toBeTruthy();
		expect(screen.getByText('Worker is unavailable.')).toBeTruthy();
		expect(screen.queryByText('Project folder unavailable')).toBeNull();
		expect(screen.queryByRole('button', { name: 'Choose folder' })).toBeNull();
		expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
	});

	it('shows actionable unavailable feedback and retries the explicit target', async () => {
		const target = { kind: 'path' as const, projectPath: '/missing-project' };
		const fetchResolution = vi.fn(async (_target: ProjectTarget) => ({
			target,
			resolution: { kind: 'unavailable' as const, reason: 'not-found' as const },
		}));
		const onChooseFolder = vi.fn();
		render(ProjectSurfaceGateTestHost, {
			props: {
				...retained,
				target,
				onChooseFolder,
				fetchResolution,
				projectState: {
					kind: 'unavailable',
					context: {
						target: { kind: 'chat' as const, chatId: 'draft', projectPath: target.projectPath },
						chatId: 'draft',
						projectPath: target.projectPath,
					},
					reason: 'not-found',
				},
			},
		});

		expect(screen.getByText('Project folder unavailable')).toBeTruthy();
		expect(screen.getByText('The folder could not be found.')).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Choose folder' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Retry' }));

		expect(onChooseFolder).toHaveBeenCalledOnce();
		await waitFor(() => expect(fetchResolution).toHaveBeenCalledOnce());
		expect(fetchResolution.mock.calls[0]?.[0]).toEqual(target);
	});

	it.each([
		["executor-a", "executor-b"],
		["executor-b", "executor-a"],
	])(
		"keeps same-path content hidden for a different executor (%s to %s) until its tree is retained",
		async (fromExecutorId, toExecutorId) => {
			const availableFor = (executorId: string) => ({
				kind: "available" as const,
				project: {
					target: { kind: "chat" as const, chatId: "chat-1", projectPath: "/project" },
					chatId: "chat-1",
					projectPath: "/project",
					effectiveProjectKey: "/canonical/project",
					executorId,
				},
			});
			const resolvingFor = (executorId: string) => ({
				kind: "resolving" as const,
				context: {
					target: { kind: "chat" as const, chatId: "chat-1", projectPath: "/project" },
					chatId: "chat-1",
					projectPath: "/project",
					executorId,
				},
			});
			const { container, rerender } = render(ProjectSurfaceGateTestHost, {
				...retained,
				retainedExecutorId: fromExecutorId,
				projectState: availableFor(toExecutorId),
			});
			const action = screen.getByRole("button", { name: "Project action", hidden: true });
			const layer = action.parentElement!;
			expect(layer.classList.contains("invisible")).toBe(true);
			expect(layer.hasAttribute("inert")).toBe(true);
			expect(layer.getAttribute("aria-hidden")).toBe("true");
			expect(container.firstElementChild?.getAttribute("aria-busy")).toBe("true");

			await rerender({ ...retained, retainedExecutorId: fromExecutorId, projectState: resolvingFor(toExecutorId) });
			expect(layer.classList.contains("invisible")).toBe(true);
			expect(layer.hasAttribute("inert")).toBe(true);
			expect(container.firstElementChild?.getAttribute("aria-busy")).toBe("true");

			await rerender({ ...retained, retainedExecutorId: toExecutorId, projectState: availableFor(toExecutorId) });
			expect(layer.classList.contains("invisible")).toBe(false);
			expect(layer.hasAttribute("inert")).toBe(false);
			expect(container.firstElementChild?.getAttribute("aria-busy")).toBe("false");
		},
	);

	it("keeps path-only matching when the retained tree has no executor yet", async () => {
		const { container, rerender } = render(ProjectSurfaceGateTestHost, {
			...retained,
			retainedExecutorId: undefined,
			projectState: {
				kind: "resolving",
				context: {
					target: { kind: "chat" as const, chatId: "chat-1", projectPath: "/project" },
					chatId: "chat-1",
					projectPath: "/project",
					executorId: "executor-b",
				},
			},
		});
		const action = screen.getByRole("button", { name: "Project action" });
		const layer = action.parentElement!;
		expect(layer.classList.contains("invisible")).toBe(false);
		expect(layer.hasAttribute("inert")).toBe(true);

		await rerender({
			...retained,
			retainedExecutorId: undefined,
			projectState: {
				kind: "available",
				project: {
					target: { kind: "chat" as const, chatId: "chat-1", projectPath: "/project" },
					chatId: "chat-1",
					projectPath: "/project",
					effectiveProjectKey: "/canonical/project",
					executorId: "executor-b",
				},
			},
		});
		expect(layer.hasAttribute("inert")).toBe(false);
		expect(container.firstElementChild?.getAttribute("aria-busy")).toBe("false");
	});
});

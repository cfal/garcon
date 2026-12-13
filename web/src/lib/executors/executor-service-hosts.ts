import type { ExecutorSnapshot } from '$shared/executors';

export interface ExecutorServiceHost {
	readonly id: string;
	readonly label: string;
	readonly available: boolean;
	readonly full: boolean;
}

export interface ExecutorHostChoices {
	readonly hosts: readonly ExecutorServiceHost[];
	readonly hasRemoteHosts: boolean;
	canCreate(executorId: string): boolean;
}

export interface ExecutorHostCreateLabels {
	readonly create: string;
	readonly creating: string;
	readonly limitReached: string;
	readonly unavailable: string;
}

type HostExecutor = Pick<ExecutorSnapshot, 'id' | 'label' | 'enabled' | 'availability'>;

export interface ExecutorServiceHostPolicy<E extends HostExecutor> {
	supports(executor: E): boolean;
	listUnsupported?(executor: E): boolean;
	isFull(executorId: string): boolean;
}

export function executorServiceHosts<E extends HostExecutor>(
	executors: readonly E[],
	policy: ExecutorServiceHostPolicy<E>,
): ExecutorServiceHost[] {
	const hosts = executors
		.filter((executor) => policy.supports(executor) || policy.listUnsupported?.(executor))
		.map((executor) => ({
			id: executor.id,
			label: executor.label,
			available: executor.enabled && executor.availability === 'ready' && policy.supports(executor),
			full: policy.isFull(executor.id),
		}));
	const local = hosts.findIndex((host) => host.id === 'local');
	if (local > 0) hosts.unshift(...hosts.splice(local, 1));
	return hosts;
}

export function hasRemoteServiceHosts(hosts: readonly ExecutorServiceHost[]): boolean {
	return hosts.some((host) => host.id !== 'local' && host.available);
}

export function shouldChooseServiceHost(
	choices: ExecutorHostChoices,
	defaultExecutorId: string,
): boolean {
	return (
		choices.hasRemoteHosts ||
		(!choices.canCreate(defaultExecutorId) &&
			choices.hosts.some((host) => choices.canCreate(host.id)))
	);
}

export function canCreateOnServiceHost(
	hosts: readonly ExecutorServiceHost[],
	executorId: string,
): boolean {
	const host = hosts.find((candidate) => candidate.id === executorId);
	return Boolean(host?.available && !host.full);
}

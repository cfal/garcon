import type { TerminalMetadata } from '$shared/terminal';
import * as m from '$lib/paraglide/messages.js';

type TerminalDisplayMetadata = Pick<TerminalMetadata, 'displaySequence' | 'title'>;

export function defaultTerminalDisplayName(
	metadata: Pick<TerminalMetadata, 'displaySequence'>,
	hostLabel: string = m.executors_local(),
): string {
	return `${hostLabel} ${metadata.displaySequence}`;
}

export function terminalDisplayName(
	metadata: TerminalDisplayMetadata,
	hostLabel: string = m.executors_local(),
): string {
	return metadata.title ?? defaultTerminalDisplayName(metadata, hostLabel);
}

export function terminalContextName(metadata: TerminalDisplayMetadata, hostLabel: string): string {
	return metadata.title
		? `${hostLabel}: ${metadata.title}`
		: defaultTerminalDisplayName(metadata, hostLabel);
}

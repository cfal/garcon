function copyWithLegacyExecCommand(text: string, container: Element = document.body): boolean {
	const textarea = document.createElement('textarea');
	const previouslyFocused = document.activeElement as HTMLElement | null;
	textarea.value = text;
	textarea.setAttribute('readonly', '');
	textarea.style.position = 'fixed';
	textarea.style.opacity = '0';
	textarea.style.left = '-9999px';
	textarea.style.pointerEvents = 'none';
	container.appendChild(textarea);
	textarea.focus();
	textarea.select();
	textarea.setSelectionRange(0, text.length);
	try {
		return document.execCommand('copy');
	} catch {
		return false;
	} finally {
		container.removeChild(textarea);
		previouslyFocused?.focus?.();
	}
}

export async function copyToClipboard(
	text: string,
	container?: Element,
	isCurrent?: () => boolean,
): Promise<boolean> {
	if (!text) return false;

	if (navigator.clipboard?.writeText) {
		try {
			await navigator.clipboard.writeText(text);
			return true;
		} catch {
		}
	}

	if (isCurrent && !isCurrent()) return false;
	return copyWithLegacyExecCommand(text, container);
}

function restoreDomSelection(selection: Selection, ranges: Range[]): void {
	try {
		selection.removeAllRanges();
		for (const range of ranges) {
			if (range.startContainer.isConnected && range.endContainer.isConnected) {
				selection.addRange(range);
			}
		}
	} catch {
	}
}

function copyWithLegacyExecCommand(text: string, container: Element = document.body): boolean {
	const textarea = document.createElement('textarea');
	const previouslyFocused = document.activeElement as HTMLElement | null;
	const isTextControl =
		previouslyFocused instanceof HTMLInputElement || previouslyFocused instanceof HTMLTextAreaElement;
	const selection = isTextControl ? null : window.getSelection();
	const savedRanges = selection
		? Array.from({ length: selection.rangeCount }, (_, i) => selection.getRangeAt(i).cloneRange())
		: [];
	let wrote = false;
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
	function writePlainText(event: ClipboardEvent) {
		if (!event.clipboardData) return;
		event.preventDefault();
		event.stopImmediatePropagation();
		event.clipboardData.clearData();
		event.clipboardData.setData('text/plain', text);
		wrote = true;
	}

	document.addEventListener('copy', writePlainText, true);
	try {
		return document.execCommand('copy') || wrote;
	} catch {
		return false;
	} finally {
		document.removeEventListener('copy', writePlainText, true);
		container.removeChild(textarea);
		previouslyFocused?.focus?.();
		if (selection && savedRanges.length) restoreDomSelection(selection, savedRanges);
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

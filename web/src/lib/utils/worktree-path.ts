export function sanitizeBranchForPath(branch: string): string {
	return branch
		.trim()
		.replace(/[/\\]/g, '-')
		.replace(/[^a-zA-Z0-9._-]/g, '-')
		.replace(/-{2,}/g, '-')
		.replace(/^-|-$/g, '')
		.replace(/^\.+$/, '');
}

export function deriveWorktreePath(repositoryRoot: string, branch: string): string {
	const dir = sanitizeBranchForPath(branch);
	const root = repositoryRoot;
	if (!root.trim() || !dir) return '';

	const separator = root.includes('\\') ? '\\' : '/';
	const rootWithoutTrailingSeparators = root.replace(/[\\/]+$/, '');
	const base = rootWithoutTrailingSeparators || separator;
	const joiner = base.endsWith(separator) ? '' : separator;
	return `${base}${joiner}.worktrees${separator}${dir}`;
}

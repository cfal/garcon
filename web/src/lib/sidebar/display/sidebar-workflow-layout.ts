import type { SidebarTreeGuide, SidebarVirtualRow } from './sidebar-virtual-chat-list';
import type { SidebarWorkflowChatBranch } from './sidebar-workflow-data';

export type SidebarWorkflowLayoutKind = 'chat' | 'workflow-run' | 'workflow-group' | 'workflow-band';

export interface SidebarWorkflowLayoutNode {
	readonly kind: SidebarWorkflowLayoutKind;
	readonly build: (depth: number, tree: SidebarTreeGuide | undefined) => SidebarVirtualRow;
	readonly children: readonly SidebarWorkflowLayoutNode[];
}

interface MutableLayoutNode {
	readonly kind: SidebarWorkflowLayoutKind;
	readonly build: (depth: number, tree: SidebarTreeGuide | undefined) => SidebarVirtualRow;
	readonly children: MutableLayoutNode[];
}

export function chatBranchLayoutNodes(
	branch: SidebarWorkflowChatBranch,
): readonly SidebarWorkflowLayoutNode[] {
	const roots: MutableLayoutNode[] = [];
	const stack: MutableLayoutNode[] = [];
	for (const row of branch.rows) {
		const relativeDepth = row.tree?.delegationDepth ?? 0;
		const node: MutableLayoutNode = {
			kind: 'chat',
			build: (depth, tree) => ({ ...row, depth, tree }),
			children: [],
		};
		if (relativeDepth === 0 || stack.length === 0) {
			roots.push(node);
			stack.length = 0;
			stack.push(node);
			continue;
		}
		const parentIndex = Math.min(relativeDepth, stack.length) - 1;
		stack[parentIndex].children.push(node);
		stack.length = parentIndex + 1;
		stack.push(node);
	}
	return roots;
}

export function appendSidebarWorkflowLayout(
	nodes: readonly SidebarWorkflowLayoutNode[],
	output: SidebarVirtualRow[],
): void {
	if (nodes.length === 0) return;
	const stack: {
		node: SidebarWorkflowLayoutNode;
		depth: number;
		tree: SidebarTreeGuide | undefined;
	}[] = [];
	for (let index = nodes.length - 1; index >= 0; index--) {
		stack.push({ node: nodes[index], depth: 0, tree: undefined });
	}
	while (stack.length > 0) {
		const item = stack.pop()!;
		const { node, depth, tree } = item;
		output.push(node.build(depth, tree));
		if (node.children.length === 0) continue;
		const childDelegationDepth = (tree?.delegationDepth ?? 0) + 1;
		let continuations = tree?.continuations ?? null;
		if (tree && !tree.isLastChild) {
			continuations = { depth: tree.parentDepth, outer: continuations };
		}
		const lastIndex = node.children.length - 1;
		for (let index = lastIndex; index >= 0; index--) {
			const childTree: SidebarTreeGuide = {
				parentDepth: depth,
				delegationDepth: childDelegationDepth,
				continuations,
				isLastChild: index === lastIndex,
			};
			stack.push({ node: node.children[index], depth: depth + 1, tree: childTree });
		}
	}
}

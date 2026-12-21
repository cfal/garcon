import type { PermissionMode } from '$shared/chat-modes';
import * as m from '$lib/paraglide/messages.js';

export function permissionLabel(mode: PermissionMode): string {
	switch (mode) {
		case 'bypassPermissions':
			return m.workflow_permission_full_bypass();
		case 'manualBypass':
			return m.workflow_permission_manual_bypass();
		case 'acceptEdits':
			return m.workflow_permission_accept_edits();
		case 'plan':
			return m.workflow_permission_plan();
		case 'default':
			return m.workflow_permission_default();
	}
}

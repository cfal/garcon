import * as m from '$lib/paraglide/messages.js';
import type { ScriptPermissionProfile } from '$shared/script-permissions';

export function scriptProfileName(profile: ScriptPermissionProfile): string {
	switch (profile.id) {
		case 'read-only':
			return m.permission_profile_name_read_only();
		case 'user':
			return m.permission_profile_name_user();
		case 'delegator':
			return m.permission_profile_name_delegator();
		case 'admin':
			return m.permission_profile_name_admin();
		default:
			return profile.name;
	}
}

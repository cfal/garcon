import * as m from '$lib/paraglide/messages.js';
import type { IdleDelegateVisibility } from '$lib/sidebar/display/sidebar-idle-delegated-chats';

export const idleDelegateLabels: Record<IdleDelegateVisibility, () => string> = {
	never: m.sidebar_idle_delegate_never,
	'unread-errors': m.sidebar_idle_delegate_unread_errors,
	unread: m.sidebar_idle_delegate_unread,
};

const menuTriggerBaseClass =
	"relative inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-md transition-colors any-pointer-coarse:after:content-[''] any-pointer-coarse:after:absolute any-pointer-coarse:after:-inset-y-1.5 any-pointer-coarse:after:-right-1 any-pointer-coarse:after:-left-0.5 hover:bg-foreground/10 active:bg-foreground/15 data-[state=open]:bg-foreground/10 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-ring";

export function menuTriggerClass(selected: boolean): string {
	const colors = selected
		? 'text-sidebar-chat-item-selected-foreground/75 hover:text-sidebar-chat-item-selected-foreground data-[state=open]:text-sidebar-chat-item-selected-foreground'
		: 'text-muted-foreground hover:text-foreground data-[state=open]:text-foreground';
	return `${menuTriggerBaseClass} ${colors}`;
}

export const mobileMenuTriggerClass =
	'ml-1 mr-2 flex shrink-0 items-center justify-center py-0 pl-1 pr-3 text-muted-foreground transition-colors hover:text-foreground active:bg-foreground/15';
const menuAnchorBaseClass =
	'sidebar-item-menu-anchor right-1 hidden md:block opacity-100 transition-opacity [@media(hover:hover)_and_(pointer:fine)]:opacity-0 [@media(hover:hover)_and_(pointer:fine)]:group-hover:opacity-100';
export const menuAnchorClass = `${menuAnchorBaseClass} [@media(hover:hover)_and_(pointer:fine)]:group-focus-within:opacity-100`;
export const workflowMenuAnchorClass = `${menuAnchorBaseClass} [@media(hover:hover)_and_(pointer:fine)]:group-has-focus-visible:opacity-100`;
export const openMenuAnchorClass =
	'opacity-100 [@media(hover:hover)_and_(pointer:fine)]:opacity-100';

const statusOverlayClass =
	'mr-7 transition-opacity [@media(hover:hover)_and_(pointer:fine)]:mr-0 [@media(hover:hover)_and_(pointer:fine)]:group-hover:pointer-events-none [@media(hover:hover)_and_(pointer:fine)]:group-hover:opacity-0 [@media(hover:hover)_and_(pointer:fine)]:group-has-[.sidebar-item-menu-anchor_[data-state=open]]:opacity-0 [@media(hover:hover)_and_(pointer:fine)]:group-has-[.sidebar-item-menu-anchor_[data-state=open]]:pointer-events-none';
export const chatRowStatusOverlayClass = `${statusOverlayClass} [@media(hover:hover)_and_(pointer:fine)]:min-w-6 [@media(hover:hover)_and_(pointer:fine)]:justify-end [@media(hover:hover)_and_(pointer:fine)]:group-focus-within:opacity-0`;
export const workflowRowStatusOverlayClass = `${statusOverlayClass} [@media(hover:hover)_and_(pointer:fine)]:group-has-focus-visible:opacity-0`;

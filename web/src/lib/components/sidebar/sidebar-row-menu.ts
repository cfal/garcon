export const menuTriggerClass =
	'inline-flex h-7 w-7 shrink-0 items-center justify-center rounded-md border border-sidebar-border/70 bg-background text-muted-foreground transition-colors hover:bg-background hover:text-foreground';
export const mobileMenuTriggerClass =
	'ml-1 mr-2 flex shrink-0 items-center justify-center py-0 pl-1 pr-3 text-muted-foreground transition-colors hover:text-foreground active:bg-accent';
const menuAnchorBaseClass =
	'sidebar-item-menu-anchor right-1 hidden md:block opacity-100 transition-opacity [@media(hover:hover)_and_(pointer:fine)]:opacity-0 [@media(hover:hover)_and_(pointer:fine)]:group-hover:opacity-100';
export const menuAnchorClass = `${menuAnchorBaseClass} [@media(hover:hover)_and_(pointer:fine)]:group-focus-within:opacity-100`;
export const workflowMenuAnchorClass = `${menuAnchorBaseClass} [@media(hover:hover)_and_(pointer:fine)]:group-has-focus-visible:opacity-100`;

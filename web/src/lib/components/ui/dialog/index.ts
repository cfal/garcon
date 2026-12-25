import Root from './dialog.svelte';
import Title from './dialog-title.svelte';
import Footer from './dialog-footer.svelte';
import Header from './dialog-header.svelte';
import Content from './dialog-content.svelte';
import Description from './dialog-description.svelte';
import Trigger from './dialog-trigger.svelte';
import Close from './dialog-close.svelte';

export { animateDialogResize, cancelResizeOnUnmount, resizeDialogOnClick } from './dialog-resize.js';

export {
	Root,
	Title,
	Footer,
	Header,
	Trigger,
	Content,
	Description,
	Close,
};

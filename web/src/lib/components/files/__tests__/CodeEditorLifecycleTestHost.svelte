<script lang="ts">
	import type { FileViewSession } from '$lib/files/sessions/file-view-session.svelte.js';
	import {
		setSurfaceFrameBridge,
		type SurfaceFrameBridge,
	} from '$lib/workspace/surface-frame-context.js';
	import CodeEditor from '../CodeEditor.svelte';
	import FileEditorStatus from '../FileEditorStatus.svelte';

	let { session, bridge }: { session: FileViewSession; bridge: SurfaceFrameBridge } = $props();
	setSurfaceFrameBridge(() => bridge);
</script>

<CodeEditor {session} />
<FileEditorStatus {session} />

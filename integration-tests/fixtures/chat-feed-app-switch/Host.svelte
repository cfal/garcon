<script lang="ts">
  import { onDestroy, onMount, tick, untrack } from 'svelte';
  import { UserMessage } from '$shared/chat-types';
  import { buildConversationFeedRenderModel } from '$lib/chat/transcript/conversation-feed-items.js';
  import { virtualItems } from '$lib/virt/virtual-list-types.js';
  import type { ConversationFeedProjection } from '$lib/components/chat/transcript/conversation-feed-projection-state.svelte.js';
  import { ConversationFeedRetentionState } from '$lib/components/chat/transcript/conversation-feed-retention-state.svelte.js';
  import { ConversationFeedVirtualController } from '$lib/components/chat/transcript/conversation-feed-virtual-controller.svelte.js';
  import type { ConversationVirtualFeedModel } from '$lib/components/chat/transcript/conversation-feed-virtual-items.js';

  let { heights, onReady }: { heights: number[]; onReady(value: unknown): void } = $props();
  let sizes = $state.raw(untrack(() => heights));
  let revision = $state(1);
  let pinned = $state(true);
  let viewportElement: HTMLDivElement | null = $state(null);
  let virtualRoot: HTMLDivElement | null = $state(null);
  const renderModel = buildConversationFeedRenderModel([]);
  const next = $derived.by((): ConversationFeedProjection => {
    const keys = sizes.map((_, index) => JSON.stringify(['surface', index]));
    const items: ConversationVirtualFeedModel['items'] = keys.map((key, index) => ({
      kind: 'transcript' as const, key,
      item: {
        kind: 'message' as const, id: `row-${index}`,
        message: new UserMessage('2026-01-01T00:00:00.000Z', `row ${index}`), index, ordinal: index + 1,
      },
      spacingAfter: 'none' as const,
    }));
    return {
      renderModel,
      model: {
        items, indexByKey: new Map(keys.map((key, index) => [key, index])),
        indexByRowId: new Map(keys.map((_, index) => [`row-${index}`, index])),
        rowIdByToolAnchorId: new Map(), rowAliasByRowId: new Map(),
        transcriptStartIndex: 0, transcriptEndIndex: items.length,
      },
      geometry: {
        surfaceIdentity: 'surface', geometryRevision: revision, keys, estimates: keys.map(() => 96),
        measurementReset: 'none', mutationKinds: new Set(), endBehavior: 'restore-if-pinned',
      },
      projectedDataRevision: revision,
    };
  });
  const initial = untrack(() => next);
  let applied = $state.raw<ConversationFeedProjection>(initial);
  const retention = new ConversationFeedRetentionState();
  const controller = new ConversationFeedVirtualController({
    get model() { return applied.model; }, get geometry() { return applied.geometry; },
    get projectedDataRevision() { return applied.projectedDataRevision; },
    get viewport() { return viewportElement; }, get virtualRoot() { return virtualRoot; },
    get visible() { return true; }, get pinned() { return pinned; }, get retention() { return retention; },
  });
  const snapshot = $derived(controller.snapshot);
  const rendered = $derived(virtualItems(snapshot, controller.renderedIndexes(snapshot)));
  $effect.pre(() => {
    const projection = next;
    untrack(() => {
      if (controller.applyProjection({ next: projection, pinned, scrollbarDragActive: false })) {
        applied = projection;
      }
    });
  });
  onMount(() => {
    let previousHeight = viewportElement!.clientHeight;
    const observer = new ResizeObserver(() => {
      const height = viewportElement!.clientHeight;
      if (height === previousHeight) return;
      previousHeight = height;
      if (pinned) controller.scrollToEnd();
    });
    observer.observe(viewportElement!);
    onReady({
      controller, viewport: viewportElement, root: virtualRoot,
      setPinned(value: boolean) { pinned = value; },
      async update() { revision += 1; await tick(); },
      async append(more: number[]) { sizes = [...sizes, ...more]; revision += 1; await tick(); },
      total: () => sizes.length,
    });
  });
  onDestroy(() => { controller.destroy(); retention.clear(); });
</script>

<div bind:this={viewportElement} class="viewport" tabindex="-1" {@attach controller.viewport}>
  <div class="content">
    <div bind:this={virtualRoot} class="sizer" style:height={`${snapshot.sizerSize}px`} style="overflow-anchor: none;" {@attach controller.sizer}>
      {#each rendered as row (row.key)}
        <div class="row" data-chat-virtual-item={row.key} data-index={row.index} style:transform={`translateY(${row.start}px)`} {@attach controller.item(row.key)}>
          <div class="body" data-chat-row-id={`row-${row.index}`} style:height={`${sizes[row.index]}px`}>message {row.index}</div>
        </div>
      {/each}
    </div>
  </div>
</div>

<style>
  .viewport { height: 100%; overflow-y: auto; overscroll-behavior-y: contain; overflow-x: hidden; position: relative; background: #111; }
  .content { display: flex; width: 100%; flex-direction: column; min-height: 100%; justify-content: flex-end; }
  .sizer { position: relative; width: 100%; }
  .row { position: absolute; inset-inline: 0; top: 0; width: 100%; }
  .body { box-sizing: border-box; border-bottom: 1px solid #444; background: #dfe8ff; color: #000; font: 12px sans-serif; overflow: hidden; }
</style>

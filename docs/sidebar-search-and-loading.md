# One sidebar for chats and workflow runs

## Intent

A person opening Garcon sees one list, with one loading state. A person searching for a run can open it directly, just like a chat. The sidebar, search dialog and **View runs** use the same identities, names and archive rules. A workflow definition still lives in the library.

## Loading and updates

Extend the existing browser `GET /api/v1/chats` response. The controller supplies one ordered list of IDs across typed chat and workflow summaries. Keep chat-only operations and the last selected chat specific to chats. Each ID occurs once, and filtering the order to chats yields the existing chat order. The controller resolves pins, manual ordering, unplaced entries and archived membership. The browser keeps local grouping, collapse, sorting and drag feedback.

Use the registry for membership, project, executor and parentage, project settings for order, and the existing lightweight workflow index for current status, activity, attention, ownership and bounded chat links. Keep list reads independent of per-run journals, transcripts, input values and results. Reuse the derived summaries, keep expensive work off the event loop and preserve all registered history, including beyond the old first page. A workspace with no runs needs no workflow storage read. Keep workflow details and library operations separate.

Publish the result together through the chat list lifecycle. Coalesce refreshes, including workflow changes during a fetch. Ignore replies for a previous account or controller. Keep the last good list during a quiet refresh, and distinguish a failed read from an empty list. Remove the workflow sidebar route, separate browser fetch and loading bar. Keep browser-only data out of executor CLI operations.

## Search

Show matching runs and chats in the same results list. Remove the **Apply** row. Clicking a result or pressing Enter on the highlighted row opens the corresponding chat or run. Escape cancels the draft. Preserve saved searches, ordinary metadata and transcript matches, keyboard navigation and touch selection. Chat-only pickers stay chat-only.

Support `workflow:`, a name fragment, a quoted exact name, and `workflow:id:<id>` with other supported filters. Search run summaries locally and keep transcript hits tied to chats. **View runs** continues to set the sidebar filter by definition ID. Deleting an item while search is open must never redirect selection to an unrelated item.

## Verification

Check mixed ordering, archived and pinned runs, parent and child rows, loading with no runs, large history, concurrent changes, reconnect and account switches. Test typed responses, the removed route, and real desktop and mobile navigation. Check that a workflow update cannot leave a stale list or require a second startup request for runs.

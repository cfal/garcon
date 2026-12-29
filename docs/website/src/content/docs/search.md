---
title: "Finding chats"
description: "Open a chat or workflow run from search, narrow the sidebar with metadata filters and search transcripts for what was actually said."
---

Use search to open a chat or workflow run, chat filters to narrow the sidebar, and transcript search to find what was actually said. Filters and transcript search are separate operations with different inputs and storage requirements.

## Open a chat or run from search

Select the search button at the top of the sidebar, or press Primary+S while a chat is active. As you type, the results list matching chats and [workflow runs](/workflows/#runs-in-the-sidebar) together. Select a result, or press Enter on the highlighted row, to open that chat or run in the main pane. The query then narrows the sidebar until you clear it. The up and down arrow keys move the highlight. Escape closes search and discards the typed query, and the sidebar keeps its current filter.

The sort menu orders results by **Best match**, **Recent activity** or **Creation time**. With [transcript search](#enable-transcript-search) enabled, a chat whose transcript matches also appears with a snippet of the match and opens at that message. Saved searches marked **Show in search dialog** appear as pills above the results.

## Filter the chat list

A query narrows the sidebar to matching chats and runs. A saved search applies its query from a pill in the sidebar or from the sidebar's **More actions** menu, and selecting a tag on a chat row adds it to the current query. The banner above the list shows the active query, and its close button clears it.

Search titles and metadata. Quote values containing spaces and use pipes for alternatives inside an operator:

```text
tag:review agent:claude|codex is:!archived
title:"release candidate"
parent:1785337200123456
project:api status:unread
```

Supported metadata operators include `title:`, `tag:`, `agent:`, `model:`, `project:`, `id:`, `parent:`, `source:`, `status:active`, `status:unread` and `is:` order groups. `is:!archived` excludes archived chats. Repeated tag groups combine constraints; a pipe inside one group offers alternatives.

Save useful filters for repeated work instead of rebuilding them. Invalid operator values should be corrected, not assumed to be ignored. `is:` accepts `pinned`, `normal` or `archived`, optionally prefixed by `!` to exclude that group.

Use `created-before:`, `created-after:`, `updated-before:` and `updated-after:` for time boundaries. Values accept a calendar date (midnight UTC) or a full timestamp with seconds and an explicit timezone:

```text
tag:review created-after:2026-10-01 updated-before:2026-10-20T12:00:00Z
```

See the [CLI search reference](/cli-reference/#search-and-chat-history) for phrase, word, literal and prefix query modes, sort order, pagination and bounded result reading.

## Find workflow runs

[Workflow runs](/workflows/#runs-in-the-sidebar) share the list and accept the same queries. `workflow:` matches every run, `workflow:release` matches runs whose name contains that text, `workflow:"Release notes"` matches runs with that exact name, and `workflow:id:<id>` matches one saved workflow by its stable identity across renames and revisions. Add `is:archived` to include archived runs.

`title:`, `project:`, `status:`, `is:`, `id:` and the time filters apply to runs as well, and plain text matches a run by its name and project path. `parent:` matches chats and runs under a chat. `tag:`, `agent:`, `model:` and `source:` match chats only. Transcript hits belong to chats, so a run appears when its own summary matches. **View runs** in Workflows sets the sidebar filter to the runs of one saved workflow. Clear the search to restore the combined list.

## Enable transcript search

Open **Settings > Server > General** and enable transcript search. It is off by default. Indexing retained content can take time; check progress and failed or unsupported entries before concluding a phrase is absent.

Search supports phrases, word matching and literal queries, with relevance or time-based ordering. Results point into durable transcript positions rather than merely opening a chat at the latest message.

Transcript search splits text at spaces and punctuation, so in Chinese and Japanese each unbroken run of characters counts as one word. A search of three or more characters finds the runs that start with it. A shorter or quoted search finds only runs that match it exactly.

Disabling transcript search removes its index. This does not delete chats or provider-native history. Clearing or deleting transcript content also changes what can be found in future searches.

## Search from the CLI

Run against the intended controller configuration:

```sh
garcon-cli --runtime controller transcript-search enable
garcon-cli --runtime controller transcript-search status --json
garcon-cli --runtime controller search '"version bump"' --json
garcon-cli --runtime controller read <chat-id> <ordinal> -B 5 -A 5 --transcript-view-id <view-id>
```

Use the returned chat ID, ordinal and transcript view ID to read bounded context. Retained search results may report incomplete or truncated coverage. Absence from an incomplete index is not proof that an operation never happened.

Use `parent:<id>` for direct delegated children and `source:<id>` for direct forks and handoffs shown in [Chat Map](/chat-map/). For durable work records, use the separate [ticket filters](/tickets/).

---
title: "Finding chats"
description: "Find Garcon chats with metadata filters and transcript search, inspect indexed results and restore archived conversations."
---

Use chat filters to narrow a collection and transcript search to find what was actually said. These are separate operations with different inputs and storage requirements.

## Filter the chat list

Search titles and metadata in the sidebar. Quote values containing spaces and use pipes for alternatives inside an operator:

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

[Workflow runs](/workflows/#runs-in-the-sidebar) share the list. Use `workflow:` for every run, `workflow:"Release notes"` for the runs of one saved workflow, or `workflow:id:<id>` for its stable identity across renames and revisions. Add `is:archived` to include archived runs.

See the [CLI search reference](/cli-reference/#search-and-chat-history) for phrase, word, literal and prefix query modes, sort order, pagination and bounded result reading.

## Enable transcript search

Open **Settings > Server > General** and enable transcript search. It is off by default. Indexing retained content can take time; check progress and failed or unsupported entries before concluding a phrase is absent.

Search supports phrases, word matching and literal queries, with relevance or time-based ordering. Results point into durable transcript positions rather than merely opening a chat at the latest message.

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

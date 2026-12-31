---
title: "Snippets and variables"
description: "Save reusable prompts, expand arguments and time variables, and use the same snippets in chats and scheduled work."
---

Snippets insert reusable, editable text into a prompt. They differ from preambles: insertion changes the draft you can inspect, rather than applying instructions at a conversation boundary.

## Save and insert

Open **Snippets** from More actions. Choose a short name, template and optional default arguments. Insert with the picker, the inline trigger (default `;;`), or `/snippet <short-name> [arguments]` (`/s <short-name> [arguments]` is an alias). The short name is required. Named preambles also appear in the shared picker.

In chat, type `/s amp` or choose a script with `;;` to add it to your draft. Use the snippet button to pick several scripts without closing the list. Snippets and text preambles still insert editable text. Scheduled prompts and Shell do not offer scripts.

For example, save a review template:

```text
Review {{arguments}} in {{project_path}}.
Prioritize correctness, failure cases and missing tests.
Do not change files. Report findings with file references.
```

Supply arguments through the picker and inspect the expanded draft before sending. Insertion does not itself launch an agent or validate a shell command.

## Template variables

| Variable | Meaning |
| --- | --- |
| `{{arguments}}` | Supplied arguments or saved defaults |
| `{{project_path}}` | Authoritative target project path |
| `{{chat_id}}` | Destination chat identity |
| `{{current_date}}` | UTC date, `YYYY-MM-DD` |
| `{{current_date_local}}` | Controller-local date, `YYYY-MM-DD` |

Ordinary insertion resolves dates immediately. Runtime-looking text inside argument/path values stays literal rather than being recursively interpreted. `{{current_time}}` is not supported.

## Scheduled prompts

The scheduled prompt editor supports Insert Snippet and the inline trigger. Arguments and the target project path expand during insertion; chat ID and date tokens remain active until each dispatch. The body and custom chat title use the same dispatch instant.

Saving stores the expanded editable text, not a live reference. Later snippet edits do not rewrite existing schedules. To defer dates correctly, insert through the schedule editor rather than expanding an ordinary draft first.

## Shell and notes

Automatic slash/snippet interpretation is disabled for Shell's literal input, but explicit insertion remains available as an authoring action. Inspect every inserted command before submitting. The snippet system is not shell-aware escaping or safety validation.

Templates and arguments are each limited to 32,000 characters; expanded snippets are limited to 64,000. Change the inline trigger in **Settings > App > Behavior** if it conflicts with your normal text.

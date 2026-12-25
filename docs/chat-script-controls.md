# Script permissions in chats

## Defaults and authority

Use Privileged as the built-in Script preset for Local and new executors. Use it for existing executors without saved Script rules, including machines configured before executor rules existed. Keep the level of rules saved by an earlier version. Turn an earlier custom set into the preset that matches its rule for starting chats, and let a chat follow its executor if that rule was Allow. Preserve scope and CLI settings, except that the CLI defaults of v0.5.1 reset to Off. A malformed rule set stays denied. Privileged allows all Script actions within the selected scope. Keep remote CLI defaults independent. CLI Privileged includes the Admin actions except Workspace maintenance and clears Allow executor administration.

A chat follows its executor by default. A person can narrow the allowed actions for that chat, change them later or return to following the executor. Evaluate the most restrictive combination of live executor rules, immutable launch restrictions, the editable chat choice and the turn profile. Deny takes precedence over Ask, then Allow. Keep provider mode, executor scope, CLI access and administration independent. Re-evaluate on subsequent operations and invalidate stale approvals when authority changes. Moving a chat retains its restriction under the destination’s rules.

## Interaction

Use the same Script picker in the existing composer, its overflow menu and New Chat. Show the current selection with an accessible name and a tinted icon that works in the app’s themes. Offer Use executor settings, Off, Read-only, Standard, Privileged and Custom. Choosing Custom opens a per-action dialog with the effective limits visible. A saved choice never grants access above those limits. Cancelling leaves the previous selection intact. Save the New Chat choice with the initial request so the first turn observes it. Guard stale replies on rapid chat and executor switches. Preserve a selected restriction when switching executors in New Chat. Check it against the destination's current rules before sending. While New Chat rechecks the rules, keep the Custom dialog open and disable Save. Preserve unsaved edits when the limits are unchanged, including after unrelated settings updates. Discard an unsaved edit if the limits change.

## Storage and contract

The editor shows the maximum for an interactive turn. An unattended turn can have tighter limits. Check those limits at execution and keep them out of the saved chat choice. A workflow retry and a pending Script fork must account for the source chat's restrictions when checking whether its permissions have changed.

Keep each edit tied to the policy revision the person saw when opening the picker. If the rules change during editing, reload them before accepting a new choice. Wait for a pending restriction on the source chat before sending, queuing, steering, forking or handing off. Keep the draft editable and prevent duplicate submissions during the wait. If the save fails, the user switches chats or the draft changes, cancel the pending composer submission and leave both chats’ drafts intact. A sidebar or transcript fork always follows its own source chat, even when another chat has focus.

Keep launchScriptRestriction separate in chats.json. Add the optional chatScriptPermissions setting as a preset string or a Custom object containing only `rules`, omitted when inheriting. Use the current per-chat Script policy endpoint for reading and writing, including the current ownership, view and policy revision on edits. Return the saved selection, the maximum allowed rules and the effective policy together. Keep edits browser-only. Preserve the existing Script invalidation events.

---
title: "Continue a chat with another agent"
description: "Switch from Claude Code to Codex in the same chat, check when the change takes effect and configure compaction for long conversations."
---

Switch agents when you want one agent to pick up where another left off. Garcon keeps the chat and its transcript. The next agent starts a fresh provider session with the history Garcon carries forward. Keep the same executor and project folder to work on the same files, including uncommitted edits.

## Trace a failure with Claude Code and fix it with Codex

1. Choose a project on an executor where [both agents are available](/agents/). Start a Claude Code chat and give it the failing test command. For example, “Run `bun test tests/parser.test.ts`. Trace the failure to its cause and explain what needs to change. Leave the files untouched.”
2. When the turn finishes, open the model selector in the same chat’s composer. Choose **Codex** and a model. Check the executor, project folder and permission mode before sending work.
3. Look for **Continued from Claude under Codex** in the transcript. An idle chat can switch immediately without sending a message. If you see **Your next message switches this chat to Codex**, the switch is pending. Send the next prompt to apply it or choose **Cancel agent switch** to stay with Claude.
4. Ask Codex, “Verify the diagnosis above. Add a regression test that fails before the fix, fix the cause and rerun the parser tests. Report the commands and results.”
5. Open [Git Workbench](/git/#inspect-and-compare) to review the test and implementation together. Rerun the test in the project terminal.

If an immediate or pending switch would widen the permission mode (such as leaving **Plan Mode**, moving into **Accept Edits**, **Manual Bypass** or **Bypass Permissions**, or escalating from **Manual Bypass** to **Bypass Permissions**) or carry either bypass mode to a changed destination—and you have not already explicitly chosen that mode for the exact target—Garcon asks you to **Review permissions** before applying or queueing the switch.

## Switch in a long chat

Garcon skips summarization when the complete history it can carry fits within **100,000 estimated tokens**. Longer histories require successful compaction. Garcon keeps up to three recent turns alongside the summary. When a single turn is too large, Garcon summarizes the available history and keeps a shorter excerpt that prioritizes your latest request and recent results. The full transcript stays in the chat.

In **Settings > Server > Automation**, turn on **Enable agent switch compaction**. Choose a **Compaction model** that can process the project content and select a **Compaction model context window** the model supports (200,000, 500,000 or 1,000,000 tokens). Garcon uses up to 75% of that window for input, leaving room for the response and provider overhead.

If compaction fails, Garcon leaves the new session unstarted. Check that the compaction model is available. If the summary request exceeds its context window, shorten your next instruction or choose a larger window supported by the model. If you already selected a new agent, that selection stays in place.

## Choose how to continue

| Goal | Action | Result |
| --- | --- | --- |
| Change agents | Select another agent and model in the composer | Same chat, fresh agent session with carried history |
| Reduce context in the current session | Use [`/compact`](/slash-commands/#compaction-and-handoff) | Native compaction where supported |
| Start a separate continuation | Send [`/handoff <prompt>`](/executors/handoffs/#continue-in-a-new-chat) | New chat with compacted context |
| Run on another machine | [Select an executor and confirm the project folder](/executors/handoffs/#move-a-chat-to-another-executor) | Same chat on a machine where you’ve prepared the checkout and credentials |
| Export context | Use [`garcon-cli handoff <chat-id> --output handoff.xml`](/cli-reference/#handoff-artifacts) | Writes a bounded XML artifact and leaves the chat unchanged. Omit `--output` to write XML to stdout. |

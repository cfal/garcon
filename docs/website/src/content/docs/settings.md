---
title: "Settings reference"
description: "Locate browser-local interface preferences and server settings for providers, automation, notifications, GitHub and executors."
---

App preferences apply to the current browser. Most Server settings are shared across clients, but browser notifications are local to each browser. Use the search field to locate a setting by its label. It also finds Script rules, executor administration and executor names, and opens the matching control.

## App

| Section | Controls |
| --- | --- |
| Appearance | Language, theme, typography and workspace presentation |
| Behavior | Allow direct chats (off by default), task completion sound and file recovery |
| Shortcuts | Keyboard bindings, composer send/steer preferences and command reference |

Garcon follows your browser's language and uses English when it has no translation for it. To choose a language yourself, use **Appearance > Language** or the menu on the sign-in page. The page reloads and unsent attachments are lost. Agent replies, tool names and error details stay in their original language.

Changing an App preference on your laptop does not configure a phone or another browser profile. Clearing site data can remove these preferences and local recovery drafts.

Use the gear in a file, workflow, preamble or scheduled prompt editor to change font size and Vim mode across editors. Text preambles and scheduled prompts share separate word wrap and line number settings. By default, text wraps and line numbers are hidden. Python preambles use the code settings.

## Server

| Section | Controls |
| --- | --- |
| Providers | Claude Code, Codex and Google Antigravity sign-in, custom profiles, [proxies](/providers/#provider-proxies), models and executor assignments |
| Authentication | Log out, change username or password |
| Other Agents | Executor-specific status and configuration for other native integrations |
| General | Transcript search, pinned insertion behavior, hidden Bash display patterns and app title |
| Automation | Automatic titles, agent-switch compaction, commit messages, prompt refinement and ticket-chat template |
| Notifications | [Browser notifications](/notifications/#browser-notifications) for this browser and Telegram setup |
| GitHub | [GitHub CLI status](/pull-requests/#check-github-cli-status) for each executor |
| Executors | Machine connections, availability, and [Script and CLI rules](/permissions/#script-rules) for each machine and for new executors |
| Browser | Defaults and site rules for agent access, uploads and downloads in executor browser tabs |

Preambles, Snippets and Scheduled prompts are separate entries in the sidebar's More actions menu, not hidden Settings tabs.

## Generation placement

One-shot preferences can select an executor, agent, provider, model and effort. Auto generation uses Local. An explicitly selected remote generation model does not move the underlying repository operation: a commit message can be generated on B while Git stays on A.

Unavailable executor/model selections require repair. Do not assume Garcon will silently send the task to another provider. Title generation and refinement can send prompt or project-related text to the configured model, including the first Shell command or note when automatic titles are enabled.

## Account changes

Changing username or password requires the current password. Successful changes retain the submitting tab while revoking prior browser tokens; other devices may need to sign in again. Logout affects the current browser session and its shared tabs, not every device or running process.

Read [security](/security/) before exposing the controller remotely or enabling powerful worker CLI grants.

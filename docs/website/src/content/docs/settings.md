---
title: "Settings reference"
description: "Locate browser-local interface preferences and server settings for providers, automation, notifications, GitHub and executors."
---

App preferences apply to the current browser. Most Server settings are shared across clients, but browser notifications are local to each browser. Use the search field to locate a setting by its label.

## App

| Section | Controls |
| --- | --- |
| Appearance | Theme, typography and workspace presentation |
| Behavior | Allow direct chats (off by default), task completion sound and file recovery |
| Shortcuts | Keyboard bindings, composer send/steer preferences and command reference |

Changing an App preference on your laptop does not configure a phone or another browser profile. Clearing site data can remove these preferences and local recovery drafts.

## Server

| Section | Controls |
| --- | --- |
| Providers | Claude Code, Codex and Google Antigravity sign-in, custom profiles, [proxies](/providers/#provider-proxies), models and executor assignments |
| Authentication | Log out, change username or password |
| Other Agents | Executor-specific status and configuration for other native integrations |
| General | Transcript search, pinned insertion behavior, hidden Bash display patterns and app title |
| Automation | Automatic titles, agent-switch compaction, commit messages, prompt refinement and ticket-chat template |
| Notifications | [Browser notifications](/notifications/#browser-notifications) for this browser and Telegram setup |
| GitHub | Executor GitHub CLI status and connected PR-review repositories |
| Executors | Machine connections, availability and links to host permissions |
| Permissions | [Script permissions](/permissions/#script-permissions) and profiles, per-executor workspace reads, CLI access and management, and remote CLI defaults |
| Browser | Defaults and site rules for agent access, uploads and downloads in executor browser tabs |

Preambles, Snippets and Scheduled prompts are separate entries in the sidebar's More actions menu, not hidden Settings tabs.

## Generation placement

One-shot preferences can select an executor, agent, provider, model and effort. Auto generation uses Local. An explicitly selected remote generation model does not move the underlying repository operation: a commit message can be generated on B while Git stays on A.

Unavailable executor/model selections require repair. Do not assume Garcon will silently send the task to another provider. Title generation and refinement can send prompt or project-related text to the configured model, including the first Shell command or note when automatic titles are enabled.

## Account changes

Changing username or password requires the current password. Successful changes retain the submitting tab while revoking prior browser tokens; other devices may need to sign in again. Logout affects the current browser session and its shared tabs, not every device or running process.

Read [security](/security/) before exposing the controller remotely or enabling powerful worker CLI grants.

---
title: "Terminals"
description: "Open interactive terminals on Local or remote executors and understand shell credentials, working directories and terminal lifetime."
---

Terminals are interactive shells on an executor. Use them for tests, builds, login flows and commands that need a real terminal rather than a single Shell chat submission.

## Open a terminal

Open Terminal from a workspace window's add menu or the terminal launcher. Select the host, and confirm the target label before typing. A remote terminal runs with the worker account's privileges and installed tools.

On a phone, choose **Open Terminal** in the chat menu. It returns to a running terminal on the chat's executor, or starts one there in the chat's directory. To start a terminal on another host, use **+** in the terminal toolbar.

Place the terminal beside the chat or Git view. Use multiple terminals for separate long-running jobs, while keeping their machine and directory labels visible. Terminal sessions are not coding-agent turns and do not use an API provider model.

## Configuration and credentials

On Unix hosts, the executor running the terminal uses `GARCON_TERMINAL_SHELL`, falling back to `SHELL` and then `/bin/bash`. Set the variable in the controller environment for managed Local and separately in each remote worker's environment. Windows executors use `powershell.exe`.

A Docker terminal sees the container's filesystem and toolchains; install missing language runtimes in the image instead of assuming the host's tools are available.

Provider and Git logins performed in a terminal belong to that execution account. Do not paste a controller connection credential into an agent-visible command or transcript. Worker-side CLI access requires its separate [executor CLI permissions](/permissions/#keep-boundaries-explicit).

## Lifecycle

Closing a view, disconnecting a browser, logging out, stopping an agent and terminating a terminal process are different actions. Browser authentication loss detaches subscriptions; it does not promise to stop admitted work or shell processes.

A remote terminal can survive a controller restart while its worker survives. A worker restart loses its live PTYs. Do not use terminal scrollback as the only record of a critical job; save logs where the job runs and inspect process state after reconnecting.

## Shell chat or terminal?

Choose a terminal for interactive tools, persistent shell variables and live output. Choose [Shell chat](/shell/) for recorded command/result turns, fresh per-command processes and plain or Markdown notes. Shell chats retain confirmed working directory, not a complete interactive shell environment.

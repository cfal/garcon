---
title: "Providers and models"
description: "Configure native logins and API provider profiles, select endpoint protocols, enable Direct Chat and discover model inventories."
---

Agent and model selection is executor-specific. First choose where work runs, then choose an integration and a model available on that machine.

## Native agents

Garcon integrates Claude Code, Codex, Google Antigravity, Cursor Agent, OpenCode, Amp, Factory Droid and Pi. Keep their CLIs, credentials and native configuration on the executor account that runs them. Garcon's live catalog is authoritative for models, effort settings, permission modes, images, forking and steering.

Claude Code, Codex and Google Antigravity login flows are in **Settings > Server > Providers**. **Other Agents** covers the other integrations. A supported CLI subscription can be used where that CLI permits it; Garcon does not replace the provider's billing or authentication rules.

Not every integration supports custom endpoints or every control. For example, Claude uses Anthropic Messages-compatible endpoints; Codex requires Responses API support. Do not select a Chat Completions-only endpoint for Codex.

## Custom providers

Under **Providers**, add an Anthropic Messages or OpenAI-compatible profile. A profile describes a concrete account, endpoint configuration and model inventory, not merely a provider brand. Presets include Ollama, OpenRouter, Gemini, Fireworks, Together, Alibaba Cloud and Z.AI.

Enter the endpoint and credentials, choose the intended executors, test from the selected machine, fetch models and save. Discovery results are draft data until saved. Use separate profiles for separate accounts or machine-specific inventories.

Read [executor assignments](/executors/providers/) before sharing a profile across machines. `localhost` in an endpoint always means the executor making the request.

## Direct Chat

Enable Direct Chat in **Settings > App > Interface** when you want model-only conversations through Anthropic Messages, OpenAI Responses or Chat Completions. Direct chats keep a project binding and can receive explicitly supplied context, but have no coding-agent filesystem tools.

Do not describe Direct Chat as an isolated or context-free model: mentions, preambles and your messages can still disclose project content. Use an agent integration when the task needs tool execution.

## Claude context windows

Claude Code requires version 2.1.238 or newer. A model ID ending in `[Nk]`, with integer N from 100 through 1000, configures a per-chat auto-compaction window in thousands of tokens. The cap should reflect the supported input limit, not input plus output. Custom provider inventories must include the exact annotated ID.

Existing `[1m]` IDs retain Claude's native compaction policy. Numeric annotations and startup-only changes have specific session behavior; consult the linked source reference rather than assuming every model change is a hot swap.

## A model is missing

Check the selected executor, its readiness, native login, provider assignment, endpoint protocol and saved model inventory. Refresh discovery on that machine. A model listed on Local is not automatically available on a remote executor. Use [local models](/local-models/) for Ollama-specific checks.

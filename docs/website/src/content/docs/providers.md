---
title: "Providers and models"
description: "Configure native logins and API provider profiles, select endpoint protocols, enable Direct Chat and discover model inventories."
---

Agent and model selection is executor-specific. First choose where work runs, then choose an integration and a model available on that machine.

## Native agents

Garcon integrates Claude Code, Codex, Google Antigravity, Cursor Agent, OpenCode, Amp, Factory Droid, Vercel fx and Pi. Keep their CLIs, credentials and native configuration on the executor account that runs them. Garcon's live catalog is authoritative for models, effort settings, permission modes, images, forking and steering.

Claude Code, Codex and Google Antigravity login flows are in **Settings > Server > Providers**. **Other Agents** covers the other integrations. A supported CLI subscription can be used where that CLI permits it; Garcon does not replace the provider's billing or authentication rules.

Not every integration supports custom endpoints or every control. For example, Claude uses Anthropic Messages-compatible endpoints; Codex requires Responses API support. Do not select a Chat Completions-only endpoint for Codex.

[Vercel fx](/agents/#vercel-fx) uses the executor’s native fx profile. Configure connections in fx itself. Garcon checks sign-in and lists models from the executor’s working directory. Project-specific fx settings can select a different connection when a chat starts.

## Custom providers

Under **Providers**, add an Anthropic Messages or OpenAI-compatible profile. A profile describes a concrete account, endpoint configuration and model inventory, not merely a provider brand. Presets include Ollama, OpenRouter, Gemini, Fireworks, Together, Alibaba Cloud and Z.AI.

Enter the endpoint and credentials. Under **Available on**, select the allowed executors. New profiles start with **Local** selected, so clear it for remote-only use. Choose **Test from** separately to test the endpoint and fetch models, then save. Discovery results are draft data until saved. Use separate profiles for separate accounts or machine-specific inventories.

Read [executor assignments](/executors/providers/) before sharing a profile across machines. `localhost` in an endpoint always means the executor making the request.

## Provider proxies

For a native login, open **Configure proxy** under the sign-in controls in **Providers** or on the **Other Agents** card. This changes the agent on the selected executor. For a custom profile, choose **Edit > Configure proxy**, then **Apply** and **Save**. The profile policy applies across assigned executors, even when a native CLI uses the profile.

| Mode | Behavior |
| --- | --- |
| Inherit | Use the executor's proxy environment. This is the default. |
| Direct | Clear proxy variables for the agent and bypass proxies for direct API calls. |
| Custom | Enter an HTTP proxy origin such as `http://proxy.example:3128` for HTTP or HTTPS destinations. Leave a scheme blank to connect directly. |

Custom proxies use CONNECT for HTTPS destinations. Omit credentials and paths. The default bypass list is `localhost,127.0.0.1`. Existing agent processes keep their launch environment. Tools they start may inherit it.

OpenCode offers only **Inherit**. It runs in a shared background service that Garcon cannot set a proxy for, so the service's own proxy settings apply. Every OpenCode turn fails while **Direct** or **Custom** is stored. If one of them is left over from an earlier version, open **Configure proxy** and save to reset it.

**Test** and **Fetch models** protect saved keys when the draft proxy differs. Verify the route before saving or supply an explicit key for the test. A proxy can read unencrypted HTTP traffic.

## Direct Chat

Direct Chat is off by default. Turn on **Settings > App > Behavior > Allow direct chats** for model-only conversations through Anthropic Messages, OpenAI Responses or Chat Completions. Direct chats keep a project binding and can receive explicitly supplied context, but have no coding-agent filesystem tools.

Mentions, preambles and messages can still send project content to the model. Use an agent integration when the task needs tool execution.

## Claude context windows

Claude Code requires version 2.1.238 or newer. A model ID ending in `[Nk]`, with integer N from 100 through 1000, configures a per-chat auto-compaction window in thousands of tokens. The cap should reflect the supported input limit, not input plus output. Custom provider inventories must include the exact annotated ID.

Existing `[1m]` IDs retain Claude's native compaction policy. Start a new session to verify a changed window.

## A model is missing

Check the selected executor, its readiness, native login, provider assignment, endpoint protocol and saved model inventory. Refresh discovery on that machine. A model listed on Local is not automatically available on a remote executor. Use [local models](/local-models/) for Ollama-specific checks.

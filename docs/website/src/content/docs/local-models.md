---
title: "Local models"
description: "Connect Ollama to Garcon, discover and save local models, and resolve endpoint reachability from the selected executor."
---

Garcon uses local models through compatible API providers. The model server must be reachable from the executor running the agent, which may be different from the controller or browser machine.

## Prepare Ollama

On the execution machine, start Ollama and pull a model:

```sh
ollama pull llama3.1:8b
curl http://localhost:11434/api/tags
```

The second command should list available models. Install and configure Ollama separately; assigning a Garcon provider does not install it or download model weights.

## Add the provider

1. Open **Settings > Server > Providers**.
2. In Custom Providers, choose Add provider, then **Add Ollama** in the appropriate protocol section.
3. Under **Available on**, select the executors that may use this provider. **Local** starts selected. For a remote-only setup, clear **Local** and select the intended worker.
4. Use `http://localhost:11434` for Anthropic Messages, or `http://localhost:11434/v1` for OpenAI-compatible access. Change the host when Ollama runs elsewhere.
5. Leave the key blank for an unauthenticated local Ollama instance. Set **Test from** to the machine that should contact Ollama, then fetch models and save. **Test from** controls testing and discovery only. It leaves the assignments unchanged.

Garcon reads Ollama's model inventory from the selected executor and labels local models `(local)`. Claude Code and Direct Chat can use the Anthropic route; Codex and Direct Chat can use compatible OpenAI routes. Codex requires Responses API support.

## Select and maintain models

Create the chat on an assigned executor and select the model under that provider. A chat cannot switch between local and cloud models mid-session; start a new chat for that change.

After pulling another model, Fetch models again and save the inventory. For several machines with different model sets, use separate profiles. Sharing one profile means sharing its saved model list as well as endpoint configuration.

## Troubleshooting

- **Connection refused:** run the `curl` check on the executor, not only on your browser machine.
- **Requests reach a proxy:** check the [provider proxy](/providers/#provider-proxies) and include the Ollama host in its bypass list.
- **Model absent:** verify assignment, refresh the provider's saved inventory, and choose the correct protocol/integration.
- **Works on host, not in Docker:** `localhost` inside the container is the container. Configure a reachable address and appropriate network policy.
- **Unexpected cloud traffic:** local inference does not automatically change title generation, prompt refinement or other configured one-shot models. Review those preferences in **Automation**.

Using a local endpoint is a routing choice, not a blanket promise that every configured feature runs offline.

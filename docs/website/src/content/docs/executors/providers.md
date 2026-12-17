---
title: "Credentials across machines"
description: "Assign controller-owned API profiles to executors, configure native logins on each machine and understand credential disclosure."
---

Custom provider configuration is stored on the controller, but availability is explicitly assigned to executors. Native agent logins remain on the machine running the agent.

## Configure and assign a profile

1. Open **Settings > Server > Providers**.
2. Add or edit a custom provider with the correct protocol, endpoint URL, credentials and model inventory.
3. Under **Available on**, select the allowed executors. Clear the preselected **Local** for a new remote-only profile.
4. Set **Test from** separately to the intended executor. Run **Test** or **Fetch models**, then save.
5. Create a chat on that executor and select the assigned provider and exact model.

No assignment means unavailable, not "inherit Local's configuration." A saved profile can be assigned to several machines when its account, URL, headers and model list should be identical. Use separate profiles when those values differ.

## Understand address resolution

`localhost`, DNS, private addresses, outbound IP and TLS trust belong to the executor making the request. A profile pointing at `http://localhost:11434` reaches each selected worker's own Ollama instance. Assigning it does not tunnel network traffic or copy a model onto a machine.

A shared [provider proxy](/providers/#provider-proxies) also runs under the executor’s network settings. With **Inherit**, the same profile may take different routes on different machines.

Saved model discovery belongs to the shared profile. Fetching and saving a model list changes what every assigned executor sees. If inventories differ by machine, use separate profiles rather than repeatedly overwriting one shared list.

## Credentials and shared changes

The controller resolves assigned credentials for the authenticated worker when execution needs them. Treat a released key as disclosed to that worker's OS account. Removing an assignment prevents future authorized use; it cannot erase a key already obtained. Rotate credentials at the provider after a compromise.

Editing a shared profile affects all assigned executors. Rotate a key in the same profile when keeping the same account; create a separate profile for a different account or destination. Review affected chats, schedules and generation settings before deletion.

## Unavailable selections

Unassignment leaves existing saved selections visible but unavailable. It does not silently select a different account or native login. Repair the chat's provider/model selection or restore the assignment. Queued work rechecks eligibility when it starts.

Offline executors can still have their assignments edited. Readiness and reachability are separate from configuration. A successful Save does not prove that the remote endpoint responds.

For local models, see [Ollama and local endpoints](/local-models/). For executor grants, see [connection setup](/executors/connect/#cli-grants).

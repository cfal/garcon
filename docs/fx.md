# Vercel fx

Garcon runs [Vercel Labs' fx](https://github.com/vercel-labs/fx) as a native coding agent on the executor selected for the chat. Each session uses `fx acp` over stdio. This is the coding agent, not the unrelated JSON viewer also named `fx`.

## Setup

1. Install [fx v0.0.20](https://github.com/vercel-labs/fx/releases/tag/v0.0.20) for the executor's platform. Upstream publishes Linux and macOS binaries for x86_64 and arm64, but no native Windows binary. Garcon's [official container](docker.md) includes the binary; configure it inside the executor container.
2. In the executor user's shell, run `fx login` or configure a native fx model connection. To check the sign-in status and model catalog that Garcon sees, run `fx status --json` and `fx models --json` from the executor process’s working directory. Chat sessions run in the project directory, where workspace-specific fx settings can select a different connection or model. For a remote executor, signing in on the controller does not sign the worker in.
3. Select **Vercel fx** when starting a chat on that executor. Set `GARCON_FX_BINARY` on the executor if `fx` on its PATH isn't the coding agent.

Garcon uses the executor's fx profile and native model catalog. It does not edit the user's fx settings, copy sign-in credentials to another executor, install the binary automatically, or configure Garcon-managed endpoint profiles for fx. A connection configured in fx itself works independently of Garcon's endpoint settings.

Vercel fx supports interactive chats. Choose an agent with one-shot generation support in **Settings > Server > Automation** for chat titles, agent switch compaction, commit messages and prompt refinement.

## Sessions

- A normal chat starts in fx's `ask` mode. Actions requiring approval arrive as Garcon permission requests; "allow for this session" is not a global preference. Existing native permission rules still apply.
- Prompts and mid-turn steering are text-only. Garcon does not offer image attachments for fx because the native catalog does not establish which models accept them.
- Choosing **Default** restores the model fx reported when the executor last opened a new session for this project and provider. After an executor restart, a resumed chat keeps its saved model until the executor learns that default from a new session or you select a specific model.
- Stop cancels the current native turn. Resume continues the existing native session; reconnecting does not resend an interrupted prompt.
- Stop waits behind an in-flight steering request. If fx has not acknowledged it within 15 seconds, Garcon reports that delivery is unknown and does not retry the steer. Stop can then cancel the turn. As with other providers, a new message you send after an interruption can include the earlier unanswered inputs as context.
- Garcon reports a native refusal or token/turn limit as a failed turn and keeps any output already received. In some cases fx retains an error report as ordinary assistant text and ends the turn normally. Garcon preserves that report; it does not infer failure from the wording of a message.
- Opening a Garcon chat reads its Garcon transcript. **Reload from native history** explicitly imports the bound fx session. Reload requires fx v0.0.20 because it uses that release's history paging format. Other versions may support live chat while Reload is unavailable. Close an external fx process that owns the session before retrying a busy Reload. The Garcon transcript is replaced only after a complete read. During that read, fx itself can write a snapshot and migrate its native side files.
- **Forks use Garcon's transcript, not a copy of the fx session.** The native CLI can copy a session, but v0.0.20 has no supported way to remove that copy if seeding or registering the new chat fails. Garcon does not run `fx session fork` or delete files from the native session store.

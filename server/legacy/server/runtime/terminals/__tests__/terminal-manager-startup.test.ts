import { expect, spyOn, test } from "bun:test";
import type { TerminalAuthority, TerminalPeer } from "@garcon/server-agent-interface";
import type { IPty } from "bun-pty";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { TerminalStreamServerMessage } from "../../../../../../common/terminal.js";
import { TerminalManager } from "../terminal-manager.js";

test("retains output and exit emitted in the PTY spawn microtask", async () => {
  const bunPty = await import("bun-pty");
  const projectBasePath = await mkdtemp(join(tmpdir(), "garcon-terminal-startup-"));
  const manager = new TerminalManager({ projectBasePath });
  const principal = { key: "local", expiresAtMs: null } satisfies TerminalAuthority;
  const prompt = "synthetic$ ";
  let emitted = false;
  const spawn = spyOn(bunPty, "spawn").mockImplementation(() => {
    const data: Parameters<IPty["onData"]>[0][] = [];
    const exit: Parameters<IPty["onExit"]>[0][] = [];
    queueMicrotask(() => {
      emitted = true;
      for (const listener of data) listener(prompt);
      for (const listener of exit) listener({ exitCode: 7 });
    });
    return {
      pid: 1,
      cols: 80,
      rows: 24,
      process: "synthetic",
      onData(listener) {
        data.push(listener);
        return { dispose() {} };
      },
      onExit(listener) {
        exit.push(listener);
        return { dispose() {} };
      },
      write() {},
      resize() {},
      kill() {},
    } satisfies IPty;
  });
  try {
    const { terminal } = await manager.create(principal, {
      requestId: "startup",
      requestedInitialWorkingDirectory: null,
    });
    const messages: TerminalStreamServerMessage[] = [];
    const peer = {
      connectionId: "browser",
      ownedTerminalIds: new Set<string>(),
      sendTerminalMessage: (message) => { messages.push(message); },
    } satisfies TerminalPeer;
    manager.attach(principal, peer, {
      type: "terminal-attach",
      terminalId: terminal.terminalId,
      clientId: "browser",
      afterSequence: 0,
      intent: "restore",
    });
    expect(spawn).toHaveBeenCalledTimes(1);
    expect(emitted).toBe(true);
    expect(messages).toMatchObject([{
      type: "terminal-attached",
      terminal: { latestOutputSequence: 1, processStatus: "exited", exitCode: 7 },
      replay: [{ sequence: 1, data: prompt }],
    }]);
  } finally {
    spawn.mockRestore();
    manager.shutdown();
    await rm(projectBasePath, { recursive: true, force: true });
  }
});

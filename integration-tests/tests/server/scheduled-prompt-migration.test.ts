import { describe, expect, test } from "bun:test";
import { readFile, readdir, stat, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { seedCurrentWorkspace } from "../../support/current-workspace.js";
import { withIntegrationFixture } from "../../support/integration-fixture.js";

const CREATED_AT = "2026-01-01T00:00:00.000Z";
const INTERVAL_DAYS = [14, 14, 21, 7, 1];

function legacyScheduledPrompt(index: number, intervalDays: number) {
  return {
    id: `scheduled-${index}`,
    schedule: {
      type: "recurring",
      intervalDays,
      nextRunAt: `2099-0${index + 1}-01T09:00:00.000Z`,
      endAt: null,
    },
    target: {
      type: "existing-chat" as const,
      chatId: "1000000000000000",
      busyBehavior: "queue" as const,
    },
    prompt: `Run scheduled prompt ${index}`,
    createdAt: CREATED_AT,
    updatedAt: CREATED_AT,
  };
}

function legacyScheduledPromptsFile() {
  const legacyPrompts = INTERVAL_DAYS.map((days, index) =>
    legacyScheduledPrompt(index, days),
  );
  const firstPrompt = legacyPrompts[0]!;
  const prompts = [
    {
      ...firstPrompt,
      target: {
        type: "new-chat" as const,
        agentId: "codex",
        projectPath: "/workspace/project",
        model: "gpt-5",
        apiProviderId: null,
        modelEndpointId: null,
        modelProtocol: null,
        permissionMode: "default" as const,
        thinkingMode: "none" as const,
        agentSettingsById: {
          codex: { ownerId: "codex", schemaVersion: 1, values: {} },
        },
        tags: [],
      },
    },
    ...legacyPrompts.slice(1),
  ];
  return {
    version: 1,
    revision: 50,
    prompts,
  };
}

describe("scheduled prompt persistence migration", () => {
  test("preserves version-two records through minute migration and restart", async () => {
    const original = {
      version: 2,
      revision: 12,
      prompts: [1, 6, 87600].map((hours, index) => {
        const prompt = legacyScheduledPrompt(index, 1);
        return {
          ...prompt,
          schedule: {
            type: "recurring",
            intervalHours: hours,
            nextRunAt: prompt.schedule.nextRunAt,
            endAt: null,
          },
        };
      }),
    };
    await withIntegrationFixture(
      "scheduled-prompt-v2-migration",
      async (fixture) => {
        const snapshot = await fixture.client.getScheduledPrompts();
        expect(snapshot.revision).toBe(12);
        expect(snapshot.prompts).toEqual(
          original.prompts.map((prompt) => ({
            ...prompt,
            enabled: true,
            schedule: {
              type: "recurring",
              intervalMinutes: prompt.schedule.intervalHours * 60,
              nextRunAt: prompt.schedule.nextRunAt,
              endAt: null,
            },
          })),
        );
        const backups = (await readdir(fixture.dirs.workspace)).filter((name) =>
          name.includes(".v2-backup-"),
        );
        expect(backups).toHaveLength(1);
        const backupPath = join(fixture.dirs.workspace, backups[0]!);
        expect(await readFile(backupPath, "utf8")).toBe(
          JSON.stringify(original),
        );
        expect((await stat(backupPath)).mode & 0o777).toBe(0o600);
        await fixture.restartGarcon();
        expect(await fixture.client.getScheduledPrompts()).toEqual(snapshot);
        expect(
          (await readdir(fixture.dirs.workspace)).filter((name) =>
            name.includes("-backup-"),
          ),
        ).toEqual(backups);
      },
      {
        prepareControllerWorkspace: async ({ workspace }) => {
          await seedCurrentWorkspace(workspace);
          await writeFile(
            join(workspace, "scheduled-prompts.json"),
            JSON.stringify(original),
          );
        },
      },
    );
  });

  test("migrates every legacy recurring prompt before serving the snapshot", async () => {
    await withIntegrationFixture(
      "scheduled-prompt-migration",
      async (fixture) => {
        const scheduledPromptsPath = join(
          fixture.dirs.workspace,
          "scheduled-prompts.json",
        );
        const snapshot = await fixture.client.getScheduledPrompts();

        expect(snapshot.revision).toBe(50);
        expect(
          snapshot.prompts.map((scheduledPrompt) => scheduledPrompt.schedule),
        ).toEqual(
          INTERVAL_DAYS.map((days, index) => ({
            type: "recurring",
            intervalMinutes: days * 1440,
            nextRunAt: `2099-0${index + 1}-01T09:00:00.000Z`,
            endAt: null,
          })),
        );
        expect(snapshot.prompts[0]?.target).toMatchObject({
          type: "new-chat",
          preambleChoice: { mode: "defaults" },
        });

        const migrated = JSON.parse(
          await readFile(scheduledPromptsPath, "utf8"),
        );
        expect(migrated.version).toBe(4);
        expect(migrated.revision).toBe(50);
        expect(migrated.prompts).toHaveLength(5);
        expect(migrated.prompts[0].target.preambleChoice).toEqual({
          mode: "defaults",
        });
        expect(
          migrated.prompts.every(
            (scheduledPrompt: { schedule: Record<string, unknown> }) =>
              !("intervalDays" in scheduledPrompt.schedule),
          ),
        ).toBe(true);
        expect((await stat(scheduledPromptsPath)).mode & 0o777).toBe(0o600);
        const backupNames = (await readdir(fixture.dirs.workspace)).filter(
          (entry) => entry.startsWith("scheduled-prompts.json.v1-backup-"),
        );
        expect(backupNames).toHaveLength(1);
        const backupPath = join(fixture.dirs.workspace, backupNames[0]);
        const backup = JSON.parse(await readFile(backupPath, "utf8"));
        expect(backup).toMatchObject(legacyScheduledPromptsFile());
        expect(backup.prompts[0].target).not.toHaveProperty("preambleChoice");
        expect((await stat(backupPath)).mode & 0o777).toBe(0o600);

        await fixture.restartGarcon();
        expect(await fixture.client.getScheduledPrompts()).toEqual(snapshot);
        expect(
          (await readdir(fixture.dirs.workspace)).filter((entry) =>
            entry.startsWith("scheduled-prompts.json.v1-backup-"),
          ),
        ).toEqual(backupNames);
        expect(
          (await readdir(fixture.dirs.workspace)).filter((entry) =>
            entry.startsWith("scheduled-prompts.json.v2-backup-"),
          ),
        ).toEqual([]);
      },
      {
        prepareControllerWorkspace: async ({ workspace }) => {
          await seedCurrentWorkspace(workspace);
          await writeFile(
            join(workspace, "scheduled-prompts.json"),
            JSON.stringify(legacyScheduledPromptsFile()),
            { mode: 0o644 },
          );
        },
      },
    );
  });
});

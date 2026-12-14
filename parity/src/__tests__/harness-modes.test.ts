import { expect, test } from 'bun:test';
import { copyFileSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { cliCommand, cliImplementation } from '../../../integration-tests/support/cli-fixture.js';
import { executorLaunch } from '../../../integration-tests/support/execution-backend.js';
import { controllerLaunch } from '../../../integration-tests/support/garcon-process.js';

function withEnvironment(overrides: Record<string, string | undefined>, run: () => void): void {
  const previous = Object.fromEntries(Object.keys(overrides).map((key) => [key, process.env[key]]));
  const assign = (values: typeof overrides) => {
    for (const [key, value] of Object.entries(values)) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
  };
  assign(overrides);
  try {
    run();
  } finally {
    assign(previous);
  }
}

function stageExecutable(path: string): void {
  if (process.platform === 'win32') copyFileSync(process.execPath, path);
  else writeFileSync(path, '#!/bin/sh\nexit 0\n', { mode: 0o700 });
}

function checkSiblingRequirement(root: string, binary: string, launch: () => unknown): void {
  const suffix = process.platform === 'win32' ? '.exe' : '';
  const evaluator = join(root, 'garcon-monty-worker' + suffix);
  stageExecutable(binary);
  expect(launch).toThrow(evaluator);
  stageExecutable(evaluator);
}

test('controller selection defaults to Rust and requires an executable', () => {
  withEnvironment({
    GARCON_TEST_CONTROLLER: undefined,
    GARCON_TEST_RUST_CONTROLLER_BINARY: undefined,
    CARGO_TARGET_DIR: undefined,
  }, () => {
    const root = mkdtempSync(join(tmpdir(), 'garcon-launch-modes-'));
    try {
      const binary = process.platform === 'win32' ? 'garcon-controller.exe' : 'garcon-controller';
      process.env.GARCON_TEST_RUST_CONTROLLER_BINARY = join(root, binary);
      checkSiblingRequirement(root, join(root, binary), () => controllerLaunch(root));
      expect(controllerLaunch(root)).toEqual({ controller: 'rust', command: [join(root, binary)] });
      delete process.env.GARCON_TEST_RUST_CONTROLLER_BINARY;
      expect(() => controllerLaunch(root)).toThrow(`Rust test binary is missing or not executable: ${join(root, 'target', 'release', binary)}. Run cargo build --release -p garcon-controller -p garcon-executor -p garcon-cli -p garcon-monty-worker.`);
      const notExecutable = join(root, 'not-executable');
      writeFileSync(notExecutable, '#!/bin/sh\n', { mode: 0o600 });
      process.env.GARCON_TEST_RUST_CONTROLLER_BINARY = notExecutable;
      if (process.platform !== 'win32') expect(() => controllerLaunch(root)).toThrow(notExecutable);
      process.env.GARCON_TEST_CONTROLLER = 'original';
      expect(() => controllerLaunch(root)).toThrow('Unknown controller: original');
      process.env.GARCON_TEST_CONTROLLER = 'invalid';
      expect(() => controllerLaunch(root)).toThrow('Unknown controller: invalid');
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});

test('worker selection resolves the binary for serving and revealing credentials', () => {
  const root = mkdtempSync(join(tmpdir(), 'garcon-worker-modes-'));
  try {
    const binary = join(root, process.platform === 'win32' ? 'garcon-executor.exe' : 'garcon-executor');
    withEnvironment({ GARCON_TEST_WORKER: undefined, GARCON_TEST_RUST_EXECUTOR_BINARY: binary }, () => {
      checkSiblingRequirement(root, binary, () => executorLaunch(root));
      expect(executorLaunch(root)).toEqual({ worker: 'rust', command: [binary] });
      process.env.GARCON_TEST_RUST_EXECUTOR_BINARY = join(root, 'missing-garcon');
      expect(() => executorLaunch(root)).toThrow(process.env.GARCON_TEST_RUST_EXECUTOR_BINARY);
      process.env.GARCON_TEST_WORKER = 'original';
      expect(() => executorLaunch(root)).toThrow('Unknown worker: original');
      process.env.GARCON_TEST_WORKER = 'invalid';
      expect(() => executorLaunch(root)).toThrow('Unknown worker: invalid');
    });
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('CLI selection defaults to Rust and rejects retired implementations', () => {
  withEnvironment({
    GARCON_TEST_CLI: undefined,
    GARCON_TEST_CONTROLLER: undefined,
    GARCON_TEST_WORKER: undefined,
    GARCON_TEST_RUST_CLI_BINARY: undefined,
  }, () => {
    expect([cliImplementation(), cliImplementation('controller'), cliImplementation('executor')]).toEqual(['rust', 'rust', 'rust']);
    process.env.GARCON_TEST_CONTROLLER = 'original';
    expect(() => cliImplementation()).toThrow('Unknown controller implementation: original');
    expect(() => cliImplementation('controller')).toThrow('Unknown controller implementation: original');
    delete process.env.GARCON_TEST_CONTROLLER;
    process.env.GARCON_TEST_WORKER = 'original';
    expect(() => cliImplementation()).toThrow('Unknown executor implementation: original');
    expect(() => cliImplementation('executor')).toThrow('Unknown executor implementation: original');
    delete process.env.GARCON_TEST_WORKER;
    process.env.GARCON_TEST_RUST_CLI_BINARY = process.execPath;
    expect(cliCommand()).toEqual([process.execPath]);
    process.env.GARCON_TEST_RUST_CLI_BINARY = join(tmpdir(), `missing-garcon-${crypto.randomUUID()}`);
    expect(() => cliCommand()).toThrow(process.env.GARCON_TEST_RUST_CLI_BINARY);
    process.env.GARCON_TEST_CLI = 'original';
    expect(() => cliCommand()).toThrow('Unknown cli implementation: original');
    process.env.GARCON_TEST_CLI = 'invalid';
    expect(() => cliImplementation()).toThrow('Unknown cli implementation: invalid');
  });
});

import { expect, test } from 'bun:test';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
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

test('controller selection defaults to Rust and requires an executable', () => {
  withEnvironment({
    GARCON_TEST_CONTROLLER: undefined,
    GARCON_TEST_RUST_CONTROLLER_BINARY: process.execPath,
    CARGO_TARGET_DIR: undefined,
  }, () => {
    const root = mkdtempSync(join(tmpdir(), 'garcon-launch-modes-'));
    try {
      expect(controllerLaunch(root)).toEqual({ controller: 'rust', command: [process.execPath] });
      delete process.env.GARCON_TEST_RUST_CONTROLLER_BINARY;
      const binary = process.platform === 'win32' ? 'garcon-server.exe' : 'garcon-server';
      expect(() => controllerLaunch(root)).toThrow(`Rust test binary is missing or not executable: ${join(root, 'target', 'release', binary)}. Run cargo build --release -p garcon-server -p garcon-executor -p garcon-cli.`);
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
  withEnvironment({ GARCON_TEST_WORKER: undefined, GARCON_TEST_RUST_EXECUTOR_BINARY: process.execPath, GARCON_TEST_RUST_COMBINED_BINARY: undefined }, () => {
    expect(executorLaunch('.')).toEqual({ worker: 'rust', command: [process.execPath] });
    process.env.GARCON_TEST_RUST_COMBINED_BINARY = process.execPath;
    expect(executorLaunch('.').command).toEqual([process.execPath, 'executor']);
    process.env.GARCON_TEST_RUST_COMBINED_BINARY = join(tmpdir(), `missing-garcon-${crypto.randomUUID()}`);
    expect(() => executorLaunch('.')).toThrow(process.env.GARCON_TEST_RUST_COMBINED_BINARY);
    process.env.GARCON_TEST_WORKER = 'original';
    expect(() => executorLaunch('.')).toThrow('Unknown worker: original');
    process.env.GARCON_TEST_WORKER = 'invalid';
    expect(() => executorLaunch('.')).toThrow('Unknown worker: invalid');
  });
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

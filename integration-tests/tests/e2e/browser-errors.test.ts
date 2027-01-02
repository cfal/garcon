import { expect, spyOn, test } from 'bun:test';
import { readFile, rm } from 'node:fs/promises';
import { withE2eFixture, type E2eFixture } from '../../support/e2e-fixture.js';
import { withTimeout } from '../../support/deferred.js';
import { rejectionOf, throwingRejectionOf } from '../../support/promise-assertions.js';

test('successful Lightpanda scenarios reject reported page errors', async () => {
  expect(await throwingRejectionOf(withE2eFixture('browser-policy-pageerror', async fixture => {
    fixture.page.emit('pageerror', new Error('Synthetic uncaught browser error'));
  }))).toThrow('pageerror: Synthetic uncaught browser error');
});

test('a Lightpanda fault window does not suppress subsequent console failures', async () => {
  expect(await throwingRejectionOf(withE2eFixture('browser-policy-console', async fixture => {
    for (const message of ['Synthetic expected failure', 'Synthetic unexpected failure']) {
      const emit = async () => {
        const captured = new Promise<void>(resolve => fixture.page.once('console', () => resolve()));
        await fixture.page.evaluate(message => console.error(message), message);
        await withTimeout(captured, 5_000, () => 'Synthetic console error was not captured');
      };
      if (message === 'Synthetic expected failure') {
        await fixture.withExpectedConsoleErrors([message], emit);
        fixture.assertNoBrowserErrors();
      } else {
        await emit();
      }
    }
  }))).toThrow('console.error: Synthetic unexpected failure');
});

test('Lightpanda browser errors preserve an existing scenario failure', async () => {
  const failure = new Error('Synthetic scenario failure');
  expect(await rejectionOf(withE2eFixture('browser-policy-original-failure', async fixture => {
    fixture.page.emit('pageerror', new Error('Synthetic browser failure'));
    throw failure;
  }))).toBe(failure);
});

test('an expected Lightpanda error batch permits a successful scenario', async () => {
  expect(await withE2eFixture('browser-policy-expected', async fixture => {
    const captured = new Promise<void>(resolve => fixture.page.once('console', () => resolve()));
    await fixture.page.evaluate(() => console.error('Synthetic expected failure'));
    await withTimeout(captured, 5_000, () => 'Synthetic console error was not captured');
    fixture.consumeExpectedBrowserErrors(['console.error: Synthetic expected failure']);
    return 'completed';
  })).toBe('completed');
});

function captureDisposalFailure(fixture: E2eFixture, capture: (error: unknown) => void): void {
  const dispose = fixture.dispose.bind(fixture);
  spyOn(fixture, 'dispose').mockImplementation(async () => {
    try {
      await dispose();
    } catch (error) {
      capture(error);
      throw error;
    }
  });
}

const failTeardown = async (): Promise<void> => {
  throw new Error('Synthetic disposal failure');
};

test('disposal-only failure writes buffered diagnostics without reading the page', async () => {
  const captured: { disposalError?: unknown; artifactPath?: string; pageReadCalls?: () => number } = {};
  try {
    const failure = await rejectionOf(withE2eFixture('browser-policy-disposal', async fixture => {
      captureDisposalFailure(fixture, error => { captured.disposalError = error; });
      const evaluate = spyOn(fixture.page, 'evaluate');
      const url = spyOn(fixture.page, 'url');
      captured.pageReadCalls = () => evaluate.mock.calls.length + url.mock.calls.length;
      const writeDiagnostics = fixture.writeDiagnostics.bind(fixture);
      spyOn(fixture, 'writeDiagnostics').mockImplementation(async (...args) => {
        captured.artifactPath = await writeDiagnostics(...args);
        return captured.artifactPath;
      });
    }, { afterGarconStop: failTeardown }));
    expect(failure).toBeInstanceOf(AggregateError);
    expect(failure).toBe(captured.disposalError);
    expect(captured.pageReadCalls?.()).toBe(0);
    if (!captured.artifactPath) throw new Error('Disposal diagnostics were not written');
    expect(JSON.parse(await readFile(captured.artifactPath, 'utf8'))).toMatchObject({
      phase: 'disposal',
      url: null,
      html: null,
      semanticElements: [],
      integration: { processRuns: [expect.objectContaining({ serverLogs: expect.any(Array) })] },
      lightpandaLogs: expect.any(Array),
    });
  } finally {
    if (captured.artifactPath) await rm(captured.artifactPath, { force: true });
  }
});

test('a failed disposal artifact does not replace the teardown exception', async () => {
  let disposalError: unknown;
  let attemptedPhase: string | undefined;
  const failure = await rejectionOf(withE2eFixture('browser-policy-disposal-unwritable', async fixture => {
    captureDisposalFailure(fixture, error => { disposalError = error; });
    spyOn(fixture, 'writeDiagnostics').mockImplementation(async (_testName, _error, phase) => {
      attemptedPhase = phase;
      throw new Error('Synthetic artifact write failure');
    });
  }, { afterGarconStop: failTeardown }));
  expect(attemptedPhase).toBe('disposal');
  expect(failure).toBeInstanceOf(AggregateError);
  expect(failure).toBe(disposalError);
});

test('a sensitive disposal artifact uses the redacted integration diagnostics', async () => {
  const captured: { path?: string } = {};
  try {
    await rejectionOf(withE2eFixture('browser-policy-disposal-redacted', async fixture => {
      const writeDiagnostics = fixture.writeDiagnostics.bind(fixture);
      spyOn(fixture, 'writeDiagnostics').mockImplementation(async (...args) => {
        captured.path = await writeDiagnostics(...args);
        return captured.path;
      });
    }, { afterGarconStop: failTeardown, redactSensitiveDiagnostics: true }));
    if (!captured.path) throw new Error('Redacted disposal diagnostics were not written');
    const artifact = JSON.parse(await readFile(captured.path, 'utf8'));
    expect(artifact).toMatchObject({
      testName: 'browser-policy-disposal-redacted-disposal',
      error: { message: '[REDACTED]' },
      directories: '[REDACTED]',
      processRuns: [expect.objectContaining({ serverLogLineCount: expect.any(Number) })],
    });
    expect(artifact).not.toHaveProperty('html');
    expect(artifact).not.toHaveProperty('lightpandaLogs');
    expect(artifact.processRuns[0]).not.toHaveProperty('serverLogs');
  } finally {
    if (captured.path) await rm(captured.path, { force: true });
  }
});

test('a simultaneous disposal failure does not replace an undefined scenario rejection', async () => {
  const phases: Array<string | undefined> = [];
  const failure = await rejectionOf(withE2eFixture('browser-policy-disposal-secondary', async fixture => {
    spyOn(fixture, 'writeDiagnostics').mockImplementation(async (_testName, _error, phase) => {
      phases.push(phase);
      throw new Error('Synthetic artifact write failure');
    });
    return Promise.reject(undefined);
  }, { afterGarconStop: failTeardown }));
  expect(phases).toEqual([undefined]);
  expect(failure).toBeUndefined();
});

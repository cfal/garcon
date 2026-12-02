import { promises as fs } from 'fs';
import { gitOperationOptions, markGitMutationDispatched, trackGitProcess } from '../git/operation-context.js';
import { readTextStreamPrefix, readTextStreamWithLimit } from '../../common/bounded-text-stream.js';
import type { GhCommandOptions, GhCommandResult, GhProcessError } from './gh-types.js';
import { GitServiceError } from '../../../../../common/git-error.js';

const GH_DEFAULT_TIMEOUT_MS = 30_000;
const GH_DEFAULT_MAX_STDOUT_BYTES = 64 * 1024 * 1024;
const GH_DEFAULT_MAX_STDERR_BYTES = 2 * 1024 * 1024;

export class GhOutputLimitError extends Error {
  constructor(
    readonly stream: 'stdout' | 'stderr',
    readonly maxBytes: number,
  ) {
    super(`GitHub CLI ${stream} exceeded the ${maxBytes} byte limit.`);
    this.name = 'GhOutputLimitError';
  }
}

function readGhOutput(
  stream: ReadableStream<Uint8Array> | null,
  streamName: 'stdout' | 'stderr',
  maxBytes: number,
): Promise<string> {
  return readTextStreamWithLimit(
    stream,
    maxBytes,
    () => new GhOutputLimitError(streamName, maxBytes),
  );
}

function makeGhProcessError(
  args: string[],
  exitCode: number | null,
  stdout: string,
  stderr: string,
  options: { timedOut?: boolean; aborted?: boolean } = {},
): GhProcessError {
  const reason = options.timedOut
    ? 'timed out'
    : options.aborted
      ? 'aborted'
      : `exit ${exitCode}`;
  const message = stderr.trim() || stdout.trim() || reason;
  const error: GhProcessError = new Error(`gh ${args[0] ?? ''} failed (${reason}): ${message}`);
  if (typeof exitCode === 'number') error.code = exitCode;
  error.stdout = stdout;
  error.stderr = stderr;
  error.timedOut = options.timedOut;
  error.aborted = options.aborted;
  return error;
}

// Spawns a `gh` subprocess and returns stdout/stderr on success. Unlike git,
// gh commands never contend on an index lock, so no retry loop is needed.
export async function runGh(
  cwd: string,
  args: string[],
  options: GhCommandOptions = {},
): Promise<GhCommandResult> {
  return trackGitProcess(() => runGhProcess(cwd, args, gitOperationOptions({ ...options, disableOptionalLocks: true })));
}

async function runGhProcess(cwd: string, args: string[], options: GhCommandOptions, dispatched?: () => void): Promise<GhCommandResult> {
  const timeoutMs = options.timeoutMs ?? GH_DEFAULT_TIMEOUT_MS;
  const timeoutSignal = AbortSignal.timeout(timeoutMs);
  const signal = options.signal
    ? AbortSignal.any([options.signal, timeoutSignal])
    : timeoutSignal;

  let proc: Bun.ReadableSubprocess;
  try {
    proc = Bun.spawn(['gh', ...args], {
      cwd,
      ...(options.stdin === undefined ? {} : { stdin: Buffer.from(options.stdin) }),
      stdout: 'pipe',
      stderr: 'pipe',
      signal,
      env: { ...process.env, ...options.env },
    });
  } catch (error) {
    // Bun throws synchronously when the executable is missing.
    const spawnError: GhProcessError = new Error(
      'GitHub CLI (gh) is not installed or not on PATH.',
    );
    spawnError.stderr = error instanceof Error ? error.message : String(error);
    throw spawnError;
  }
  dispatched?.();

  const abortListener = (): void => {
    proc.kill();
  };
  signal.addEventListener('abort', abortListener, { once: true });

  let outputLimitError: GhOutputLimitError | null = null;
  const captureOutput = (output: Promise<string>): Promise<string> =>
    output.catch((error) => {
      if (error instanceof GhOutputLimitError) {
        outputLimitError ??= error;
        proc.kill();
      }
      return '';
    });
  const [stdout, stderr, exitCode] = await Promise.all([
    captureOutput(readGhOutput(
      proc.stdout,
      'stdout',
      options.maxStdoutBytes ?? GH_DEFAULT_MAX_STDOUT_BYTES,
    )),
    captureOutput(readTextStreamPrefix(
      proc.stderr,
      options.maxStderrBytes ?? GH_DEFAULT_MAX_STDERR_BYTES,
    )),
    proc.exited,
  ]).finally(() => {
    signal.removeEventListener('abort', abortListener);
  });

  if (outputLimitError) throw outputLimitError;
  if (exitCode === 0) return { stdout, stderr };

  throw makeGhProcessError(args, exitCode, stdout, stderr, {
    timedOut: timeoutSignal.aborted,
    aborted: options.signal?.aborted ?? false,
  });
}

function isDefiniteHttpRejection(error: unknown): boolean {
  if (!(error instanceof Error)) return false;
  const processError = error as GhProcessError;
  if (processError.timedOut || processError.aborted) return false;
  const status = /^gh: [^\r\n]*\(HTTP (4\d{2})\)\s*$/m.exec(processError.stderr ?? '')?.[1];
  return status !== undefined && status !== '408';
}

// A transport failure after dispatch cannot prove that GitHub rejected its mutation.
export async function runGhMutation(
  cwd: string,
  args: string[],
  options: GhCommandOptions = {},
): Promise<GhCommandResult> {
  return trackGitProcess(async () => {
    let dispatched = false;
    try {
      return await runGhProcess(cwd, args, gitOperationOptions({ ...options, disableOptionalLocks: true }), () => {
        dispatched = true;
        markGitMutationDispatched();
      });
    } catch (error) {
      if (!dispatched || isDefiniteHttpRejection(error)) {
        throw new GitServiceError('GH_MUTATION_REJECTED', error instanceof Error ? error.message : 'GitHub did not dispatch the mutation.');
      }
      throw new GitServiceError('GIT_MUTATION_OUTCOME_UNKNOWN', 'GitHub did not confirm the mutation after dispatch. Check its outcome before trying again.');
    }
  });
}

export function parseGhJson<T>(stdout: string, command: string): T {
  try {
    return JSON.parse(stdout) as T;
  } catch {
    throw new Error(`gh ${command} returned malformed JSON output.`);
  }
}

// Runs `gh` and parses its stdout as JSON, throwing a descriptive error when
// the output is not valid JSON.
export async function runGhJson<T>(
  cwd: string,
  args: string[],
  options: GhCommandOptions = {},
): Promise<T> {
  const { stdout } = await runGh(cwd, args, options);
  return parseGhJson<T>(stdout, args[0] ?? '');
}

// Asserts the given path is an accessible directory before shelling out.
export async function assertAccessibleDirectory(projectPath: string): Promise<void> {
  try {
    await fs.access(projectPath);
  } catch {
    throw new Error(`Unable to access project directory: ${projectPath}`);
  }
}

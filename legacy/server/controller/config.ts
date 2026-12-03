// Single source of truth for server configuration derived from environment
// variables and CLI flags. Other server modules use getters from here instead
// of reading process.env or process.argv directly.

import path from 'path';
import os from 'os';
import { resolveConfigDirectory, resolveHomeDirectory } from '@garcon/contract/config-dir';
import { defaultUserShell } from '../common/user-shell.js';
import { parsePublicUrl } from './executors/public-url.js';
import { parseBasePath } from '@garcon/contract/base-path';

const serverRoot = path.resolve(import.meta.dir, '../../..');

const CLI_VALUE_FLAGS = {
  '--config-dir': '<directory>',
  '--workspace-dir': '<directory>',
  '--workspace': '<name>',
  '--port': '<number>',
  '--bind-address': '<hostname-or-ip>',
  '--project-base-dir': '<directory>',
  '--public-url': '<url>',
  '--base-path': '<path>',
  '--runtime-origin': '<origin>',
} as const;

type CliValueFlag = keyof typeof CLI_VALUE_FLAGS;

export interface ServerConfig {
  configDir: string;
  workspaceDir: string;
  workspaceName: string | null;
  port: number;
  bindAddress: string;
  publicUrl: string | null;
  basePath: string;
  jwtTokenExpiry: string;
  testEnvironment: boolean;
  projectBasePath: string;
  homeDirectoryPath: string;
  userShell: string;
  maxRequestBodySize: number;
  maxConnections: number;
  maxWsClients: number;
  wsIdleTimeoutSeconds: number;
  wsBackpressureLimit: number;
  wsMaxPayloadLength: number;
  httpIdleTimeoutSeconds: number;
  maxSessions: number;
  authDisabled: boolean;
  trustProxyEnabled: boolean;
  httpCompressionEnabled: boolean;
  webBuildDir: string;
  runtimeOrigin: string | null;
  rollbackCarryOverMigration: boolean;
}

let activeConfig: Readonly<ServerConfig> | null = null;

export function initializeServerConfig(): Readonly<ServerConfig> {
  activeConfig = Object.freeze(parseServerConfig());
  return activeConfig;
}

export function resetServerConfigForTests(): void {
  activeConfig = null;
}

function currentConfig(): Readonly<ServerConfig> {
  return activeConfig ?? parseServerConfig();
}

function envValue(name: string): string | null {
  const value = process.env[name];
  return value === undefined || value === '' ? null : value;
}

function cliValue(flag: CliValueFlag): string | null {
  const matches = process.argv.flatMap((argument, index) => argument === flag || argument.startsWith(`${flag}=`) ? [index] : []);
  if (matches.length > 1) throw new Error(`Option may be specified only once: ${flag}`);
  const index = matches[0] ?? -1;
  if (index === -1) return null;
  const argument = process.argv[index]!;
  if (argument.startsWith(`${flag}=`)) return argument.slice(flag.length + 1);
  if (index + 1 >= process.argv.length || process.argv[index + 1]!.startsWith('--')) {
    throw new Error(
      `${flag} requires a value. Usage: ${flag} ${CLI_VALUE_FLAGS[flag]}`,
    );
  }
  return process.argv[index + 1] ?? null;
}

function nonEmptyValue(
  value: string | null,
  errorMessage: string,
): string | null {
  if (value === null) return null;
  if (value.trim() === '') {
    throw new Error(errorMessage);
  }
  return value;
}

function parsePort(value: string, source: string): number {
  if (value.trim() === '') {
    throw new Error(
      `Invalid ${source} value: must be an integer between 0 and 65535.`,
    );
  }
  const parsed = Number(value);
  if (!Number.isInteger(parsed) || parsed < 0 || parsed > 65535) {
    throw new Error(
      `Invalid ${source} value: ${value}. Must be an integer between 0 and 65535.`,
    );
  }
  return parsed;
}

function parseServerConfig(): ServerConfig {
  const configDir = parseConfigDir();
  const workspace = parseWorkspace(configDir);
  const maxWsClients = envInt('MAX_WS_CLIENTS', 128);
  const publicUrl = cliValue('--public-url') ?? envValue('GARCON_PUBLIC_URL');
  const basePath = parseBasePath(cliValue('--base-path') ?? envValue('GARCON_BASE_PATH') ?? '');
  const parsedPublicUrl = publicUrl === null ? null : parsePublicUrl(publicUrl);
  if (parsedPublicUrl !== null && new URL(parsedPublicUrl).pathname !== `${basePath}/`) {
    throw new Error('Public URL path must match --base-path / GARCON_BASE_PATH');
  }
  if (maxWsClients < 1) {
    throw new Error('Invalid GARCON_MAX_WS_CLIENTS value: must be at least 1.');
  }
  return {
    configDir,
    workspaceDir: workspace.workspaceDir,
    workspaceName: workspace.workspaceName,
    port: parsePortConfig(),
    bindAddress: parseBindAddress(),
    publicUrl: parsedPublicUrl,
    basePath,
    jwtTokenExpiry: envValue('GARCON_JWT_TOKEN_EXPIRY') ?? '30d',
    testEnvironment: envValue('NODE_ENV') === 'test',
    projectBasePath: parseProjectBasePath(),
    homeDirectoryPath: path.resolve(resolveHomeDirectory(envValue('HOME') ?? undefined)),
    userShell: defaultUserShell(),
    maxRequestBodySize: envInt('MAX_REQUEST_BODY_SIZE', 50 * 1024 * 1024),
    maxConnections: envInt('MAX_CONNECTIONS', 1024),
    maxWsClients,
    wsIdleTimeoutSeconds: envInt('WS_IDLE_TIMEOUT_SECONDS', 60 * 16),
    wsBackpressureLimit: envInt('WS_BACKPRESSURE_LIMIT', 2 * 1024 * 1024),
    wsMaxPayloadLength: envInt('WS_MAX_PAYLOAD_LENGTH', 16 * 1024 * 1024),
    httpIdleTimeoutSeconds: envInt('HTTP_IDLE_TIMEOUT_SECONDS', 60 * 2),
    maxSessions: envInt('MAX_SESSIONS', 50),
    authDisabled: parseAuthDisabled(),
    trustProxyEnabled: process.argv.includes('--trust-proxy') || envBool('TRUST_PROXY', false),
    httpCompressionEnabled: envBool('HTTP_COMPRESSION', true),
    runtimeOrigin: parseRuntimeOrigin(cliValue('--runtime-origin')),
    webBuildDir: path.resolve(envValue('GARCON_WEB_BUILD_DIR') ?? path.join(serverRoot, 'web', 'build')),
    rollbackCarryOverMigration: process.argv.includes('--rollback-carryover-migration'),
  };
}

// A front door that owns the public listener publishes its own origin for CLI
// discovery instead of this process's loopback listener. It is a flag rather
// than an environment variable so terminal and provider children, including a
// nested Garcon, do not inherit it.
function parseRuntimeOrigin(value: string | null): string | null {
  if (value === null) return null;
  let url: URL;
  try { url = new URL(value); } catch { throw new Error(`Invalid --runtime-origin value: ${value}`); }
  // Compares structure rather than text: URL normalization drops a default
  // port and lowercases the host, so `http://127.0.0.1:80` is a valid origin.
  if (url.protocol !== 'http:' || url.username || url.password || url.pathname !== '/' || url.search || url.hash) {
    throw new Error(`Invalid --runtime-origin value: ${value}. Must be an http origin such as http://127.0.0.1:8080.`);
  }
  return url.origin;
}

function parseConfigDir(): string {
  return resolveConfigDirectory(cliValue('--config-dir') ?? undefined);
}

function parseWorkspace(configDir: string): Pick<ServerConfig, 'workspaceDir' | 'workspaceName'> {
  const explicitDirectory = cliValue('--workspace-dir');
  const explicitName = cliValue('--workspace');
  if (explicitDirectory !== null && explicitName !== null) {
    throw new Error('Choose only one of --workspace or --workspace-dir.');
  }
  const workspaceDir = nonEmptyValue(
    explicitDirectory ?? (explicitName === null ? envValue('GARCON_WORKSPACE_DIR') : null),
    'Invalid --workspace-dir value: must be a non-empty directory path.',
  );
  if (workspaceDir !== null) return { workspaceDir: path.resolve(workspaceDir), workspaceName: null };

  const workspaceName = nonEmptyValue(explicitName ?? envValue('GARCON_WORKSPACE'),
    'Invalid --workspace value: must be a non-empty name.') ?? 'default';
  if (workspaceName === '.' || workspaceName === '..' || /[\\/\0]/.test(workspaceName)) {
    throw new Error('Invalid workspace name: must not contain path separators.');
  }
  return {
    workspaceDir: path.join(configDir, `workspace-${workspaceName}`),
    workspaceName,
  };
}

function parsePortConfig(): number {
  const port = cliValue('--port');
  if (port !== null) return parsePort(port, '--port');

  const envPort = envValue('GARCON_PORT');
  if (envPort !== null) return parsePort(envPort, 'GARCON_PORT');

  return 8080;
}

function parseBindAddress(): string {
  const bindAddress = nonEmptyValue(
    cliValue('--bind-address') ?? envValue('GARCON_BIND_ADDRESS'),
    'Invalid --bind-address value: must be a non-empty hostname or IP address.',
  );
  if (bindAddress !== null) return bindAddress;

  return '127.0.0.1';
}

function parseProjectBasePath(): string {
  const projectBaseDir = nonEmptyValue(
    cliValue('--project-base-dir') ?? envValue('GARCON_PROJECT_BASE_DIR'),
    'Invalid --project-base-dir value: must be a non-empty directory path.',
  );
  if (projectBaseDir !== null) return path.resolve(projectBaseDir);

  return os.homedir();
}

function parseAuthDisabled(): boolean {
  if (process.argv.includes('--disable-auth')) return true;
  if (
    process.env.GARCON_DISABLE_AUTH !== undefined &&
    process.env.GARCON_DISABLE_AUTH.trim() !== ''
  ) {
    return envBool('DISABLE_AUTH', false);
  }
  return false;
}

export function getConfigDir(): string {
  return currentConfig().configDir;
}

export function getWorkspaceDir(): string {
  return currentConfig().workspaceDir;
}

export function getPort(): number {
  return currentConfig().port;
}

export function getPublicUrl(): string | null {
  return currentConfig().publicUrl;
}

export function getBasePath(): string {
  return currentConfig().basePath;
}

// JWT token expiry (secret is managed by auth/store).
export function getJwtTokenExpiry(): string {
  return currentConfig().jwtTokenExpiry;
}

export function isTestEnvironment(): boolean {
  return currentConfig().testEnvironment;
}

// File access boundary
export function getProjectBasePath(): string {
  return currentConfig().projectBasePath;
}

export function getHomeDirectoryPath(): string {
  return currentConfig().homeDirectoryPath;
}

export function getHttpIdleTimeoutSeconds(): number {
  return currentConfig().httpIdleTimeoutSeconds;
}

export function getMaxSessions(): number {
  return currentConfig().maxSessions;
}

export function isAuthDisabled(): boolean {
  return currentConfig().authDisabled;
}

export function isTrustProxyEnabled(): boolean {
  return currentConfig().trustProxyEnabled;
}

export function isHttpCompressionEnabled(): boolean {
  return currentConfig().httpCompressionEnabled;
}

// Origin published in the runtime descriptor, when another process owns the listener.
export function getRuntimeOrigin(): string | null {
  return currentConfig().runtimeOrigin;
}

// Directory the SPA is served from when assets are not embedded in the executable.
export function getWebBuildDir(): string {
  return currentConfig().webBuildDir;
}

// Parses an integer from an environment variable, returning the fallback when absent.
function envInt(name: string, fallback: number): number {
  const varName = 'GARCON_' + name;
  const raw = process.env[varName];
  if (raw === undefined || raw === '') {
    return fallback;
  }
  const normalized = raw.trim();
  if (!/^\d+$/.test(normalized)) {
    throw new Error(
      `Invalid ${varName} value: ${raw}. Must be a non-negative integer.`,
    );
  }
  const parsed = Number(normalized);
  return parsed;
}

function envBool(name: string, fallback: boolean): boolean {
  const varName = 'GARCON_' + name;
  const raw = process.env[varName];
  if (raw === undefined || raw === '') {
    return fallback;
  }
  const normalized = String(raw).trim().toLowerCase();
  if (['1', 'true', 'yes', 'on'].includes(normalized)) return true;
  if (['0', 'false', 'no', 'off'].includes(normalized)) return false;
  throw new Error(
    `Invalid ${varName} value: ${raw}. Must be a boolean-like value.`,
  );
}

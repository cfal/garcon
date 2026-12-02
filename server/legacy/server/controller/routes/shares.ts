// Share routes. Provides endpoints to create, query, revoke, and
// publicly access shared chat snapshots.

import { markRouteNoAuth, markRouteResponseHeaders } from '../lib/http-route.js';
import { withJsonBody } from '../lib/json-route.js';
import {
  createRateLimiter,
  type RateLimiter,
  type RequestIpServer,
} from '../lib/rate-limit.js';
import type { IShareStore } from '../chats/shares/store.js';
import type { IChatRegistry } from '../chats/store.js';
import type {
  PublicSharedChatSnapshot,
  RevokeShareResponse,
  ShareChatResponse,
  SharedChatMessagePage,
  ShareStatusResponse,
} from '../../../../../common/share-types.ts';
import type { SharedChatMessages } from '../chats/shares/store.js';
import type { TranscriptViewReader } from '../ledger/view-reader.js';
import {
  injectSharedChatContext,
  renderStandaloneSharedHtml,
} from '../chats/shares/page.ts';
import { loadSpaShell } from './static.js';
import { getBasePath, getPublicUrl } from '../config.js';
import { extractFirstLine } from '../lib/text.js';
import type { RouteHandler, RouteMap } from '../lib/http-route-types.js';
import type { ChatMetadata } from '../chats/metadata-store.js';
import { isDomainError } from '../../common/domain-error.js';
import { jsonError, jsonErrorFromUnknown } from '../../common/http-error.js';
import {
  injectAppTitleIntoShell,
  resolvePublicAppTitle,
} from '../app-title.js';

interface SettingsDep {
  getChatName(chatId: string): string | null;
  getUiSettings(): Record<string, unknown>;
  getRemoteSettingsVersion(): number;
}

interface MetadataDep {
  getChatMetadata(chatId: string): ChatMetadata | null;
}

export type ShareTranscriptSnapshotPort = Pick<TranscriptViewReader, 'withStoredSnapshot'>;


function extractLlmTokenFromPath(pathname: string): string | null {
  const match = pathname.match(/^\/shared\/llm\/([^/]+)$/);
  if (!match?.[1]) return null;

  try {
    return decodeURIComponent(match[1]);
  } catch {
    return null;
  }
}

function extractShareTokenFromPath(pathname: string): string | null {
  const match = pathname.match(/^\/shared\/([^/]+)$/);
  if (!match?.[1]) return null;

  try {
    return decodeURIComponent(match[1]);
  } catch {
    return null;
  }
}

const MAX_SHARED_CHAT_PAGE_SIZE = 200;
const NO_STORE = 'no-cache, no-store, must-revalidate';
// Keeps share links out of search indexes and archives once posted somewhere public,
// and keeps the token out of the Referer sent to sites a shared transcript links to.
const PUBLIC_SHARE_HEADERS: Readonly<Record<string, string>> = {
  'X-Robots-Tag': 'noindex, nofollow, noarchive',
  'Referrer-Policy': 'no-referrer',
};

// Bounds unauthenticated token probing per client across every public share route, so a
// prober cannot sidestep the limit by switching to the page or plain-text variant. A reader
// fetches 200 messages per request, so scrolling a long transcript stays well under this budget.
export const SHARED_CHAT_RATE_LIMIT_WINDOW_MS = 60_000;
export const SHARED_CHAT_RATE_LIMIT_MAX_REQUESTS = 60;
// Rejected attempts extend the cooldown, so only a full quiet window guarantees admission.
const SHARED_CHAT_RETRY_AFTER_SECONDS = SHARED_CHAT_RATE_LIMIT_WINDOW_MS / 1_000;

const defaultSharedChatLimiter = createRateLimiter({
  windowMs: SHARED_CHAT_RATE_LIMIT_WINDOW_MS,
  maxRequests: SHARED_CHAT_RATE_LIMIT_MAX_REQUESTS,
});

function htmlResponse(html: string, llmPath?: string): Response {
  const headers: Record<string, string> = {
    'Content-Type': 'text/html; charset=utf-8',
    'Cache-Control': NO_STORE,
    Vary: 'Accept',
  };
  if (llmPath) {
    headers.Link = `<${llmPath}>; rel="alternate"; type="text/plain"`;
  }
  return new Response(html, {
    headers,
  });
}

function parseMessageCursor(
  value: string | null,
  totalMessages: number,
): number {
  if (value === null) return totalMessages;
  if (!/^\d+$/.test(value)) return totalMessages;
  const parsed = Number(value);
  if (!Number.isSafeInteger(parsed)) return totalMessages;
  return Math.max(0, Math.min(parsed, totalMessages));
}

function parsePageSize(value: string | null, totalMessages: number): number {
  // Preserve the original full-snapshot API when pagination is not requested.
  if (value === null) return totalMessages;
  if (!/^\d+$/.test(value)) return MAX_SHARED_CHAT_PAGE_SIZE;
  return Math.max(1, Math.min(Number(value), MAX_SHARED_CHAT_PAGE_SIZE));
}

type SharedRepresentation = 'html' | 'text';

interface AcceptMatch {
  quality: number;
  specificity: number;
  position: number;
}

function matchAcceptedType(
  accept: string,
  candidate: 'text/html' | 'text/plain',
): AcceptMatch | null {
  const [candidateType, candidateSubtype] = candidate.split('/');
  let best: AcceptMatch | null = null;

  for (const [position, entry] of accept.split(',').entries()) {
    const [rawRange, ...rawParameters] = entry.split(';');
    const [type, subtype] = rawRange.trim().toLowerCase().split('/');
    if (!type || !subtype) continue;
    if (type !== '*' && type !== candidateType) continue;
    if (subtype !== '*' && subtype !== candidateSubtype) continue;

    let quality = 1;
    for (const parameter of rawParameters) {
      const [name, value] = parameter.split('=').map((part) => part.trim());
      if (name?.toLowerCase() !== 'q') continue;
      const parsed = Number(value);
      quality =
        Number.isFinite(parsed) && parsed >= 0 && parsed <= 1 ? parsed : 0;
    }

    const specificity = type === '*' ? 0 : subtype === '*' ? 1 : 2;
    const match = { quality, specificity, position };
    if (
      !best ||
      specificity > best.specificity ||
      (specificity === best.specificity && quality > best.quality)
    ) {
      best = match;
    }
  }

  return best;
}

function negotiateSharedRepresentation(
  request: Request,
): SharedRepresentation | null {
  const accept = request.headers.get('accept')?.trim();
  // Preserve direct readability for generic agents and crawlers. Browser
  // navigations explicitly advertise text/html.
  if (!accept) return 'text';

  const candidates: Array<{
    representation: SharedRepresentation;
    match: AcceptMatch;
  }> = [];
  const text = matchAcceptedType(accept, 'text/plain');
  const html = matchAcceptedType(accept, 'text/html');
  if (text && text.quality > 0)
    candidates.push({ representation: 'text', match: text });
  if (html && html.quality > 0)
    candidates.push({ representation: 'html', match: html });

  candidates.sort(
    (left, right) =>
      right.match.quality - left.match.quality ||
      right.match.specificity - left.match.specificity ||
      left.match.position - right.match.position,
  );
  return candidates[0]?.representation ?? null;
}

// Streams the transcript rendered when the share was published.
function plainTextResponse(textPath: string): Response {
  return new Response(Bun.file(textPath), {
    headers: {
      'Content-Type': 'text/plain; charset=utf-8',
      'Cache-Control': NO_STORE,
      Vary: 'Accept',
    },
  });
}

function publicJsonError(message: string, status: number): Response {
  const response = jsonError(message, status);
  response.headers.set('Cache-Control', NO_STORE);
  return response;
}

function withShareStorageErrors(handler: RouteHandler): RouteHandler {
  return async (...args) => {
    try {
      return await handler(...args);
    } catch (error) {
      if (!isDomainError(error)) throw error;
      const response = jsonErrorFromUnknown(error);
      response.headers.set('Cache-Control', NO_STORE);
      return response;
    }
  };
}

// Serves a share route without authentication. The HTTP wrapper adds the public share
// headers to every response, including shutdown and unhandled-error responses.
function publicShareRoute(handler: RouteHandler): RouteHandler {
  return markRouteNoAuth(markRouteResponseHeaders(withShareStorageErrors(handler), PUBLIC_SHARE_HEADERS));
}

// Builds a GetSharedChatResponse around the page's messages as stored, so serving a page
// never parses or re-encodes them.
function sharedChatPageResponse(
  shared: SharedChatMessages,
  page: SharedChatMessagePage,
): Response {
  const { shareToken, title, agentId, model, sharedAt, frozenMessageCount } = shared.header;
  const snapshot: Omit<PublicSharedChatSnapshot, 'messages'> = { shareToken, title, agentId, model, sharedAt, frozenMessageCount };
  const snapshotFields = JSON.stringify(snapshot).slice(0, -1);
  const messages = shared.messages.join(',');
  return new Response(
    `{"snapshot":${snapshotFields},"messages":[${messages}]},"page":${JSON.stringify(page)}}`,
    { headers: { 'Content-Type': 'application/json;charset=utf-8', 'Cache-Control': NO_STORE } },
  );
}

export default function createShareRoutes(
  shareStore: IShareStore,
  registry: IChatRegistry,
  settings: SettingsDep,
  metadata: MetadataDep,
  transcripts: ShareTranscriptSnapshotPort,
  options: { sharedChatLimiter?: Pick<RateLimiter, 'check'> } = {},
): RouteMap {
  const sharedChatLimiter = options.sharedChatLimiter ?? defaultSharedChatLimiter;

  function rateLimited(request: Request, server: unknown): Response | null {
    const limited = sharedChatLimiter.check(request, server as RequestIpServer | undefined);
    if (!limited) return null;
    limited.headers.set('Retry-After', String(SHARED_CHAT_RETRY_AFTER_SECONDS));
    limited.headers.set('Cache-Control', NO_STORE);
    return limited;
  }

  // POST /api/v1/chats/share - Creates or returns existing share.
  async function postShareChat(
    body: Record<string, unknown>,
    request: Request,
  ): Promise<Response> {
    try {
      const chatId = String(body.chatId || '').trim();
      if (!chatId) {
        return jsonError('chatId is required', 400);
      }

      const session = registry.getChat(chatId);
      if (!session) {
        return jsonError('Session not found', 404);
      }

      const snapshot = await transcripts.withStoredSnapshot(chatId, (capture) => {
        const meta = metadata.getChatMetadata(chatId);
        const overrideTitle = settings.getChatName(chatId);
        const title = extractFirstLine(
          (overrideTitle || meta?.firstMessage || 'Untitled Chat') as string,
        );

        // Republishing keeps the chat's existing token and replaces its snapshot.
        return shareStore.publish(chatId, {
          chatId,
          title,
          agentId: session.agentId as string,
          model: session.model as string,
          projectPath: session.projectPath as string,
          sharedAt: new Date().toISOString(),
          contentStartOrdinal: capture.contentStartOrdinal,
          origin: {
            transcriptViewId: capture.transcriptViewId,
            lastOrdinal: capture.lastOrdinal,
          },
        }, capture.rows, request.signal);
      }, request.signal);

      const resp: ShareChatResponse = {
        success: true,
        shareToken: snapshot.shareToken,
        shareUrl: `${getBasePath()}/shared/${snapshot.shareToken}`,
      };
      return Response.json(resp);
    } catch (error: unknown) {
      return jsonErrorFromUnknown(error);
    }
  }

  // DELETE /api/v1/chats/share?chatId=X - Revokes a share.
  async function deleteShareChat(
    _request: Request,
    url: URL,
  ): Promise<Response> {
    const chatId = url.searchParams.get('chatId');
    if (!chatId) {
      return jsonError('chatId query parameter is required', 400);
    }

    try {
      const revoked = await shareStore.revokeShareByChatId(chatId);
      if (!revoked) return jsonError('Share not found', 404);
      const resp: RevokeShareResponse = { success: true };
      return Response.json(resp);
    } catch (error: unknown) {
      return jsonErrorFromUnknown(error);
    }
  }

  // GET /api/v1/chats/share/status?chatId=X - Checks share status.
  async function getShareStatus(
    _request: Request,
    url: URL,
  ): Promise<Response> {
    const chatId = url.searchParams.get('chatId');
    if (!chatId) {
      return jsonError('chatId query parameter is required', 400);
    }

    const existing = shareStore.getEntryByChatId(chatId);
    const resp: ShareStatusResponse = existing
      ? {
          isShared: true,
          shareToken: existing.shareToken,
          shareUrl: `${getBasePath()}/shared/${existing.shareToken}`,
          sharedAt: existing.sharedAt,
        }
      : { isShared: false };
    return Response.json(resp);
  }

  // GET /api/v1/shared - Public endpoint, returns snapshot by token.
  const getSharedChat: RouteHandler = async function getSharedChat(
    request: Request,
    url: URL,
    server,
  ): Promise<Response> {
    const limited = rateLimited(request, server);
    if (limited) return limited;

    // A missing token takes the same lookup as an unknown one, so neither its response
    // nor its path through the store distinguishes it.
    const token = url.searchParams.get('token') ?? '';
    let page: SharedChatMessagePage | undefined;
    const shared = await shareStore.getMessages(token, header => {
      const totalMessages = header.messageCount;
      const requestedBefore = url.searchParams.get('before');
      const requestedVersion = url.searchParams.get('version');
      const cursorIsStale = requestedBefore !== null && requestedVersion !== null
        && requestedVersion !== header.sharedAt;
      const end = parseMessageCursor(cursorIsStale ? null : requestedBefore, totalMessages);
      const pageSize = parsePageSize(url.searchParams.get('limit'), totalMessages);
      const start = Math.max(0, end - pageSize);
      page = {
        snapshotVersion: header.sharedAt,
        totalMessages,
        start,
        end,
        nextBefore: start > 0 ? start : null,
        ...(cursorIsStale ? { reset: true } : {}),
      };
      return { start, end };
    });
    if (!shared) {
      return publicJsonError('Share not found', 404);
    }

    return sharedChatPageResponse(shared, page!);
  };

  // Serves a plain text transcript at /shared/llm/:token for LLM consumption.
  const getLlmTranscript: RouteHandler = async function getLlmTranscript(
    request: Request,
    url: URL,
    server,
  ): Promise<Response> {
    const limited = rateLimited(request, server);
    if (limited) return limited;

    // An undecodable token takes the same lookup as an unknown one.
    const token = extractLlmTokenFromPath(url.pathname) ?? '';
    const textPath = await shareStore.getTextPath(token);
    if (!textPath) {
      return publicJsonError('Share not found', 404);
    }

    return plainTextResponse(textPath);
  };

  // Serves the shared chat page at /shared/:token. Enriches the SPA shell with
  // share metadata and bounded transcript discovery so large chats stay fast.
  const getSharedChatPage: RouteHandler = async function getSharedChatPage(
    request: Request,
    url: URL,
    server,
  ): Promise<Response> {
    const limited = rateLimited(request, server);
    if (limited) return limited;

    const shell = await loadSpaShell();
    const token = extractShareTokenFromPath(url.pathname);
    const snapshot = token ? await shareStore.getHeader(token) : null;
    const appTitle = resolvePublicAppTitle(
      settings.getUiSettings(),
      settings.getRemoteSettingsVersion(),
    );

    // Without a snapshot, fall back to the unmodified shell so the client renders
    // its own not-found view (and keeps client-side routing intact).
    if (!snapshot || !token) {
      return shell
        ? htmlResponse(injectAppTitleIntoShell(shell, appTitle))
        : new Response('Not found', { status: 404 });
    }

    const representation = negotiateSharedRepresentation(request);
    if (representation === 'text') {
      const textPath = await shareStore.getTextPath(token);
      return textPath ? plainTextResponse(textPath) : new Response('Not found', { status: 404 });
    }
    if (!representation) {
      return new Response('Not acceptable', {
        status: 406,
        headers: { 'Cache-Control': NO_STORE, Vary: 'Accept' },
      });
    }

    const basePath = getBasePath();
    const publicBase = getPublicUrl() ?? `${url.origin}${basePath}/`;
    const canonicalUrl = new URL(`shared/${encodeURIComponent(token)}`, publicBase).href;
    const llmPath = `${basePath}/shared/llm/${encodeURIComponent(token)}`;
    const html = shell
      ? injectSharedChatContext(shell, snapshot, token, canonicalUrl, appTitle, basePath)
      : renderStandaloneSharedHtml(snapshot, token, canonicalUrl, appTitle, basePath);
    return htmlResponse(html, llmPath);
  };

  return {
    '/api/v1/chats/share': {
      POST: withJsonBody(postShareChat),
      DELETE: deleteShareChat,
    },
    '/api/v1/chats/share/status': { GET: withShareStorageErrors(getShareStatus) },
    '/api/v1/shared': { GET: publicShareRoute(getSharedChat) },
    '/shared/:token': { GET: publicShareRoute(getSharedChatPage) },
    '/shared/llm/:token': { GET: publicShareRoute(getLlmTranscript) },
  };
}

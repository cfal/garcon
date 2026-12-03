import type { ServerWebSocket, WebSocketHandler } from 'bun';
import { MAX_FRAME_BYTES, type NoiseSocketData } from '@cfal/noise-ws';
import { WsFaultMessage } from '../../../../../common/ws-events.js';
import type { ServerConfig } from '../config.js';
import type { Logger } from '../../common/log.js';
import type { WebSocketAdmissionController } from '../../common/websocket-capacity.js';
import type { PrimaryWsHandler } from './primary.js';
import type { PrimarySocketDelivery, PrimaryWebSocketData } from './primary-delivery.js';
import { PRIMARY_WEBSOCKET_TRANSPORT_OPTIONS } from './transport.js';
import { decodeWebSocketMessage, sendWebSocketJson } from './utils.js';
import { isCurrentBrowserPrincipal } from '../auth/token.js';
import { getAuthStore } from '../auth/store.js';
import type { ServerPrincipal } from '../lib/http-route-types.js';
import { AUTH_REVOKED_CLOSE_CODE, AUTH_REVOKED_CLOSE_REASON,
  AUTH_UNAVAILABLE_CLOSE_CODE, AUTH_UNAVAILABLE_CLOSE_REASON } from '../../../../../common/ws-auth.js';

interface PrimaryConnectionData extends PrimaryWebSocketData {
  kind: 'primary';
}

export type WsConnectionData = PrimaryConnectionData | NoiseSocketData;

function isPrimarySocket(socket: ServerWebSocket<WsConnectionData>): socket is ServerWebSocket<PrimaryConnectionData> {
  return socket.data.kind === 'primary';
}

function isExecutionSocket(socket: ServerWebSocket<WsConnectionData>): socket is ServerWebSocket<NoiseSocketData> {
  return socket.data.kind === 'noise-ws';
}

function browserAuthRejection(principal: ServerPrincipal): { code: number; reason: string } | null {
  if (isCurrentBrowserPrincipal(principal)) return null;
  if (getAuthStore().isUnavailable) return { code: AUTH_UNAVAILABLE_CLOSE_CODE, reason: AUTH_UNAVAILABLE_CLOSE_REASON };
  return { code: AUTH_REVOKED_CLOSE_CODE, reason: AUTH_REVOKED_CLOSE_REASON };
}

export function createServerSocketHandlers(options: {
  primary: Pick<PrimaryWsHandler, 'open' | 'message' | 'drain' | 'close'>;
  admission: Pick<WebSocketAdmissionController, 'confirm' | 'release'>;
  config: Pick<ServerConfig, 'wsIdleTimeoutSeconds' | 'wsBackpressureLimit' | 'wsMaxPayloadLength'>;
  logger: Pick<Logger, 'error'>;
  execution: WebSocketHandler<NoiseSocketData>;
  delivery: PrimarySocketDelivery;
}): WebSocketHandler<WsConnectionData> {
  const { primary, admission, config, logger, execution, delivery } = options;
  return {
    ...PRIMARY_WEBSOCKET_TRANSPORT_OPTIONS,
    idleTimeout: config.wsIdleTimeoutSeconds,
    sendPings: true,
    // Browser delivery enforces its own smaller outbound budget.
    backpressureLimit: Math.max(config.wsBackpressureLimit, 32 * 1024 * 1024),
    closeOnBackpressureLimit: true,
    maxPayloadLength: Math.max(config.wsMaxPayloadLength, MAX_FRAME_BYTES),
    open(ws) {
      if (isExecutionSocket(ws)) { execution.open?.(ws); return; }
      if (!isPrimarySocket(ws)) return;
      const rejection = browserAuthRejection(ws.data.principal);
      if (rejection) {
        admission.release(ws.data.connectionId);
        ws.close(rejection.code, rejection.reason);
        return;
      }
      const result = admission.confirm(ws.data.connectionId);
      if (!result.ok) { ws.close(1013, result.reason); return; }
      const peer = delivery.add(ws);
      if (peer.readyState === 1) primary.open(peer);
    },
    async message(ws, message) {
      if (isExecutionSocket(ws)) { execution.message(ws, message); return; }
      if (!isPrimarySocket(ws)) return;
      const peer = delivery.get(ws);
      if (!peer || peer.readyState !== 1) return;
      const rejection = browserAuthRejection(peer.data.principal);
      if (rejection) {
        const retired = delivery.remove(ws);
        try { if (retired) primary.close(retired, rejection.code, rejection.reason); }
        finally { admission.release(ws.data.connectionId); ws.close(rejection.code, rejection.reason); }
        return;
      }
      const bytes = typeof message === 'string' ? Buffer.byteLength(message) : message.byteLength;
      if (bytes > config.wsMaxPayloadLength) {
        peer.close(1009, 'Message exceeds the configured size limit');
        return;
      }
      let data;
      try { data = JSON.parse(decodeWebSocketMessage(message)); }
      catch { sendWebSocketJson(peer, new WsFaultMessage('Malformed JSON')); return; }
      try { await primary.message(peer, data); }
      catch (error) {
        logger.error('primary WebSocket message failed:', error);
        sendWebSocketJson(peer, new WsFaultMessage('WebSocket operation failed'));
      }
    },
    drain(ws) {
      if (isExecutionSocket(ws)) execution.drain?.(ws);
      else if (isPrimarySocket(ws)) {
        const peer = delivery.get(ws);
        if (peer?.readyState === 1) primary.drain(peer);
      }
    },
    close(ws, code, reason) {
      if (isExecutionSocket(ws)) { execution.close?.(ws, code, reason); return; }
      if (!isPrimarySocket(ws)) return;
      const peer = delivery.remove(ws);
      try { if (peer) primary.close(peer, code, reason); }
      finally { admission.release(ws.data.connectionId); }
    },
  };
}

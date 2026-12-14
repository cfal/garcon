import { parseBrowserPreviewServerMessage, type BrowserPreviewClientMessage, type BrowserPreviewServerMessage } from '../../contract/ws-protocol.js';
import { Deferred, withTimeout } from './deferred.js';
import type { GarconTestClient } from './garcon-client.js';

export class BrowserPreview {
  readonly closed = new Deferred<number>();
  readonly #opened = new Deferred<void>();
  #frames = new Map<string, Deferred<BrowserPreviewServerMessage>>();
  #received = 0;

  private constructor(private readonly socket: WebSocket) {
    socket.binaryType = 'arraybuffer';
    socket.onopen = () => {
      if (socket.protocol === 'garcon-v1') this.#opened.resolve();
      else this.#opened.reject(new Error('Incorrect preview protocol'));
    };
    socket.onerror = () => this.#opened.reject(new Error('Preview handshake rejected'));
    socket.onclose = event => {
      this.#opened.reject(new Error('Preview closed before opening'));
      this.closed.resolve(event.code);
    };
    socket.onmessage = event => {
      const frame = parseBrowserPreviewServerMessage(event.data);
      if (!frame || !this.#slot(frame.watchId).resolve(frame)) throw new Error('Unexpected preview delivery');
      this.#received++;
    };
  }

  static async connect(client: GarconTestClient, options: { ticket?: string; port?: string } = {}) {
    const child = new BrowserPreview(client.openBrowserPreview(options.ticket ?? await client.previewTicket(), options.port));
    try {
      await withTimeout(child.#opened.promise, 5000, () => 'Preview upgrade timed out');
      return child;
    } catch (error) {
      child.socket.close();
      throw error;
    }
  }

  get received() { return this.#received; }

  #slot(watchId: string) {
    let slot = this.#frames.get(watchId);
    if (!slot) {
      slot = new Deferred<BrowserPreviewServerMessage>();
      this.#frames.set(watchId, slot);
    }
    return slot;
  }

  async next(watchId: string, timeoutMs = 10_000) {
    const frame = await withTimeout(this.#slot(watchId).promise, timeoutMs, () => `Missing preview frame after ${this.#received}`);
    this.#frames.delete(watchId);
    return frame;
  }

  ack({ executorId, runtimeId, tabId, watchId, seq }: BrowserPreviewServerMessage) {
    this.socket.send(JSON.stringify({ type: 'browser-frame-ack', executorId, runtimeId, tabId, watchId, seq } satisfies BrowserPreviewClientMessage));
  }

  close() { this.socket.close(); }
}

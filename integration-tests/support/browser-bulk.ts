import { parseBulkServerMessage, type BulkClientMessage, type BulkServerMessage } from '../../contract/ws-protocol.js';
import { Deferred, withTimeout } from './deferred.js';
import type { GarconTestClient } from './garcon-client.js';

export class BrowserBulk {
  readonly closed = new Deferred<number>();
  readonly #opened = new Deferred<void>();
  #next = new Deferred<BulkServerMessage>();
  #received = 0;

  private constructor(private readonly socket: WebSocket) {
    socket.onopen = () => {
      if (socket.protocol === 'garcon-v1') this.#opened.resolve();
      else this.#opened.reject(new Error('Incorrect bulk protocol'));
    };
    socket.onerror = () => this.#opened.reject(new Error('Bulk handshake rejected'));
    socket.onclose = event => {
      this.#opened.reject(new Error('Bulk closed before opening'));
      this.closed.resolve(event.code);
    };
    socket.onmessage = event => {
      const frame = parseBulkServerMessage(JSON.parse(event.data));
      if (!frame || !this.#next.resolve(frame)) throw new Error('Unexpected bulk delivery');
      this.#received++;
    };
  }

  static async connect(client: GarconTestClient, options: { ticket?: string; port?: string } = {}) {
    const child = new BrowserBulk(client.openBulk(options.ticket ?? await client.bulkTicket(), options.port));
    try {
      await withTimeout(child.#opened.promise, 5000, () => 'Bulk upgrade timed out');
      return child;
    } catch (error) {
      child.socket.close();
      throw error;
    }
  }

  get received() { return this.#received; }

  async next(watchId: string, timeoutMs = 10_000) {
    const frame = await withTimeout(this.#next.promise, timeoutMs, () => `Missing bulk frame after ${this.#received}`);
    this.#next = new Deferred();
    if (frame.watchId !== watchId) throw new Error('Wrong watch generation');
    return frame;
  }

  ack({ executorId, runtimeId, tabId, watchId, seq }: BulkServerMessage) {
    this.socket.send(JSON.stringify({ type: 'browser-frame-ack', executorId, runtimeId, tabId, watchId, seq } satisfies BulkClientMessage));
  }

  close() { this.socket.close(); }
}

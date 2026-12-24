import { Deferred, withTimeout } from './deferred.js';

export class HeldOpenAiRequest<Request> {
  readonly #received = new Deferred<Request>();
  readonly #response = new Deferred<Response>();
  readonly #aborted = new Deferred<Request>();
  #accepted = false;
  #released = false;
  #abortExpected = false;

  constructor(private readonly label: string, private readonly abortMessage: string) {
    void this.#received.promise.catch(() => undefined);
  }

  get received(): Promise<Request> {
    return withTimeout(this.#received.promise, 10_000,
      () => `Timed out waiting for a held ${this.label}`);
  }

  accept(request: Request): Promise<Response> {
    this.#accepted = true;
    this.#received.resolve(request);
    return this.#response.promise;
  }

  expectAbort(): Promise<Request> {
    this.allowAbort();
    return withTimeout(this.#aborted.promise, 10_000,
      () => `Timed out waiting for the held ${this.label} to abort`);
  }

  allowAbort(): void {
    this.#abortExpected = true;
  }

  protected get canReleaseWhenReceived(): boolean {
    return !this.#received.settled || !this.#response.settled;
  }

  protected release(response: Response): boolean {
    const released = this.#response.resolve(response);
    this.#released = released || this.#released;
    return released;
  }

  protected releaseWhenReceived(createResponse: (request: Request) => Response, onReleased?: (request: Request) => void): void {
    void this.#received.promise.then(
      (request) => {
        if (this.release(createResponse(request))) onReleased?.(request);
      },
      () => undefined,
    );
  }

  observeAbort(request: Request): void {
    this.#aborted.resolve(request);
    this.#response.resolve(Response.json({ error: { message: this.abortMessage } }, { status: 499 }));
  }

  validationIssue(): string | null {
    if (!this.#accepted || this.#released) return null;
    if (this.#aborted.settled && this.#abortExpected) return null;
    if (this.#aborted.settled) return `Held ${this.label} aborted without an explicit expectation`;
    return `Held ${this.label} remained unresolved`;
  }

  cancel(reason: unknown): void {
    this.#received.reject(reason);
    this.#response.resolve(Response.json(
      { error: { message: reason instanceof Error ? reason.message : String(reason) } },
      { status: 503 },
    ));
  }
}

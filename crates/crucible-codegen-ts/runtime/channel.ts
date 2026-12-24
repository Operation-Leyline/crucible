/** Backoff after an established channel disconnects. */
export interface ChannelReconnectConfig {
  /** Consecutive reconnect attempts per disconnect. Defaults to 8. */
  readonly maxAttempts?: number;
  /** Initial full-jitter backoff ceiling in milliseconds. Defaults to 250. */
  readonly baseDelayMs?: number;
  /** Maximum full-jitter backoff ceiling in milliseconds. Defaults to 30,000. */
  readonly maxDelayMs?: number;
}

/** Configure a WebSocket channel independently of HTTP calls. */
export interface ChannelConfig<Input> {
  /** Service base URL. HTTP(S) becomes WS(S) and the modeled path is appended. */
  readonly endpoint?: string;
  /** Complete WebSocket URL, such as an API Gateway stage URL. */
  readonly url?: string;
  /** Bearer credentials, requested again on every connection attempt. Sent only over WSS, or over WS to this machine. */
  readonly token?: TokenProvider;
  /**
   * Allows credentials over unencrypted `ws` to another machine, where anyone on the network
   * path can read and reuse them. Off by default: such a connection is refused before anything is
   * sent. This machine (`localhost`, `*.localhost`, `127.0.0.0/8`, `::1`) needs no setting.
   */
  readonly allowPlaintextCredentials?: boolean;
  /** Time allowed for credentials and the handshake. Defaults to 30 seconds. */
  readonly connectTimeoutMs?: number;
  /** Reconnect after a lost connection. Defaults to 8 attempts with full jitter. */
  readonly reconnect?: ChannelReconnectConfig | false;
  /** A modeled message sent periodically while connected. Defaults to four minutes when enabled. */
  readonly keepalive?: { readonly message: Exclude<Input, UnknownUnion>; readonly intervalMs?: number };
  /** Cancels both the initial connection and subsequent work. */
  readonly signal?: AbortSignal;
}

export class ChannelError extends Error {
  constructor(readonly kind: "handshake" | "credentials" | "invalid" | "tooLarge" | "notConnected" | "backpressure", message: string) {
    super(message);
    this.name = "ChannelError";
  }
}

export type ChannelEvent<Message> =
  | { readonly kind: "message"; readonly message: Message }
  | { readonly kind: "invalid"; readonly error: ChannelError }
  | { readonly kind: "disconnected"; readonly code: number }
  | { readonly kind: "reconnected" }
  | { readonly kind: "closed"; readonly error?: ChannelError };

const CHANNEL_PROTOCOL = "crucible.json.v1";
const CHANNEL_LIMIT = 128 * 1024;
const CHANNEL_QUEUE_LIMIT = 64;
const channelUtf8 = new TextEncoder();

function channelText(text: string): string {
  if (text.length > CHANNEL_LIMIT || channelUtf8.encode(text).byteLength > CHANNEL_LIMIT) {
    throw new ChannelError("tooLarge", "channel message exceeds 128 KiB");
  }
  return text;
}

function sendText(schema: Schema, message: unknown): string {
  try {
    return channelText(stringifyJson(toWire(schema, object(message))));
  } catch (error) {
    if (error instanceof ChannelError) throw error;
    throw new ChannelError("invalid", "message does not match the channel's client model");
  }
}

function channelUrl<Input>(config: ChannelConfig<Input>, fallback: string | undefined, path: string): URL {
  const endpoint = config.url ?? config.endpoint ?? fallback;
  if (!endpoint) throw new TypeError("pass endpoint or url in the channel config");
  const url = new URL(endpoint);
  if (url.username || url.password || url.search || url.hash || !["http:", "https:", "ws:", "wss:"].includes(url.protocol)) {
    throw new TypeError("channel URL must be HTTP(S) or WS(S) without credentials, query, or fragment");
  }
  if (url.protocol === "http:") url.protocol = "ws:";
  if (url.protocol === "https:") url.protocol = "wss:";
  if (!config.url) url.pathname = url.pathname.replace(/\/+$/, "") + path;
  return url;
}

function channelTime(value: number): number {
  if (!Number.isSafeInteger(value) || value < 1 || value > 2_147_483_647) {
    throw new TypeError("channel timeouts and intervals must be positive timer values in milliseconds");
  }
  return value;
}

class ChannelSettings<Input> {
  readonly url: URL;
  readonly retry: Required<ChannelReconnectConfig>;
  readonly timeout: number;
  readonly token?: TokenProvider;
  readonly allowPlaintext: boolean;
  readonly keepalive?: { readonly text: string; readonly interval: number };
  readonly signal?: AbortSignal;

  constructor(config: ChannelConfig<Input>, fallback: string | undefined, path: string, bearer: boolean, schema: Schema) {
    this.url = channelUrl(config, fallback, path);
    this.token = bearer ? config.token : undefined;
    this.allowPlaintext = config.allowPlaintextCredentials ?? false;
    this.signal = config.signal;
    this.timeout = channelTime(config.connectTimeoutMs ?? 30_000);
    const retry = config.reconnect || {};
    this.retry = {
      maxAttempts: config.reconnect === false ? 0 : retry.maxAttempts ?? 8,
      baseDelayMs: channelTime(retry.baseDelayMs ?? 250),
      maxDelayMs: channelTime(retry.maxDelayMs ?? 30_000),
    };
    if (!Number.isSafeInteger(this.retry.maxAttempts) || this.retry.maxAttempts < 0) {
      throw new TypeError("channel maxAttempts must be a nonnegative integer");
    }
    if (config.keepalive) {
      this.keepalive = {
        text: sendText(schema, config.keepalive.message),
        interval: channelTime(config.keepalive.intervalMs ?? 240_000),
      };
    }
  }
}

/** An open channel. Consume messages directly, or use events() for protocol and connection events. */
export class ChannelConnection<Input, Message> implements AsyncIterable<Message> {
  readonly #lifetime = new AbortController();
  readonly #stream: ReadableStream<ChannelEvent<Message>>;
  #controller!: ReadableStreamDefaultController<ChannelEvent<Message>>;
  #socket?: WebSocket;
  readonly #settings: ChannelSettings<Input>;
  readonly #input: Schema;
  readonly #output: Schema;

  private constructor(settings: ChannelSettings<Input>, input: Schema, output: Schema) {
    this.#settings = settings;
    this.#input = input;
    this.#output = output;
    this.#stream = new ReadableStream({
      start: controller => { this.#controller = controller; },
    }, { highWaterMark: CHANNEL_QUEUE_LIMIT });
    if (settings.signal?.aborted) this.close();
    else settings.signal?.addEventListener("abort", this.#abort, { once: true });
  }

  /** @internal Generated channel functions supply the wire schemas. */
  static async open<I, M>(settings: ChannelSettings<I>, input: Schema, output: Schema): Promise<ChannelConnection<I, M>> {
    const channel = new ChannelConnection<I, M>(settings, input, output);
    try {
      await channel.#dial(false);
      return channel;
    } catch (error) {
      channel.close();
      throw error;
    }
  }

  get connected(): boolean {
    return this.#socket?.readyState === WebSocket.OPEN;
  }

  /** Send once over the current connection. */
  send(message: Exclude<Input, UnknownUnion>): void {
    if (!this.connected) throw new ChannelError("notConnected", "channel is not connected");
    this.#send(sendText(this.#input, message));
  }

  close(): void { this.#finish(); }

  [Symbol.asyncIterator](): AsyncIterableIterator<Message> {
    return this.#iterate(event => event.kind === "message" ? { value: event.message } : undefined);
  }

  /** Observe invalid messages, reconnects and closure alongside valid messages. */
  events(): AsyncIterableIterator<ChannelEvent<Message>> {
    return this.#iterate(event => ({ value: event }));
  }

  #iterate<T>(select: (event: ChannelEvent<Message>) => { value: T } | undefined): AsyncIterableIterator<T> {
    const reader = this.#stream.getReader();
    const done = { done: true, value: undefined } as const;
    let finished = false;
    const finish = () => {
      finished = true;
      reader.releaseLock();
    };
    return {
      [Symbol.asyncIterator]() { return this; },
      next: async () => {
        while (!finished) {
          const result = await reader.read();
          if (finished) return done;
          if (result.done) {
            finish();
            return done;
          }
          const item = select(result.value);
          if (item) return { done: false, value: item.value };
        }
        return done;
      },
      return: async () => {
        if (!finished) {
          this.close();
          await reader.cancel();
          if (!finished) finish();
        }
        return done;
      },
    };
  }

  #abort = () => this.close();

  #finish(error?: ChannelError): void {
    if (this.#lifetime.signal.aborted) return;
    this.#lifetime.abort(new ChannelError("notConnected", "channel is closed"));
    this.#settings.signal?.removeEventListener("abort", this.#abort);
    this.#controller.enqueue(error ? { kind: "closed", error } : { kind: "closed" });
    this.#controller.close();
  }

  #emit(event: ChannelEvent<Message>): void {
    if (this.#lifetime.signal.aborted) return;
    if ((this.#controller.desiredSize ?? 0) <= 0) {
      this.#finish(new ChannelError("backpressure", "channel receive queue is full"));
      return;
    }
    this.#controller.enqueue(event);
  }

  #send(text: string): void {
    const socket = this.#socket;
    if (socket?.readyState !== WebSocket.OPEN) throw new ChannelError("notConnected", "channel is not connected");
    if (socket.bufferedAmount + channelUtf8.encode(text).byteLength > CHANNEL_QUEUE_LIMIT * CHANNEL_LIMIT) {
      throw new ChannelError("backpressure", "channel send buffer is full");
    }
    socket.send(text);
  }

  #receive(data: unknown): void {
    try {
      if (typeof data !== "string") throw new TypeError("expected channel text");
      const value = object(parseJson(channelText(data), true));
      this.#emit({ kind: "message", message: fromWire(this.#output, value) as Message });
    } catch (error) {
      this.#emit({ kind: "invalid", error: error instanceof ChannelError ? error
        : new ChannelError("invalid", "message does not match the channel's server model") });
    }
  }

  async #dial(reconnect: boolean): Promise<void> {
    const lifetime = this.#lifetime.signal;
    lifetime.throwIfAborted();
    const timeout = new AbortController();
    const expired = new ChannelError("handshake", "channel connection timed out");
    const timer = setTimeout(() => timeout.abort(expired), this.#settings.timeout);
    const signal = AbortSignal.any([lifetime, timeout.signal]);
    try {
      const provider = this.#settings.token;
      let token: string | undefined;
      try {
        token = typeof provider === "function" ? await abortable(Promise.resolve().then(provider), signal) : provider;
      } catch {
        signal.throwIfAborted();
        throw new ChannelError("credentials", "channel token provider failed");
      }
      signal.throwIfAborted();
      const protocols = [CHANNEL_PROTOCOL];
      if (token) {
        const url = this.#settings.url;
        if (url.protocol !== "wss:" && !this.#settings.allowPlaintext && !loopback(url.hostname)) {
          throw new ChannelError("credentials", `refusing to send channel credentials over an unencrypted connection to ${url.protocol}//${url.host}: use https or wss, or set allowPlaintextCredentials`);
        }
        if (token.trim() !== token || !/^[a-zA-Z0-9._~+\/-]+=*$/.test(token)) throw new ChannelError("credentials", "invalid channel bearer token");
        const encoded = toBase64(channelUtf8.encode(token)).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
        protocols.push("crucible.bearer." + encoded);
      }
      await this.#handshake(protocols, signal, reconnect);
    } finally {
      clearTimeout(timer);
    }
  }

  #handshake(protocols: string[], signal: AbortSignal, reconnect: boolean): Promise<void> {
    return new Promise((resolve, reject) => {
      const socket = new WebSocket(this.#settings.url, protocols);
      const listeners = new AbortController();
      const options = { signal: listeners.signal };
      const fail = (error: unknown) => {
        listeners.abort();
        if (socket.readyState < WebSocket.CLOSING) socket.close();
        reject(error);
      };
      const refused = () => fail(new ChannelError("handshake", "channel handshake failed or was refused"));
      signal.addEventListener("abort", () => fail(signal.reason), options);
      socket.addEventListener("error", refused, options);
      socket.addEventListener("close", refused, options);
      socket.addEventListener("open", () => {
        if (socket.protocol !== CHANNEL_PROTOCOL) return refused();
        listeners.abort();
        this.#serve(socket, reconnect);
        resolve();
      }, options);
    });
  }

  #serve(socket: WebSocket, reconnect: boolean): void {
    this.#socket = socket;
    const listeners = new AbortController();
    const options = { signal: listeners.signal };
    const stop = () => {
      clearInterval(timer);
      listeners.abort();
      this.#socket = undefined;
    };
    const heartbeat = this.#settings.keepalive;
    const timer = heartbeat && setInterval(() => {
      if (!this.connected) return;
      try {
        this.#send(heartbeat.text);
      } catch {
        // A missed heartbeat can never be replayed.
      }
    }, heartbeat.interval);
    this.#lifetime.signal.addEventListener("abort", () => {
      stop();
      if (socket.readyState < WebSocket.CLOSING) socket.close();
    }, options);
    socket.addEventListener("message", event => this.#receive(event.data), options);
    socket.addEventListener("close", event => {
      stop();
      this.#emit({ kind: "disconnected", code: event.code });
      void this.#reconnect();
    }, options);
    if (reconnect) this.#emit({ kind: "reconnected" });
  }

  async #reconnect(): Promise<void> {
    const signal = this.#lifetime.signal;
    const retry = this.#settings.retry;
    let lastError: ChannelError | undefined;
    for (let attempt = 1; attempt <= retry.maxAttempts && !signal.aborted; attempt++) {
      try {
        await sleep(backoff(attempt, retry), signal);
        await this.#dial(true);
        return;
      } catch (error) {
        if (signal.aborted) return;
        lastError = error instanceof ChannelError ? error : new ChannelError("handshake", "channel reconnect failed");
        if (lastError.kind === "credentials") break;
      }
    }
    this.#finish(lastError);
  }
}

/** @internal Open a generated channel with its static input and output schemas. */
export async function openChannel<I, M>(config: ChannelConfig<I>, endpoint: string | undefined, path: string, bearer: boolean, input: Schema, output: Schema): Promise<ChannelConnection<I, M>> {
  return ChannelConnection.open(new ChannelSettings(config, endpoint, path, bearer, input), input, output);
}

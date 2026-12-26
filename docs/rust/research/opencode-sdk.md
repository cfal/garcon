# OpenCode V2 HTTP and event stream

Garcon talks to the executor user's shared [OpenCode 2.6.4 service](https://github.com/anomalyco/opencode/tree/a448ad5c1c124f63b3395a2099a9f19269282247).
The Rust provider discovers or starts the authenticated service and
disconnects on shutdown. Other clients can keep using the service.

The provider reads one authenticated `GET /event` stream per registration.
Delivery IDs and assistant steps associate events with a turn. A session ID
alone cannot establish ownership. A disconnected stream can lose events.
Reload imports the native history through the session API.

The [message updater](https://github.com/anomalyco/opencode/blob/a448ad5c1c124f63b3395a2099a9f19269282247/packages/core/src/session/message-updater.ts)
records compaction as a message. Garcon publishes the boundary on its
owning operation and waits for execution settlement.

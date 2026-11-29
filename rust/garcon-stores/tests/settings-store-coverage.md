# Settings store coverage gaps

Original: `server/controller/settings/__tests__/store.test.js`.
The titles below are missing or have assertions beyond the cited Rust tests and replays.

## load/save roundtrip

- `loads and returns a settings file`
- `persists after save`
- `strips unknown top-level fields during load`
- `retains the durability fence when a migrated reload fails after rename`
- `discards pending notifications when explicit reload adopts different state`
- `serializes explicit reload behind durability confirmation`

## session name CRUD

- `getChatName returns null when unset`
- `setSessionName writes and getChatName reads`
- `setSessionName with empty string deletes the entry`
- `setSessionName with whitespace-only deletes the entry`
- `setSessionName trims whitespace`
- `setSessionNameIfAbsent preserves an explicit title queued first`
- `setSessionNameIfAbsent persists when no title exists`
- `removeSessionName deletes the entry`
- `removeSessionName is a no-op for missing keys`
- `emits session-name-changed when a non-empty name is set`
- `emits session-name-changed with empty string when name is cleared`
- `does not persist or emit when the normalized title is unchanged`
- `reconciles a post-rename title failure before evaluating a later setter`
- `publishes a recovered title change before a same-value retry returns`

## ui and paths settings

- `getUiSettings returns empty object by default`
- `setUiSettings merges a patch`
- `normalizes and persists hidden bash command patterns`
- `drops malformed hidden bash command patterns from loaded settings`
- `strips commit-only fields from title settings while preserving commit settings`
- `trims and persists app identity title settings`
- `clears app identity title settings with an empty object`
- `normalizes invalid app identity settings out of loaded files`
- `normalizes pinnedInsertPosition values`
- `getPathSettings returns empty object by default`
- `setPathSettings merges a patch`
- `sorts pinned project paths alphabetically when path settings change`
- `normalizes persisted pinned project paths on load`
- `increments remote settings version and emits changes for ui/path updates`
- `serves getter reads from cache until an explicit reload`

## folder CRUD

- `returns no folders by default`
- `adds, updates, and removes folders`
- `rejects duplicate folder IDs`
- `sanitizes malformed persisted folders on load`

## saved search CRUD

- `returns no saved searches by default`
- `adds, updates, and removes saved searches`
- `rejects duplicate saved search IDs`
- `reorders saved searches`
- `sanitizes malformed persisted saved searches on load`

## ordering list getters

- `getPinnedChatIds returns empty array by default`
- `getArchivedChatIds returns empty array by default`
- `getNormalChatIds returns empty array by default`
- `getPinnedChatIds reads from persisted settings`

## insertNormalChatIdTop

- `prepends to the list`
- `moves existing entry to top without duplicating`

## ensureInNormal

- `removes pinned chats, bumps the remote version, and emits changes`

## removeFromAllOrderLists

- `removes the id from pinned, normal, and archived`
- `is a no-op when id is not in any list`

## error handling

- `returns empty settings for missing file`
- `quarantines non-object settings and remains fail-closed`
- `normalizes invalid execution defaults on load`
- `keeps cached settings unchanged when a mutation save fails`

## togglePin

- `pins a normal chat and emits list-changed plus remote-settings-changed`
- `unpins a pinned chat and moves to normal`
- `respects pinnedInsertPosition=bottom`

## toggleArchive

- `archives a normal chat and emits list-changed`
- `unarchives a chat and moves to normal`
- `removes from pinned when archiving and emits remote-settings-changed`
- `confirms archive state after an uncertain $operation write`

## desired chat order state

- `pins once and preserves order, persistence, version, and events on retry`
- `reconciles a post-rename pin failure before evaluating a later setter`
- `publishes a recovered legacy pin mutation before a desired-state no-op`

## reorderChat

- `persists a placement and emits the generic list invalidation`
- `resolves the section after an earlier queued group mutation`

## concurrent mutation safety

- `does not lose ensureInNormal when setSessionName runs concurrently`
- `does not lose ensureInNormal when recordChatStartup runs concurrently`

## chat startup defaults

- `defaults to empty recents and initialized execution defaults`
- `recordChatStartup persists the full startup selection`
- `records endpoint-backed model targets`
- `maps a chat start agentSettings envelope into per-agent execution defaults`
- `keeps recordChatStartup best-effort when persistence fails`
- `moves duplicate recent targets to the front and caps the list`
- `normalizes invalid execution values recorded with startup`
- `updates execution defaults for one agent without changing recents`

## feature settings

- `persists the independent ticket command gate`
- `removes unknown fields from persisted command settings`
- `normalizes malformed feature settings and persists the complete command object`
- `migrates legacy chat ID discovery without disabling other commands`
- `persists enabled and increments the remote settings version once`
- `persists the complete agent command settings and emits one remote change`

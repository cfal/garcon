# Git workbench coverage gaps

Original: `server/controller/routes/__tests__/git-workbench.test.js`.
Titles below are missing or have assertions beyond the cited route replay.

- Commit index: `returns 400 when project is missing`; `returns 400 when message is missing`; `returns 400 when both fields are empty strings`.
- Stage paths: `returns 400 when project is missing`; `returns 400 when paths are missing`; `returns 400 when paths are empty`; `returns 400 when paths contain invalid entries`; `returns 400 when paths contain NUL bytes`; `returns 400 when mode is missing`; `returns 400 for invalid mode value`; `accepts stage as valid mode (passes validation)` (validation-only assertion); `accepts unstage as valid mode (passes validation)`.
- Refs: `returns 400 when limit is above the route maximum`; `accepts an omitted sort pair and valid explicit pairs`; `returns 400 for ${label}` (missing direction, missing sort, empty sort, unknown sort, unknown direction).
- Workbench snapshot: `returns 400 when project is missing`; `returns 400 when mode is invalid`; `returns 400 when context is invalid`; `returns 400 when bodyCandidateCount is invalid`; `returns 403 when project is outside the configured base`; `emits a safe route trace for successful workbench snapshot loads`.
- Workbench fingerprint: `returns 400 when project is missing`; `returns typed non-repository responses`; `emits a safe route trace for successful workbench fingerprint loads`.
- Commit history: `validates commit list pagination`; `requires project and commit for snapshot requests`; `validates commit snapshot context and candidate count`; `returns structured snapshot and file bodies for a commit` (fixture-specific response and forwarding).
- Comparisons: `requires a revision From endpoint`; `rejects merge-base mode for a Working Tree target` (no dispatch); `returns a typed snapshot and lazy body response` (fixture-specific assertions); `returns 403 when worktreePath is outside the configured base`.
- Document bodies: `returns 400 when body files exceed the batch limit`; `returns 400 when purpose is invalid`.
- Stage selection: `returns 400 when required fields are missing`; `returns 400 for invalid mode`; `returns 400 for invalid lineIndices`.
- Stage hunk: `returns 400 when required fields are missing`; `returns 400 for invalid mode`; `returns 400 for invalid hunkIndex` (full envelope).
- Revert: `returns 400 when project or commit is missing`.
- Remaining error paths: `returns typed errorCode when no staged changes are found`; `returns 400 with typed error when body is not valid JSON`; `propagates non-JSON parse errors to the caller`.

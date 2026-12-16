# Write a script preamble

A script preamble pairs instructions with Python functions a chat can call in a
[Garcon Script block](garcon-script.md). Use a text preamble for instructions
alone. A Python file can give a parent and its children different roles.

Before upgrading, export and review installed Python preambles, including
disabled entries. Garcon validates the entire catalog at startup. Old calls
with too many or too few positional arguments can prevent the controller
from opening it. Remove affected entries from the old catalog after
exporting them. Update the files and their guidance for the
[keyword argument API](garcon-script.md#update-existing-scripts), then
import them and reselect their roles after upgrading.

## Use the bundled preambles

Enable Agent commands and Scripts in the workspace, then restart the controller.
In the chat's **Preambles** picker, select **Garcon: Manager**, **Garcon: Amp**
or both. Use the **default** group. Each works on its own, without the
Script overlap preamble, an installed skill, a CLI launcher or a Python runtime
on the user's path.

Both are editable, global entries with automatic inclusion off. The controller
installs missing entries at startup when the settings above are enabled and
the catalog has space. It preserves edits and skips entries you deleted.
Selection grants no permissions. Review the [script rules](script-permissions.md)
and check script evaluation on the chosen executor.

### Garcon Manager

Use [Manager](../crates/garcon-stores/src/preambles/bundled/garcon-manager.py)
for teammates you expect to contact again. Ask the lead to run
`return garcon_manager_init()` to reconcile and inspect the roster. Each member
entry tracks `chat_id`, `role`, `description` and latest `turn_id`. Recovered
entries without saved metadata have `role="unknown"` and an empty description;
verify them before reassigning work. To create a
member, give it a short unique label, a self-contained assignment, and an
optional role and responsibility description.

Use approved Garcon Script delegation only. Never substitute built-in subagents
or native coding-agent CLIs for Script members or run them outside the roster
and permissions. Respect workspace restrictions, and work directly when Script
delegation is denied or unavailable.

```xml
<garcon-script>
return add_agent(
    "storage-review",
    "Review the staged interface changes and report risks.",
    role="review",
    description="Review staged storage changes",
)
</garcon-script>
```

Bundled member roles select the matching role group from the same installed
file and deliver that role's full instructions and `message_manager(body)`
export directly in the child's preamble:

| Role | Group | Use it for |
| --- | --- | --- |
| `default` | `member` | General-purpose worker following the assigned brief. |
| `find` | `find` | Read-only repository and external technical retrieval. |
| `report` | `report` | Evidence extraction from supplied transcript sources. |
| `review` | `review` | Completed-diff review for introduced actionable defects. |
| `architect` | `architect` | Technical advice, trade-offs and causal diagnosis. |
| `implement` | `implement` | Scoped end-to-end code changes with focused verification. |

Use [keyword arguments](#select-execution-targets) to override the target.
Each member starts with a fresh conversation and only the `message_manager(body)`
export, which uses `reply_parent`. Garcon identifies the sender and destination.
The member inherits script permissions, so review them independently of
which helpers it sees. Reporting works with persistence and general messaging denied.

Use `describe_agent("storage-review", "Verified migration; checking rollout")`
to update a member's durable responsibility description. Use
`message_team("storage-review", "Check the retry path too")` to start a follow-up
or steer active work where supported (pass `notify=True` for a completion
notification). Use `watch_agents(["storage-review"])` to wait for one aggregate
callback without archiving members, and `read_agent_turn("storage-review")` to
read a turn result across up to `max_pages=8` 4,096-byte pages in one block;
pass `offset=next_offset` if more remains. Garcon limits uninterrupted script
follow-ups to five per user turn; if follow-ups are exhausted, wait for real
user input before continuing. Use `discover_agents()` to list rostered and
unregistered direct children, and `agent_status("storage-review")` or
`export_agent("storage-review", output_format="markdown")` when workspace-read
permissions allow them. Wait for the member to finish before calling
`remove_agent("storage-review")`; explicit retirement is required because
`watch_agents` never archives members. Retirement revokes replies and archives
the chat with its history intact.

The lead needs `list_children` and `persist` to reconcile its roster, plus
`start_chat`, `resume_chat`, `watch_turns`, `get_turn`, `chat_status`,
`export_chat` or `retire_child` for the requested action.
The lead stores label-to-member records in `persist["garcon_manager_roster"]`.
It checks direct children before each action and recovers accepted launches
even if a previous block failed before saving. Manager validates prompt,
message and roster-state size limits before launching or saving, and rejects
invalid `team-` references during reconciliation. Manager refuses roster
mutations when `persist` contains unmeasurable unrelated values (non-empty
strings, non-empty containers or non-integer floats), so store only
`garcon_manager_roster` or measurable scalar and empty values in `persist` when
managing a team; remove unrelated entries first if needed. Reserve the `team-`
reference prefix for Manager. Use 1–59 ASCII letters, digits, dots, underscores
or hyphens per label starting with a letter or digit. See
[recovery](#recover-work-safely) for ambiguous results.

### Garcon Amp

Use [Amp](../crates/garcon-stores/src/preambles/bundled/garcon-amp.py) for a
fresh consultation. Give the specialists a complete brief. Each specialist
prompt starts with the assignment followed by its full role prompt, so approval
previews show the task first. They have Scripts off and are instructed to work
read-only. Their ordinary provider tools and permissions still apply.

Use approved Garcon Script delegation only. The sole exception is a different
delegation mechanism the user explicitly requests in the current request; it
applies only to the parent's choice of delegation mechanism and remains subject
to workspace restrictions. Otherwise never substitute built-in subagents or
native coding-agent CLIs for these consultations. Respect workspace
restrictions, and work directly when Script delegation is denied or unavailable.
Specialists are strictly advisory and read-only; they never own implementation
or delegate.

| Role | Use it for |
| --- | --- |
| `oracle` | Consequential reasoning, architecture, diagnosis, and completed-diff review. |
| `finder` | Fast read-only target-repository retrieval (where and which). |
| `librarian` | Comprehensive external evidence research with primary citations. |
| `reporter` | Goal-directed extraction from supplied transcript files or inline records. |

```xml
<garcon-script>
return consult(
    "audit7",
    "Check the staged changes for missed cancellation.",
    roles=["oracle", "finder"],
)
</garcon-script>
```

For completed-diff reviews, pass `review=True` with `roles=["oracle"]` or call
`review_diff("rev1", brief)` to append the completed-diff review protocol.
Omit `roles` on `consult` for a single Oracle. Use each role at most once in
`roles`. Choose a fresh batch ID of 1–50 ASCII letters, digits, dots,
underscores or hyphens starting with a letter or digit. The parent needs
`start_chat` and `watch_turns`. By default, `archive=True` requests archival of
settled specialists. This also requires `retire_child`, which defaults to Ask.
Pass `archive=False` to leave chats available or when an unattended turn cannot
ask.

Amp checks every target dictionary (or list of target dictionaries per role, up
to 15 specialists per batch in a fresh script block; use fewer when earlier host
calls run in the same block, because each specialist launch and the final watch
each consume one of the 16 script host calls), every 64-character reference, the
48 KiB UTF-8 prompt limit, and a 60 KiB JSON-escaped prompt budget including the
assignment framing and every selected role prompt (reserving 4 KiB of each
64 KiB call for metadata and target settings) before starting the first chat.
Each start still depends on live permissions and availability, so a batch can
start only partly.

Omit `targets` to inherit the current execution target. Overriding `agent_id`,
`provider_id`, `executor_id`, `model`, `reasoning_effort` or `permission_mode`
requires the user's selection or a standing instruction and remains subject to
approval.

The calls start in sequence and work can overlap. The receipt lists roles
and accepted turns in the same order. Match the single later aggregate by
`watch_id`. Check each status, `best_effort` and, if requested, `archive_status`.
For a longer answer, start with `read_answer(child_id, accepted_turn)`, which
fetches up to `max_pages=8` 4,096-byte pages in one block and omits
`next_offset` when complete. If `next_offset` remains, pass it as `offset` on
the next call, as in
`read_answer(child_id, accepted_turn, offset=page["next_offset"])`.
Offsets count UTF-8 bytes. Garcon limits uninterrupted script follow-ups to five
per user turn; if follow-ups are exhausted, wait for real user input before
continuing.

### Select execution targets

Both preambles inherit execution settings by default. Manager's `add_agent`
accepts these [start_chat keywords](garcon-script-reference.md#discover-and-delegate)
after the label and task (alongside `role` and `description`). Use `agent_id`,
`provider_id`, `executor_id`, `model`, `reasoning_effort` or `permission_mode`.
Include a model when choosing an agent or provider. For example,
`add_agent("storage-review", brief, role="review", model=model_id)` selects a
specific model.

For Amp, `targets` on `consult` maps each role you want to override to a
dictionary (or a list of dictionaries to run multiple specs for that role in
parallel) with the same keys. Omitting `targets` inherits the current execution
target; overriding these fields requires the user's selection or a standing
instruction and remains subject to approval. For example,
`consult("audit8", brief, archive=False, targets={"oracle": {"model": model_id}})`
leaves the Oracle chat available, and
`review_diff("rev2", brief, targets=[{"model": model_a}, {"model": model_b}])`
runs two independent Oracle diff reviews in parallel.
Target changes remain subject to [approval](script-permissions.md#script-rules-and-defaults).
Confirm that the target executor can read the referenced files.

## Declare the interface

```python
def report(body):
    return reply_parent(body=body)


preamble(
    name="Reporter",
    description="Report findings to the parent.",
    version="1.0",
    groups={
        "default": {
            "guidance": "In chat {{chat_id}}, call report(body) once with your findings.",
            "exports": [report],
        },
    },
)
```

Use exactly one static declaration with named fields. Supply a nonblank
literal name and a literal groups dictionary containing `default`.
Description and version are optional nonblank strings. Version is an author
label. Each group needs guidance, exported functions or both. Use a literal
string or string constant for guidance and a list of function names without
quotes or parentheses for exports. Guidance expands template tokens in the
receiving chat. Python strings in function bodies stay literal.

Use up to 16 groups. Start each group ID with a lowercase ASCII letter and
use only lowercase ASCII letters, digits and underscores, up to 64 characters.
Keep the file within 64 KiB and the combined selected code within 128 KiB.
Rendered guidance and ordinary script execution budgets also apply.

At file scope use literal assignments, synchronous function definitions and
the declaration. Put actions inside functions. Call helpers directly, using
positional or keyword arguments. Use `*` to declare keyword-only parameters
and give defaults as literals, as in `def page(child_id, *, offset=0):`.
Call it with `page(child_id, offset=4096)`. Avoid imports, decorators, dynamic
calls, reserved names and names starting with an underscore.
For editor completion use
[garcon_script.pyi](garcon_script.pyi) in a scratch module and omit editor
imports from the distributed file. Garcon parses the declaration statically.
There is no standalone CLI script command.

## Select and share roles

For your own file, choose **Import .py** in Preambles and use **Preview groups**
to inspect guidance and signatures. Set a scope that covers both the parent
and the intended children. Agent and tag filters apply to automatic defaults.
Manual selection still respects project and executor scope.

Choose one group per installed file. A chat sees guidance and callable
signatures at preamble boundaries. Only selected exports are public. Helpers
and constants used by those exports stay local to the file. Avoid collisions
with built-ins and exports from other selected files. Groups can reuse the
same helper or export. If a function is public in any group, every group
that calls it directly or indirectly must explicitly export it. Keep shared
helpers private by leaving them out of all export lists.

Pass up to 100 ordered selectors in the `preambles` list of `start_chat`.
Use the installed lowercase UUID v4 alone for the default group or a text
preamble. Append `:group` for a non-default script group. Garcon rejects
`uuid:default` and repeated IDs, even with different groups. Inside a library,
`"self:default"` resolves to the bare ID of the defining file and
the literal `"self:member"` identifies that file's member group even if
another file defines the same name. In ordinary blocks use installed IDs.
Raw Python and snippet names are invalid. Check the child's target scope
and group before starting. The list defaults to empty. Copying history
does not copy the parent's private state or grant a fork reply rights.

Use **Export .py** to share just the authored file. Recipients install it in their own
catalog and configure scope, selection and permissions locally. Update any
hard-coded local UUIDs. Prefer self references for portable role selection.
Review source changes before replacing an installed file. Literal credentials
would travel with it. Deselecting a role leaves chat data in place.

## When a role is unavailable

When Scripts are disabled, chat policy is Off or script evaluation is
unavailable on the executor, Garcon omits script guidance at the next
applicable boundary. Previously delivered instructions may remain visible.
Ordinary text preambles are independent. A delegated start explicitly
requesting a script group requires available scripts on the target. If the
selected code uses `persist`, even through a helper, the child also needs
effective Allow for persistence before launch. A different group's use of
`persist` alone does not create that requirement.

Garcon checks all selected functions when loading a block. Denying
`persist` can therefore prevent the entire block from running even if it
never calls the affected function. Select a role without that dependency
or review the chat's permissions.

A compile error with code `PREAMBLE_UNAVAILABLE` means Garcon could not
resolve the selected libraries before evaluating the block. Check for a
removed group, a project or executor outside the installed scope, or two
groups exporting the same name. An invocation uses a snapshot of the code
across evaluation passes. A selection change while approval is pending
can instead cancel the invocation.

Reopen the picker and save a valid selection. Review receipts and child
launches before issuing a new block. A new invocation loads current code.

## Recover work safely

A reference helps find an accepted launch, but cannot prevent duplicates.
Never automatically repeat an uncertain launch, watch or message.

Manager stops on duplicate references, invalid `team-` references, missing or
changed bindings, or a listing above 100 children. At exactly 100 it can still
message and retire members, but it refuses to start another. Inspect all pages
manually if the listing spans multiple pages. If retirement succeeded but saving
the roster failed, verify the child's identity, archive status and revoked
launch binding before removing its stale roster entry.

If an Amp launch or watch fails, earlier specialists may still be running.
Find `amp-audit7-oracle` and `amp-audit7-finder` in `list_children()` for the
example above. Use the accepted chat and turn IDs with `read_answer`.
Watch callbacks and exact-turn results are process-local. A restart can
leave the outcome unknown. See the [delegation API](garcon-script-reference.md#child-turn-results)
for retention, timeouts, paging and archival limits.

## Check an installation

Use disposable chats and review the script results after each block.

| Probe | Expected result |
| --- | --- |
| Select Manager's member group with persistence denied. Call `garcon_manager_init()` and then `message_manager("ready")` in separate blocks from a bound child with replies allowed. | The parent function is unavailable. The member can request delivery without reading the roster. |
| Call `add_agent("review", "Check inputs")` twice in the parent after the first launch succeeds. | The second result reports the existing child ID. Only one launch appears under `team-review`. |
| In Amp, request `watch_turns([])`. | Validation rejects the empty batch before registration. |
| Consult two specialists and let Finder finish first. | Match the aggregate by watch ID. Oracle still precedes Finder. Check each status independently. |

# Write a script preamble

A script preamble pairs instructions with Python functions a chat can call in a
[Garcon Script block](garcon-script.md). Use a text preamble for instructions
alone. A Python file can give a parent and its children different roles.

After an update, look at your installed Python preambles under **Preambles**.
A script that no longer fits stays in the catalog, but it is off and its row
shows the reason. Edit that entry in place, so chats and schedules keep their
selection. [Update existing scripts](garcon-script.md#update-existing-scripts)
explains the changes to the calls.

## Choose a preamble for a chat

Garcon ships Python preambles with the server, all switched off by default.
For a new chat, open the preamble picker in **New Chat**, add entries in the
order you want and choose **Apply**. For an existing chat, choose **More
actions > Configure preambles**, edit the ordered selection and save. The new
selection applies with the next regular message. Alternatively, enable an
entry as an automatic default in **Preambles** and set its project, executor,
agent and tag filters there.

| Shipped entry | Purpose |
| --- | --- |
| `Script: all calls` | Show the calls allowed for this chat and its current Script rules. It is always manual-only. |
| `Script: garcon-captain` | Search, inspect, organize and coordinate chats. |
| `Script: garcon-agent` | Start, resume and monitor independent chats. |
| `Script: garcon-task` | Delegate and monitor direct child chats. |
| `Script: garcon-message` | Send messages between chats. |
| `Script: garcon-schedule` | Schedule prompts for the current chat. |
| `Script: garcon-ticket` | Query and change durable tickets. |
| `Script: garcon-amp` | Consult Oracle, Finder, Librarian and Reporter in separate child chats. |

Each small guide lists its calls in **Calls**. A trailing `=` marks a keyword
argument. For example, `get_turn(turn, offset=, limit_bytes=)` describes
`get_turn(turn, offset=0, limit_bytes=4096)`. Captain also provides `find()` for
all accessible chats and `guide()` to recover its instructions. For a remote
start, pass the same `executor_id` to `catalog`, `models` and the start call.
With an explicit executor, `catalog` omits preambles because `list_preambles`
only covers the current chat’s executor.

The [preamble guide](https://docs.garconcode.com/preambles/) has the same catalog and explains how to choose an ordered selection for a chat.

Shipped entries have a **Built in** mark and follow the installed Garcon
version. Editing the title, text or Python source turns the entry into your
own copy under the same ID; the mark disappears and later Garcon updates no
longer change it. Saving the shipped title and source again makes it built in
again. On/off, project and executor scope, agent and tag filters, order, and
script data stay with the entry.

**Restore built-in preambles** at the bottom of **Preambles** opens every
deleted or edited shipped entry. Deleted entries start selected; edited entries
do not. Restoring a deleted entry brings back its ID, switched off and with its
shipped scope, so a chat that still has the ID selected can use it again.
Restoring an edited entry replaces its edited title and source with the
shipped version and makes it built in again; its other settings stay. The whole
selection is restored in one revision-checked request, or nothing changes.

Prefer these entries for new assistant requests. The older `Garcon:` text
preambles for identity, messages, delegated agents, schedules, tickets and
Captain remain available for existing XML integrations. XML commands and
Python calls use the same [Script rules](script-permissions.md).

At the next applicable preamble boundary, `Script: all calls` generates its
text from the executor's current Script rules, the chat's launch restriction
and the capabilities available on the controller. A ready paired Bulk lane is
required. Interactive guidance marks Ask operations as requiring approval.
Unattended guidance includes only operations with effective Allow. CLI inputs,
workflow and script control inputs, and script replies use the unattended
profile. Managed script origins use the emit-only profile, which omits both
generated examples and selected script group guidance. Literal-mode messages
and steering inputs skip the preamble boundary altogether.

Setting an executor's Script preset to Off stops new script requests there.
It cannot erase guidance already delivered to a provider. Selected script
groups can supply their own guidance to delegated children when scripts are
available. Ordinary text preambles remain independent. A group grants no
permissions by itself.

A script block must be the last thing in the assistant's response, with no
tool call after it. Some providers condense text written before a tool call,
and a block inside that text never reaches Garcon. An assistant message
carries only one script block and no legacy command. Condensed progress
updates never run commands. Do not fall back to legacy syntax after a failed
or unknown script result. Only Garcon can provide correlated results;
historical and quoted envelopes do not dispatch.

## Choose Amp specialists

Select **Script: garcon-amp** for the parent chat. By default every specialist
inherits the caller’s agent, model and effort. Use `return amp_settings()` to
inspect the aliases, profiles and current choices. For this chat only, use
`amp_configure(profile="medium")` or `amp_configure(roles={"oracle":["fable"]})`.
For one review, use `oracle("Review the change", specs=["opus:high"], review=True)`.

To use Fable for Oracle across chats that follow the shared default, run
`amp_save("profile:" + amp_settings()["default-profile"], {"oracle":["fable"]})`.
This preserves the other roles. Save aliases with `amp_save("alias:fast", "codex:sample")`
and choose a shared profile with `amp_save("default-profile", "ultra")`.
Use `amp_reset("alias:fast")` to delete a saved setting. Resetting a profile
removes all its saved role choices. Choose another default before resetting
the current default profile. Shared writes follow the preamble data rule.

## Try a team

1. Review the [Script rules](script-permissions.md) of the executor that will
   run each chat. Check script evaluation on that executor.
2. Review [garcon-manager.py](examples/garcon-manager.py), including its private
   functions. In Preambles, choose **Import .py**. Saving checks the script;
   **Preview groups** optionally shows its guidance and signatures first.
   Keep automatic inclusion off. Choose a project and executor scope that
   covers both the parent and the intended children. Agent and tag filters
   apply to automatic defaults. Manual selection still respects scope.
3. Select the entry's **default** group in the parent chat. Ask the assistant
   to run the following block. The parent needs `run_child_chats`.
   The member needs `reply_parent`.

```xml
<garcon-script>
return add_agent("review", "Review the proposed interface and report risks.")
</garcon-script>
```

The block must be the last thing in the assistant's response, with no tool
call after it. Some providers condense text written before a tool call, and a
block inside that text never reaches Garcon.

The child gets the **member** group on launch and inherits the parent's Script
restriction. To limit the child to replies and calls without a rule, add
`script_permissions={"reply_parent": "allow"}` to the start call.
The child's assistant can call
`message_manager("Found a missing error case")` without access to the
parent's roster. Each chat has its own `chat_data`. The parent can call
`message_team("review", "Check the retry path too")` to start or steer work.
Inspect the delivery receipt. Wait for the child to finish before calling
`remove_agent("review")`, which archives the child and keeps history.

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
Keep the file within 256 KiB, its expanded groups within 1 MiB combined, and
the combined selected code within 512 KiB. Selected code is sent again for
every host call in a block, so keep selections small on slow remote links.
Interactive evaluation allows 64 MiB of memory. Two selected files made almost
entirely of dense calls can exceed that budget above roughly 160 KiB each,
although one such file fits up to 256 KiB.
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

Choose one group per installed file. A chat sees guidance and callable
signatures at preamble boundaries. Only selected exports are public. Helpers
and constants used by those exports stay local to the file. Avoid collisions
with built-ins and exports from other selected files. Groups can reuse the
same helper or export. If a function is public in any group, every group
that calls it directly or indirectly must explicitly export it. Keep shared
helpers private by leaving them out of all export lists.

Pass up to 100 ordered selectors in the `preambles` list of `start_child_chat`.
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

When the executor's Script preset is Off, the chat's Script restriction is
Off or script evaluation is unavailable on the executor, Garcon omits script
guidance at the next applicable boundary. Previously delivered instructions
may remain visible.
Ordinary text preambles are independent. A delegated start explicitly
requesting a script group requires available scripts on the target.

A compile error with code `PREAMBLE_UNAVAILABLE` means Garcon could not
resolve the selected libraries before evaluating the block. Check for a
removed group, a project or executor outside the installed scope, or two
groups exporting the same name. An invocation uses a snapshot of the code
across evaluation passes. A selection change while approval is pending
can instead cancel the invocation.

An update of Garcon can remove or rename script functions. A saved script
that uses such a function stays in the catalog, but it is off. New chats leave
it out, and script blocks in chats that selected it fail with
`PREAMBLE_UNAVAILABLE` until you edit the script or deselect it.

Reopen the picker and save a valid selection. Review receipts and child
launches before issuing a new block. A new invocation loads current code.

## Recover work safely

The Manager example stores its roster in `chat_data["garcon_manager_roster"]`
and reserves the `team-` reference prefix. Use unique labels such as
`review` with at most 59 ASCII letters, digits, dots, underscores or hyphens.
Run `garcon_manager_init()` to rebuild missing roster entries
from accepted launches. It refuses ambiguous references, changed bindings
and listings over 100 children. Inspect all pages manually in those cases.
A failed script can leave an accepted launch even when its state never
committed. A reference helps find it but cannot prevent duplicate launches.
Never automatically repeat an uncertain launch or message.

The example looks up existing labels in the saved roster for follow-ups
and removals. Initialize it first. If archiving succeeded but saving the
roster failed, reconcile the stale entry manually after verifying the
child's identity and archive status. Archived children retain their launch binding and are excluded from the active roster.

The [garcon-amp.py example](examples/garcon-amp.py) supplies `consult` and
`cleanup` only when imported separately. The [built-in Amp preamble](#choose-amp-specialists)
uses `oracle`, `finder`, `librarian`, `reporter` and `amp_delete`.

In the imported example, call `consult("audit7", "Assess the migration plan")`. Use a fresh batch
reference of at most 56 characters to leave room for `-testing`. Two fresh children
use inherited execution settings and give ordinary answers. The function
starts them in sequence so their work can overlap, then registers one
ordered watch. Its notice carries both answers, and one styled row
shows them in the parent. After reading both answers, call `cleanup(turns)` with the two
launch receipts returned by `consult` to delete those exact children. If the second
start or watch fails, look for `audit7-design` and `audit7-testing` in `list_child_chats()`.
When an answer was cut, read the rest with the saved turn receipt
in `read_answer(turn, offset=next_offset)` and pass each
new `next_offset` on. Treat missing evidence as uncertain.
The example does not merge answers, retry failed starts, archive children or
select different models.
Both examples inherit the parent's execution target. Check artifact access
on each executor. These examples coordinate Garcon
chats only and provide no external process adapter.

See the [delegation API](garcon-script-reference.md#child-turn-results)
for delivery, paging and archival limits.

The `legacy-agent-commands` log reports cumulative, process-local counts by
fixed command family on the first use and at powers of two. These are live
dispatch observations, not success counts. Logs contain no command bodies,
chat identifiers, request references, ticket IDs or resource targets.

## Paired-lane latency check

Run the opt-in composition benchmark on an otherwise idle machine:

```sh
CARGO_BUILD_JOBS=1 cargo test --locked -p garcon-composition-tests --test remote_client \
  script_step_paired_latency_matrix -- --ignored --nocapture --test-threads=1
```

The test sends harmless scripts with 0, 1, 4 and 16 host reads across real
paired sessions in both dial directions. It answers each `Need` with the
matching index and digest, checks the final result and counts 1, 2, 5 and
17 Bulk RPCs on the captured worker and session. It holds only `script.step`
frames, with 50 ms in each direction for the 100 ms RTT case, and completes
an undelayed Primary RPC during the first hold. The normal tests still check
Bulk loss and generation fencing without injected delays.

Each row reports median and p95 from ten samples after one warm-up per
direction. It separates end-to-end and Primary latency and counts encoded
RPC JSON bytes before Noise/WebSocket framing. The zero-delay rows include
interception and measurement overhead. The injected delay alone accounts for
100, 200, 500 and 1,700 ms respectively. The benchmark makes no fixed timing
assertions and does not use a running user server or an external provider.

On Linux at `64027222d2` (unoptimized test binaries), the fixture measured
these end-to-end times in milliseconds. Each cell is median / p95. The
measurements characterize this fixture, not a latency guarantee.

| Reads | Bulk RPCs | Controller dials | Executor dials | Controller dials +100 ms | Executor dials +100 ms |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 0 | 1 | 2.9 / 3.9 | 3.5 / 8.7 | 106.5 / 108.6 | 108.6 / 111.4 |
| 1 | 2 | 8.2 / 9.5 | 7.5 / 10.5 | 213.3 / 217.9 | 214.2 / 216.7 |
| 4 | 5 | 17.5 / 24.6 | 17.5 / 20.5 | 539.4 / 545.0 | 539.6 / 543.5 |
| 16 | 17 | 75.5 / 95.7 | 79.2 / 96.2 | 1873.9 / 1907.4 | 1864.2 / 1911.5 |

At 16 reads the repeated answer prefixes took 32,594 request bytes and
2,302 reply bytes in both directions. The concurrent Primary probe finished
within 3.8 ms at p95 in every cell. Prefer a single bounded page over a
loop of successive reads when a result can be fetched together.

## Check an installation

Use disposable chats and review the script results after each block.

| Probe | Expected result |
| --- | --- |
| Select Manager's member group with only `reply_parent` allowed. Call `garcon_manager_init()` and then `message_manager("ready")` in separate blocks from a bound child. | The parent function is unavailable. The member can request delivery without reading the roster. |
| Call `add_agent("review", "Check inputs")` twice in the parent after the first launch succeeds. | The second result reports the existing child ID. Only one launch appears under `team-review`. |
| In Amp, request `watch_child_turns([])`. | Validation rejects the empty batch before registration. |
| Consult two specialists and let testing finish first. | Match the aggregate by watch ID. Design still precedes testing. Check each status independently. |

## Share settings across chats

Only code defined in a script preamble can use these functions. Helpers and
exported functions use their defining preamble, even when called from an
ordinary block. Every group shares the same data.

```python
def oracle():
    return get_preamble_data("profile:oracle", default=["review"])

def choose(profile):
    set_preamble_data("profile:oracle", [profile])

def reset():
    delete_preamble_data("profile:oracle")
```

Keep defaults in code. A read returns a copy of the value, or of the whole
dictionary when called without arguments. A missing key without a default
raises an error. Reads use the initial snapshot plus this block’s successful
writes and do not count against the 16 calls. Each set or delete counts once.
If the code changes while an approval is open, replay keeps the results of
completed reads and writes. A new data call fails. Check completed effects
before retrying. Renaming the preamble invalidates an open write approval.
Deleting a missing key succeeds. A changed key fails with
`PREAMBLE_DATA_CHANGED`. Changes to other keys do not block a write.

Use keys of 1 to 128 UTF-8 bytes without control characters. Encoded JSON
values may use 32 KiB each and 64 KiB together including keys. A block may
load 128 KiB across selected groups that read data. If a preamble changed,
its data is unreadable or its snapshot exceeds that limit, the block can still
run code that does not access that preamble’s data. The same value types as
`chat_data` apply. The controller stores plain text in
`preambles/<id>/data.json`. Editing or renaming a preamble preserves it.
Deleting the preamble removes it. Export and import carry only code.

## View and change stored data

Open **Preambles** and choose the database button in the row of a script, or
**Stored data** in its edit dialog. The list shows each key with a preview, its
size, its last change and a link to the chat that made it, if that chat still
exists.

Text opens as text. Every other value opens as JSON, and the controller checks
it when you save. To turn a text into another type, delete the key and add it
again as JSON.

If a chat changed the key while you were editing, nothing is saved. The dialog
shows the value that is stored now next to yours, and you choose which one to
keep. If the file cannot be read, the dialog shows the error and offers only
to clear everything.

## Preamble files

Back up both `preambles.json` and the `preambles/` folder in the controller
workspace while Garcon is stopped. Version 3 of the catalog records settings,
order, retired IDs and a SHA-256 hash for each body. Each ID has a folder
containing either `content.txt` or `script.py` in UTF-8. Leave any `.new`
files in place so Garcon can finish an interrupted save on restart.

On Unix, folders use mode 0700 and files use 0600. On Windows, files inherit
the permissions of the workspace folder. Restrict access to that folder.

Edit body files only while Garcon is stopped. On restart, a changed body advances
the catalog revision even if Garcon cannot use it. If the combined text is too
long, Garcon checks enabled entries in order and skips each one that does
not fit. The editor keeps the text or Python source. Shorten it and save
to use it immediately. You can also switch it off in the editor, or turn off
other preambles and restart Garcon. Missing or invalid files leave the
preamble's name reserved. The editor remembers whether the preamble was enabled before the error.

If Garcon cannot confirm a catalog write or flush the workspace directory,
it leaves preamble changes locked until restart. Check the controller log
and fix the storage problem before restarting. After an interrupted change
of kind, the previous file may remain. Garcon uses the kind in the catalog
and leaves the other file for you to inspect.

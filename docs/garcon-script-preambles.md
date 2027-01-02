# Write a Python script

A Python script pairs instructions with Python functions a chat can call in a
[Garcon Script block](garcon-script.md). Use a text prompt for instructions
alone. A Python file can give a parent and its children different roles.

Use `fail("Unknown alias: " + alias)` in a helper to stop the whole block. The agent sees your text and the line in its own block that called the script.

After an update, look at your installed Python scripts under **Snippets**.
A script that no longer fits stays in the catalog, but it is off and its row
shows the reason. Edit that entry in place, so chats and schedules keep their
selection. [Update existing scripts](garcon-script.md#update-existing-scripts)
explains the changes to the calls.

## Choose a text or script snippet for a chat

Garcon ships Python scripts switched off by default. See the
[script guide](https://docs.garconcode.com/snippets/) for the catalog and
how to select, edit and restore entries. **All calls** is manual-only.

Each small guide lists its calls in **Calls**. A trailing `=` marks a keyword
argument. For example, `read_chat(chat_id, limit=, text_limit=)` describes
`read_chat(chat_id, limit=3, text_limit=200)`.

XML commands and Python calls use the same [Script rules](script-permissions.md).

When Garcon next applies the selection, `All calls` generates its
text from the executor's current Script rules, the chat's launch restriction
and the capabilities available on the controller. A ready paired Bulk lane is
required. The guidance marks Ask operations as requiring approval.
Signal scripts, scheduled starts of new chats and automatic workflow steps
use the emit-only profile, which omits both
generated examples and selected script group guidance. Literal-mode messages
and unattended steering inputs skip the application boundary altogether.

Browser sends, queue entries and steers add missing snippets in the order
picked. Adding a script already selected keeps its group. Snippets stay
selected even if the message is refused. Sending again adds no duplicates.

A browser steer carries pending prompt text before the person's words.
If delivery fails, the next message carries the text again. A submitted
steer counts as delivered.

See [Garcon Script](garcon-script.md) for block placement and how Garcon
delivers results.

## Write a snippet with an agent

Select **garcon-snippets** (alias `snippets`) and describe the text or function
you want. The [guide](../crates/garcon-stores/src/preambles/garcon-snippets.py)
shows how to try a function in a block, check and save the file, then test
it in a child chat. Review the child's actual reply before asking for edits.
A script snippet runs with the permissions of the chat that calls it.

## Write a workflow

Select **garcon-workflow** to turn a recurring task into a
[workflow](workflow-engine.md). The guide shows how to run parallel reviews
and how to pause after a failed test for a decision. Saving and starting are
separate actions. Answer questions in the run view or tell the chat your choice.

## Choose Amp specialists

Select **garcon-amp** in the parent chat. Each specialist inherits
the chat’s agent, model and effort by default. Ask for a change in plain words,
for example “Use Fable for the Oracle from now on.” This saves the preference
for all chats using the shared default. Say “in this chat only” to keep it local.
See the [Amp source](../crates/garcon-stores/src/preambles/garcon-amp.py)
for the available profiles and functions.

## Lead a team

1. Review the [Script rules](script-permissions.md) of the executor that will
   run each chat. Check script evaluation on that executor.
2. Select the **default** group of `garcon-manager` in the parent
   chat. The parent needs `run_child_chats`. Members that report back need
   `reply_parent`.
3. Ask in plain words, for example: "Let a team member review the proposed
   interface and tell me the risks it finds."

The [source](../crates/garcon-stores/src/preambles/garcon-manager.py) shows
the guidance and functions of both groups and the shipped profiles.

## Declare the interface

```python
def report(body):
    reply_parent(body=body)
    return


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
signatures at application boundaries. Only selected exports are public. Helpers
and constants used by those exports stay local to the file. Avoid collisions
with built-ins and exports from other selected files. Groups can reuse the
same helper or export. If a function is public in any group, every group
that calls it directly or indirectly must explicitly export it. Keep shared
helpers private by leaving them out of all export lists.

Pass up to 100 ordered selectors in the `preambles` list of `start_child_chat`.
Use an alias or the installed lowercase UUID v4 for the default group or a text
prompt. Append `:group` for a non-default script group. Garcon rejects
`uuid:default` and repeated IDs, even with different groups. Inside a library,
`"self:default"` resolves to the bare ID of the defining file and
the literal `"self:member"` identifies that file's member group even if
another file defines the same name. In ordinary blocks use aliases or installed IDs.
Titles and Python source are not selectors. Check the group before starting the child. The list defaults to empty. Copying history
does not copy the parent's private state or grant a fork reply rights.

Use **Export** to share just the authored file. Recipients install it in their own
catalog and configure automatic selection and permissions locally. Update any
hard-coded local UUIDs. Prefer self references for portable role selection.
Review source changes before replacing an installed file. Literal credentials
would travel with it. Deselecting a role leaves chat data in place.

## When a role is unavailable

When the executor's Script preset is Off, the chat's Script restriction is
Off or script evaluation is unavailable on the executor, Garcon omits script
guidance at the next applicable boundary. Previously delivered instructions
may remain visible.
Ordinary text prompts are independent. A delegated start explicitly
requesting a script group requires available scripts on the target.

A compile error with code `PREAMBLE_UNAVAILABLE` means Garcon could not
resolve the selected libraries before evaluating the block. Check for a
missing script, a removed group, or two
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

The Manager and Amp scripts keep the parent's project and executor by
default. Check artifact access on each executor. They coordinate Garcon chats
only and provide no external process adapter.

See the [delegation API](garcon-script-reference.md#child-reports)
for delivery, paging and archival limits.

The `legacy-agent-commands` log reports cumulative, process-local counts by
fixed command family on the first use and at powers of two. These are live
dispatch observations, not success counts. Logs contain no command bodies,
chat identifiers, request references, ticket IDs or resource targets.

## Share settings across chats

Only code defined in a Python script can use these functions. Helpers and
exported functions use their defining script, even when called from an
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
writes and do not count against the 64 calls. Each set or delete counts once.
If the code changes while an approval is open, replay keeps the results of
completed reads and writes. A new data call fails. Check completed effects
before retrying. Renaming the script invalidates an open write approval.
Deleting a missing key succeeds. A changed key fails with
`PREAMBLE_DATA_CHANGED`. Changes to other keys do not block a write.

Use keys of 1 to 128 UTF-8 bytes without control characters. Encoded JSON
values may use 32 KiB each and 64 KiB together including keys. A block may
load 128 KiB across selected groups that read data. If a script changed,
its data is unreadable or its snapshot exceeds that limit, the block can still
run code that does not access that script’s data. The same value types as
`chat_data` apply. The controller stores plain text in
`preambles/<id>/data.json`. Editing or renaming a script preserves it.
Deleting the script removes it. Export and import carry only code.

## View and change stored data

In **Snippets**, choose **More actions > Script data** on the script’s row
or open the **Data** tab in the editor. To change a key from text to JSON or back,
delete it and add it again with the new type.

## Catalog files

Back up both `preambles.json` and the `preambles/` folder in the controller
workspace while Garcon is stopped. Version 5 of the catalog records settings,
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
other snippets and restart Garcon. Missing or invalid files leave the
entry's alias reserved. The editor remembers whether the entry was enabled before the error.

If Garcon cannot confirm a catalog write or flush the workspace directory,
it leaves snippet changes locked until restart. Check the controller log
and fix the storage problem before restarting. After an interrupted change
of kind, the previous file may remain. Garcon uses the kind in the catalog
and leaves the other file for you to inspect.

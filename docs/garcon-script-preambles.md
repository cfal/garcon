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
   to run the following block. The parent needs child listing, persistence
   and start permissions. The member needs permission to reply.

```xml
<garcon-script>
return add_agent("review", "Review the proposed interface and report risks.")
</garcon-script>
```

The block must be the last thing in the assistant's response, with no tool
call after it. Some providers condense text written before a tool call, and a
block inside that text never reaches Garcon.

The child gets the **member** group on launch and inherits the parent's Script
restriction. To deny child persistence explicitly, add
`script_permissions={"mode": "custom", "rules": {"persist": "deny"}}`
to the example's `start_chat` call. A child restriction can only narrow the
parent's effective rules and the executor rules.
The child's assistant can call
`message_manager("Found a missing error case")` without access to the
parent's roster or permission to use its own `persist`. The parent can call
`message_team("review", "Check the retry path too")` to start or steer work.
Inspect the delivery receipt. Wait for the child to finish before calling
`remove_agent("review")`, which requests retirement and keeps history.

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

When the executor's Script preset is Off, the chat's Script restriction is
Off or script evaluation is unavailable on the executor, Garcon omits script
guidance at the next applicable boundary. Previously delivered instructions
may remain visible.
Ordinary text preambles are independent. A delegated start explicitly
requesting a script group requires available scripts on the target. If the
selected code uses `persist`, even through a helper, the child also needs
effective Allow for persistence before launch. A different group's use of
`persist` alone does not create that requirement.

Garcon checks all selected functions when loading a block. Denying
`persist` can therefore prevent the entire block from running even if it
never calls the affected function. Select a role without that dependency
or review the executor's Script rules.

A compile error with code `PREAMBLE_UNAVAILABLE` means Garcon could not
resolve the selected libraries before evaluating the block. Check for a
removed group, a project or executor outside the installed scope, or two
groups exporting the same name. An invocation uses a snapshot of the code
across evaluation passes. A selection change while approval is pending
can instead cancel the invocation.

Reopen the picker and save a valid selection. Review receipts and child
launches before issuing a new block. A new invocation loads current code.

## Recover work safely

The Manager example stores its roster in `persist["garcon_manager_roster"]`
and reserves the `team-` reference prefix. Use unique labels such as
`review` with at most 59 ASCII letters, digits, dots, underscores or hyphens.
Run `garcon_manager_init()` to rebuild missing roster entries
from accepted launches. It refuses ambiguous references, changed bindings
and listings over 100 children. Inspect all pages manually in those cases.
A failed script can leave an accepted launch even when its state never
committed. A reference helps find it but cannot prevent duplicate launches.
Never automatically repeat an uncertain launch or message.

The example looks up existing labels in the saved roster for follow-ups
and removals. Initialize it first. If retirement succeeded but saving the
roster failed, reconcile the stale entry manually after verifying the
child's identity and archive status. Retirement clears its launch binding.

For independent consultations select [garcon-amp.py](examples/garcon-amp.py)
and call `consult("audit7", "Assess the migration plan")`. Use a fresh batch
reference of at most 56 characters to leave room for `-testing`. Two fresh children
use inherited execution settings and give ordinary answers. The function
starts them in sequence so their work can overlap, then registers one
ordered watch. Its notice carries both complete answers, and one styled row
shows them in the parent. It leaves both chats available. If the second
start or watch fails, look for `audit7-design` and `audit7-testing` in `list_children()`.
When an answer was cut, read the rest with the accepted child and turn IDs
in `read_answer(child_id, accepted_turn, offset=next_offset)` and pass each
new `next_offset` on. Treat missing evidence as uncertain.
The example returns receipts and registers a watch. It does not merge the
answers, retry failed starts, archive children or select different models.
Both examples inherit the parent's execution target. Check artifact access
on each executor. These examples coordinate Garcon
chats only and provide no external process adapter.

See the [delegation API](garcon-script-reference.md#child-turn-results)
for delivery, paging and archival limits.

## Check an installation

Use disposable chats and review the script results after each block.

| Probe | Expected result |
| --- | --- |
| Select Manager's member group with persistence denied. Call `garcon_manager_init()` and then `message_manager("ready")` in separate blocks from a bound child with replies allowed. | The parent function is unavailable. The member can request delivery without reading the roster. |
| Call `add_agent("review", "Check inputs")` twice in the parent after the first launch succeeds. | The second result reports the existing child ID. Only one launch appears under `team-review`. |
| In Amp, request `watch_turns([])`. | Validation rejects the empty batch before registration. |
| Consult two specialists and let testing finish first. | Match the aggregate by watch ID. Design still precedes testing. Check each status independently. |

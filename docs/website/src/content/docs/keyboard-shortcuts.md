---
title: "Keyboard shortcuts"
description: "Look up and customize Garcon's workspace, chat and editor shortcuts, including platform-specific modifiers and overlapping contexts."
---

Open **Settings > App > Shortcuts** to change or disable a binding. Shortcuts depend on the active workspace, chat or file context. Assigning an overlapping binding unassigns the conflicting action; resetting uses the current default.

`Primary` below means Cmd on macOS and Ctrl on other platforms. Explicit Ctrl bindings remain Ctrl on macOS. Browser and operating-system shortcuts may intercept combinations before Garcon receives them.

## Workspace and chat

| Action | Default |
| --- | --- |
| Command palette | Primary+P |
| Sidebar search | Primary+S in chat context |
| New chat | Ctrl+N |
| Expanded composer editor | Ctrl+Shift+E |
| Rename chat | Ctrl+R |
| Delete chat | Ctrl+Shift+D |
| Previous / next tab | Ctrl+Shift+J / Ctrl+Shift+L |
| Chat above / below | Ctrl+Shift+P / Ctrl+Shift+N |
| Cycle window focus | Ctrl+Shift+O |
| Toggle window fullscreen | Ctrl+Shift+F |
| Settings | Primary+, |
| Half page up / down | Ctrl+U / Ctrl+D |
| Copy / Paste | Unassigned |

## File editor

| Action | Default |
| --- | --- |
| Save | Primary+S |
| Find | Primary+F |
| Replace | Primary+Alt+F |
| Go to line | Primary+Alt+G |
| Matching bracket | Primary+Shift+Backslash |
| Indent / outdent | Primary+] / Primary+[ |
| Toggle comment | Primary+/ |
| Duplicate line up / down | Alt+Shift+Up / Alt+Shift+Down |
| Move line up / down | Alt+Up / Alt+Down |
| Delete line | Primary+Shift+K |
| Previous / next file | Alt+Left / Alt+Right |

On macOS, file back/forward defaults are Ctrl+- and Ctrl+Shift+-. Alt is labelled Option on macOS. File Save and sidebar Search can share Primary+S because their contexts differ.

## Customize safely

Select an action in Shortcuts and record the desired key combination. Bindings require a modifier or a function key; plain typing should remain available in text editors. Inspect any displaced binding before accepting the change. Disable an action explicitly if its browser shortcut is more useful.

Preferences belong to this browser. Another browser or device can use different shortcuts. Settings search can help locate interface and keyboard controls without changing the server's agents or execution configuration.

**Copy** and **Paste** start unassigned. Cmd+C, Cmd+V, Ctrl+C and Ctrl+V keep working whatever you assign. Copy copies the current selection, including in the terminal. Paste needs the iPad app or a page served over HTTPS; where neither is available, Settings says so. A file editor in Vim mode keeps Ctrl+C and Ctrl+V for itself.

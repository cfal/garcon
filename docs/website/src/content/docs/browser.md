---
title: "Browser tabs"
description: "Preview an app on its executor, take control of a shared browser tab and hand it back to an agent."
---

Run your development server in a [terminal](/terminals/). Choose **New browser tab** on the same executor and enter the app URL, for example `http://localhost:5173`. A remote tab reaches that machine's localhost directly.

If the browser is unavailable, check the executor connection and install Chromium or Chrome on that host. You can set `GARCON_BROWSER_EXECUTABLE` to the executable path. Linux and macOS executors support tabs.

## Preview a remote change from your phone

For agent navigation, the site must allow agent access. In the worker's [CLI permissions](/executors/connect/#cli-grants), **Custom** with **Start and resume** allowed for **This executor only** is sufficient. This also lets the worker account start and resume chats.

1. [Connect a Linux or macOS worker](/executors/connect/#verify-the-connection) with Chromium or Chrome installed. Open a terminal on that worker in the project directory and start the development server. Keep it running and note the port.
2. In a chat on that worker, ask an agent with shell access to use `garcon-cli browser open http://localhost:5173`, navigate to the changed screen and leave the tab open under agent control. Substitute your server's port. The worker reaches its own loopback address, so you can keep the server bound to localhost.
3. On your phone, open the same Garcon workspace. In **Settings > App > Appearance > Mobile navigation bar**, enable **Browser**. Tap **Browser** on the bottom bar and select the agent's tab under **Open browser tabs**. Check the executor label.
4. Tap **Take control**. Try the changed interaction, such as filtering a list and clearing the filter. When you’re done, tap **Let agent continue**. On narrow screens, open **View actions** to find it.

To preview manually with CLI access off, tap **Browser > New browser tab**, select the worker if prompted and enter the localhost URL.

## Share control

Open an agent's tab to watch. Choose **Take control** to interact with the page yourself, then **Let agent continue** when finished. An agent cannot take control away from you.

Each executor supports eight tabs. Everyone in the workspace shares its tabs and temporary browser profile, including signed-in sessions. Closing one tab does not clear cookies. The browser stops 60 seconds after the last tab closes. Use a test account and sign out when done.

## Drive a tab from the CLI

Replace `TAB_ID` with the ID from open and `e12` with a reference from the current snapshot.

```sh
garcon-cli browser open http://localhost:5173 --json
garcon-cli browser snapshot TAB_ID
garcon-cli browser click TAB_ID e12
garcon-cli browser release TAB_ID
```

After navigation, take a fresh snapshot before choosing another element. Use `garcon-cli browser tabs` to check the holder and open dialogs. Repeat `--executor <uuid>` on every command when targeting another machine.

Even a human running the CLI uses **Agent browser access** rules in Settings. Defaults permit site access and downloads and deny uploads. Review site exceptions before handing off a signed-in tab. These rules govern CLI actions, not your direct interaction with the tab.

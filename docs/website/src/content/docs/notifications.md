---
title: "Notifications"
description: "Configure browser, sound and Telegram notifications, understand permission requirements and check delivery when Garcon is unfocused."
---

Notifications help you notice completed turns and requests that need attention without watching every chat. They do not replace checking the retained transcript or current queue state.

## Browser notifications

In each browser, open **Settings > Server > Notifications**, enable browser notifications and grant site permission. The preference defaults to off and applies to that browser. There is no per-chat switch. The Notification API requires a supported browser and a secure context, normally HTTPS or localhost.

When Garcon is unfocused, it sends completion, approval and structured-question notifications for AI conversations. Shell and Notes chats are excluded. Permission notifications retire when the corresponding request disappears. Browser and operating-system notification policies can still suppress delivery.

If nothing appears, check that Garcon is connected, switch to another application and verify site permissions and OS focus settings.

## Telegram

1. Under **Telegram notifications**, enter the private bot token and select **Save token**.
2. Open the setup link with the intended Telegram account and start the bot.
3. Select **Check for user message** and verify the linked account.
4. Select **Send test** and confirm receipt. Review what content leaves your workspace before enabling delivery for sensitive projects.

Telegram is an external service. Enabling it is separate from selecting a local model and from how executor transport is encrypted.

## Sound and interface preferences

Choose **Task completion sound** in **Settings > App > Behavior**. Theme settings are under **App > Appearance**. Both preferences apply to the current browser. A muted tab or browser autoplay policy can affect sound even when a turn completed successfully.

## Operational limits

Notifications are best-effort attention signals, not durable task receipts. A missing notification does not prove failure, and a delivered notification does not prove the code is correct. Use the chat, PR review record or CLI's exact-turn result for authoritative status.

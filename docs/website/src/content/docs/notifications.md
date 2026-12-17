---
title: "Notifications"
description: "Configure browser, sound and Telegram notifications, understand permission requirements and check delivery when Garcon is unfocused."
---

Notifications help you notice completed turns and requests that need attention without watching every chat. They do not replace checking the retained transcript or current queue state.

## Browser notifications

Open **Settings > Server > Notifications** and enable browser notifications, then accept the browser's permission request. The Notification API requires a supported browser and a secure context, normally HTTPS or localhost.

Garcon routes completion, approval and structured-question notifications when the application is unfocused and the chat permits them. Permission notifications retire when the corresponding request disappears. Browser and operating-system notification policies can still suppress delivery.

If nothing appears, check site permission, OS focus/do-not-disturb settings, HTTPS, the global preference and the chat's own notification setting. A focused application may intentionally avoid a desktop notification.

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

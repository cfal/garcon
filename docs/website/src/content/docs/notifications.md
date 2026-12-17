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

Configure Telegram under Notifications with the intended bot credentials and destination. Keep the token private and test delivery to your own chat before relying on it. Review what message content is sent to Telegram when handling proprietary projects.

Telegram is an external service. Enabling it is separate from selecting a local model and from how executor transport is encrypted.

## Sound and interface preferences

Completion sounds and visual preferences are in **Settings > App > Interface**. They belong to the current browser. A muted tab or browser autoplay policy can affect sound even when a turn completed successfully.

## Operational limits

Notifications are best-effort attention signals, not durable task receipts. A missing notification does not prove failure, and a delivered notification does not prove the code is correct. Use the chat, PR review record or CLI's exact-turn result for authoritative status.

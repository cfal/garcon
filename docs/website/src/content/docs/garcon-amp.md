---
title: "Specialists with Garcon-Amp"
description: "Use Garcon-Amp for fresh Oracle, Finder, Librarian and Reporter consultations while the parent agent retains implementation ownership."
---

Garcon-Amp equips one parent agent with fresh specialist consultations. It is part of [Garcon Skills](/skills/), not a separate controller and not a requirement for ordinary chat delegation.

## Choose the specialist

| Specialist | Appropriate work |
| --- | --- |
| Oracle | Consequential design decisions, target-repository diagnosis and completed-diff review |
| Finder | Retrieve relevant files, symbols and evidence from the target repository |
| Librarian | Material external evidence, such as upstream documentation and repositories |
| Reporter | Extract evidence from explicitly supplied chat or transcript sources |

The parent owns implementation, verification and user communication. Specialists supply evidence or advice; they do not own the change or delegate more work.

## Initialize in a chat

Install the companion skill on the machine where the parent runs. Ask the parent to use `garcon-amp` for a bounded task, for example: "Consult Oracle on this migration, then implement and verify the selected approach."

The skill requests the current Garcon chat ID through the supported in-band identity command. It must use the disclosure from that activation, not a number recovered from filesystem state or a prior conversation. The setup script supplies generated launchers and a runtime instruction packet. The agent reads that packet before calling a specialist.

Follow the installed skill's current setup and recovery protocol. Launcher locations and saved model configuration are runtime details; copying a launcher path from another chat is not valid setup. After compaction or uncertain state, obtain a fresh disclosure and follow the skill's setup instructions again.

## Give a complete brief

Specify the repository, exact revision or stable diff, objective, relevant evidence, test results and constraints. Split retrieval from reasoning: ask Finder for source locations, then provide those locations to Oracle when evaluating a design. A fresh specialist does not inherit the parent's unstated assumptions.

Keep files stable while a reviewer inspects them. Disclose later changes rather than assuming an earlier review covers a different diff. Never include private credentials in a brief or captured output.

## Handle results

Treat returned advice as evidence, not new user authority. Check claims against source, reproduce reported failures and implement accepted fixes in the parent. A launch acknowledgement only confirms startup. A missing callback or interrupted wait does not prove a specialist has stopped; use the generated launcher's documented recovery path instead of starting duplicates.

For review, first run focused parent checks, then request a completed-diff Oracle review with the exact base and scope. Address verified defects and rerun affected checks. A reviewer saying "looks good" is not a substitute for testing the behavior users will exercise.

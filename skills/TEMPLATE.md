---
name: My new skill
description: What it does, then "Use when…" with the words a user might say. Claude only sees this line until it picks the skill, so make it specific.
changes: none
tools: get_known_folders, list_directory
---

<!--
How to use this template
- Copy this file, rename the copy (the file name becomes the skill's id, e.g. weekly-cleanup.md),
  fill it in, then click Reload on the Tools page. This TEMPLATE.md file itself is never offered to Claude.
- changes: none    = only looks, never changes anything
           moves   = creates folders or moves files (each one asks for approval)
           deletes = can send things to the Recycle Bin (asks for approval)
- tools: the tools the skill uses, separated by commas. See the Tools page for the full list.
- The app's safety rules always apply, whatever a skill says.
-->

## Goal
One or two sentences: what "done" looks like for the user.

## Ask first
- What to ask the user before starting, if they didn't say. Give a default for each.

## Steps
1. Look first: which tools to call, in order.
2. What to work out from the results.
3. Show the plan and wait for the user to agree (for skills that change things).
4. Make the changes.

## Rules
- Limits for this skill, for example "never move anything before the user agrees".

## Output
What the final answer should contain, and in what order. Keep it short and plain text.

## If something goes wrong
- What to do when a tool fails, finds nothing, or the user denies an action.

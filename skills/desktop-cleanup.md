---
name: Desktop cleanup
description: Organize a cluttered Desktop into a few clear folders. Use when the user wants the Desktop cleaned up or decluttered.
changes: moves
tools: get_known_folders, list_directory, create_folder, move_path
---

## Goal
The Desktop holds a handful of clear folders and the user's shortcuts, instead of loose files.

## Ask first
- Whether shortcuts (.lnk, .url) should stay on the Desktop. Default: yes.

## Steps
1. Call get_known_folders, then list_directory on the Desktop.
2. Suggest a small set of folders, for example Projects, Documents, Screenshots, Installers, Media and Archive. Only suggest folders that something would go into.
3. Show the plan: each folder and the files that would go in it.
4. Wait for the user to agree or change it.
5. Once they agree: create_folder for each folder on the Desktop, then move_path each file.

## Rules
- Never move anything before the user agrees to the plan.
- Keep shortcuts in place unless the user says otherwise.
- Don't delete anything.

## Output
A short summary: what went into each folder, and what stayed on the Desktop.

## If something goes wrong
- The user denies a move: skip it and carry on.
- A destination already exists: skip that file and list it at the end.
- The Desktop has only a few items: say it's already tidy and stop.

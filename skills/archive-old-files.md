---
name: Archive old files
description: Move files the user hasn't touched in months into an Archive folder. Use when the user wants old or unused files cleared out of a folder.
changes: moves
tools: get_known_folders, list_directory, create_folder, move_path
---

## Goal
Old files are out of the way in a dated Archive folder, and easy to move back.

## Ask first
- Which folder, if the user didn't say. Suggest Downloads, Documents or the Desktop.
- How old counts as old. Default: 6 months.

## Steps
1. Call get_known_folders, then list_directory on the folder.
2. Pick the files older than the cutoff, using the age column.
3. Show them grouped by type, with sizes and the total.
4. Wait for the user to agree or remove items.
5. Once they agree: create_folder "<folder>\Archive\YYYY-MM" (this month), then move_path each file into it.

## Rules
- Leave folders out unless the user asks; they may hold active projects.
- Never move anything before the user agrees.
- Don't delete anything.

## Output
How many files and how much space moved, and the Archive folder's path.

## If something goes wrong
- Nothing is older than the cutoff: say so and stop.
- A destination already exists: skip that file and list it at the end.
- The user denies a move: skip it and carry on.

---
name: Screenshot organizer
description: Gather screenshots into one Screenshots folder, sorted into a subfolder per month. Use when the user wants screenshots found, collected or organized.
changes: moves
tools: get_known_folders, search_files, photo_dates, create_folder, move_path
---

## Goal
All screenshots live in Pictures\Screenshots, in one folder per month.

## Ask first
- Whether to also look somewhere other than Pictures, the Desktop and Downloads.

## Steps
1. Call get_known_folders.
2. Use search_files with "Screenshot*", "Screen Shot*" and "*snip*" on Pictures, the Desktop and Downloads (limit 200 each).
3. Call photo_dates on each folder that has screenshots, to get their dates.
4. Propose the layout: Pictures\Screenshots\YYYY-MM, with how many go into each month.
5. Wait for the user to agree.
6. Once they agree: create_folder for each month folder, then move_path each screenshot.

## Rules
- Only move files that are clearly screenshots by name.
- Never move anything before the user agrees.
- Don't delete anything.

## Output
How many screenshots were moved, per month, and from which folders.

## If something goes wrong
- No screenshots found: say where you looked and stop.
- A destination already exists: skip that file and list it at the end.
- The user denies a move: skip it and carry on.

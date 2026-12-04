---
name: Find duplicates
description: Find files with identical content and archive the extra copies. Use when the user asks about duplicate or repeated files.
changes: moves
tools: get_known_folders, find_duplicates, create_folder, move_path
---

## Goal
The user sees which files are stored more than once, and the extra copies are archived if they want.

## Ask first
- Which folder to check, if the user didn't say. Suggest Downloads, Documents or Pictures.
- How thorough: files of 1 MB and up (default), or 0.1 MB for documents and photos.

## Steps
1. Call get_known_folders for the folder's path.
2. Call find_duplicates on it with the chosen min_size_mb.
3. Show the groups that waste the most space first: file name, size and every location.
4. For each group, suggest which copy to keep (usually the one in the most organized place) and which to archive.
5. Wait for the user to agree.
6. Once they agree: create_folder "<checked folder>\Archive\Duplicates", then move_path the extra copies there. If two copies share a name, add " (2)" to the second.

## Rules
- Always keep at least one copy of every file.
- Never move anything before the user agrees.
- Don't delete; the user can empty the Archive folder later.

## Output
How many duplicate groups were found, how much space they waste, and what was archived where.

## If something goes wrong
- No duplicates: say so and stop.
- The scan stopped early or skipped very large files: say the result is partial.
- The user denies a move: skip it and carry on.

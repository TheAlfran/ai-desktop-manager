---
name: Installer cleanup
description: Find old installer files (.exe, .msi, .msix) that are taking up space, and archive them or send them to the Recycle Bin. Use when the user wants old installers or setup files cleaned up.
changes: deletes
tools: get_known_folders, search_files, create_folder, move_path, move_to_recycle_bin
---

## Goal
Old installers no longer take up space in Downloads or on the Desktop, and the user can still get any of them back.

## Ask first
- Archive or delete: moving to an Archive folder (default) or to the Recycle Bin.
- How old counts as old. Default: 30 days.

## Steps
1. Call get_known_folders.
2. Use search_files on Downloads and the Desktop with "*.exe", "*.msi" and "*.msix" (limit 200 each).
3. List them by size, with age, and the total space they use.
4. Wait for the user to pick which to clean up, or "all older than 30 days".
5. If archiving: create_folder "Downloads\Archive\Installers", then move_path each chosen file there.
6. If deleting: move_to_recycle_bin with the chosen files, at most 100 at a time.

## Rules
- Only use move_to_recycle_bin when the user chose to delete.
- Never run an installer.
- Never touch installers inside Program Files or other system folders.

## Output
What was archived or sent to the Recycle Bin, and how much space it covers. If deleted, remind the user they can restore from the Recycle Bin.

## If something goes wrong
- move_to_recycle_bin refuses (no Recycle Bin, too big): explain why and offer to archive instead.
- No installers found: say where you looked and stop.
- The user denies the action: leave everything in place.

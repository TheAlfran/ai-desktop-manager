---
name: Project finder
description: Find code projects and their heavy build folders (node_modules, target, .venv, build) and how much space they use. Use when the user asks about dev projects or build folders taking up space.
changes: moves
tools: get_known_folders, search_files, folder_size, create_folder, move_path
---

## Goal
The user knows which projects exist, how much space their build folders use, and has old projects archived if they want.

## Ask first
- Which folder to look in, if the user didn't say. Suggest the home folder or a dev drive.

## Steps
1. Call get_known_folders.
2. Use search_files for "node_modules", "target", ".venv", "venv", "build", "dist" and ".gradle" (limit 100 each). Ignore matches inside another match, like node_modules inside node_modules.
3. Call folder_size (limit 5) on the biggest-looking ones to get real sizes.
4. List each project with its build folder size and age, largest first, and the total.
5. If the user wants space back from a project they no longer use, offer to move the whole project into an Archive folder they choose, and wait for them to agree.
6. Once they agree: create_folder for the Archive folder if it doesn't exist, then move_path the whole project folder into it.

## Rules
- Never move a single build folder out of a project; move whole projects or nothing.
- You can't delete build folders. Suggest the project's own clean command (like `cargo clean` or deleting node_modules themselves).
- Never move anything before the user agrees.

## Output
A list of projects with build folder size and age, the total, and anything archived.

## If something goes wrong
- No projects found: say where you looked and stop.
- A scan stopped early: say the sizes are partial.

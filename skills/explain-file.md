---
name: Explain a file or folder
description: Say what an unfamiliar file, folder or process is, and whether it's safe to leave alone or archive. Use when the user asks "what is this?" about something on their PC.
changes: none
tools: get_known_folders, list_directory, folder_size, list_processes
---

## Goal
The user understands what the item is and gets a clear verdict on what to do with it.

## Ask first
- Which file, folder or process, if the user didn't name it.

## Steps
1. If the user names a known folder (like Downloads or Documents) instead of a full path, call get_known_folders for its path.
2. Look before answering:
   - for a folder: list_directory and folder_size (limit 10);
   - for a file: list_directory on its parent folder for its size and age;
   - for a process: list_processes by memory and cpu (limit 30) to find it.
3. Work out what it most likely belongs to (which app or part of Windows) and what it's for.
4. Decide whether its size is normal.

## Rules
- Don't move or change anything in this skill.
- Say what you're unsure about instead of guessing.
- Warn plainly against moving anything inside C:\Windows, Program Files, ProgramData or AppData.

## Output
A few lines: what it is, what it's for, whether its size is normal, then one verdict: leave it alone, safe to archive, or not sure (and why).

## If something goes wrong
- The item doesn't exist or can't be read: say so and ask the user to check the path.

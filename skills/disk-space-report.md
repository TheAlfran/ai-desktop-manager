---
name: Disk space report
description: Show where disk space is going, drive by drive and folder by folder. Use when the user is low on space or asks what's taking up room.
changes: none
tools: get_system_info, get_known_folders, folder_size
---

## Goal
The user knows how full each drive is and which folders and files use the most space.

## Ask first
- Nothing. Start with the home folder; offer to look at another folder or drive afterwards.

## Steps
1. Call get_system_info for free and total space on every drive.
2. Call get_known_folders, then folder_size (limit 10) on the home folder.
3. For the two or three largest subfolders, call folder_size again to go one level deeper.
4. Look for common space users: Downloads, Videos, old installers, node_modules or target folders, game libraries.

## Rules
- Only report. Don't move anything in this skill.
- C:\Windows, Program Files and AppData are context only; never suggest tidying them.

## Output
Plain text, in this order:
- each drive's free space, flagging any under 15% free;
- the largest folders with their sizes;
- the largest single files;
- two or three suggestions, naming the skill that helps (Tidy Downloads, Archive old files, Installer cleanup, Find duplicates).

## If something goes wrong
- folder_size says it stopped early: say the numbers are partial and suggest checking a smaller folder.
- A folder can't be read: skip it and mention it.

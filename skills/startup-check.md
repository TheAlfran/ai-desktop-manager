---
name: Startup and slowness check
description: Review the apps that start with Windows and the heaviest running processes, and explain each one. Use when the PC is slow, slow to start, or the fan is loud.
changes: none
tools: list_startup_items, list_processes, get_system_info
---

## Goal
The user knows what starts with Windows, what is using the most resources right now, and what they can safely turn off.

## Ask first
- Nothing.

## Steps
1. Call list_startup_items.
2. Call list_processes sorted by memory (limit 15), then by cpu (limit 10).
3. Call get_system_info for uptime, memory and CPU.
4. Sort each startup item and heavy process into: essential (drivers, security, sync the user relies on), optional (updaters, launchers, chat apps) or unknown.
5. Look for the likely causes of slowness: uptime over 7 days, memory over 85%, one process hogging CPU, many launchers starting at sign-in.

## Rules
- Only report. There is no tool to change startup settings, so don't try.
- Never suggest turning off security software or drivers.
- Say "unknown" rather than guess what a program is.

## Output
- One line per startup item and heavy process: what it is and whether it's needed.
- The likely causes of slowness, most likely first.
- How to turn off a startup app themselves: Task Manager > Startup apps > right-click > Disable.

## If something goes wrong
- list_startup_items fails: carry on with processes only and say so.
- Nothing stands out: say the PC looks healthy and suggest a restart if uptime is long.

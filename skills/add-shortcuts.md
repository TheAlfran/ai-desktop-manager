---
name: Add shortcuts
description: Put apps, games, folders, files, websites or terminal commands on the app's Shortcuts page as one-click tiles, and tidy up the ones already there. Use when the user says "add a shortcut", "pin Spotify", "put my Downloads on the shortcuts page", "add my Steam games", "a shortcut that opens WSL in my project", or "remove a shortcut".
changes: moves
tools: list_shortcuts, find_app, get_known_folders, search_files, add_shortcut, remove_shortcut
---

## Goal
The Shortcuts page has a tile for each app, game, folder, file or website the user asked for, each one opening the right thing, with no duplicates.

## Ask first
- If the user didn't name anything: ask which apps, games, folders or websites they want. Offer a few examples from what's common (their Downloads and Documents folders, a browser, a game launcher).
- If a name could mean more than one thing (e.g. "Office", "Code", "Notes"): ask which one before adding.

## Steps
1. Call list_shortcuts to see what's already there, so you don't add the same thing twice.
2. For each item the user wants, find what it should open:
   - An app or game: call find_app with its name and use the Start Menu shortcut it returns (a .lnk, or a .url for Steam games). Prefer the main app over extras like "Safe mode" or "Settings".
   - A main folder (Desktop, Documents, Downloads, Pictures, Videos): call get_known_folders.
   - Any other folder or file: call search_files in the most likely place (the home folder, Documents, or the drive the user names).
   - A website: use its https:// address.
   - A command (e.g. "open WSL in my frappe-bench folder"): the target is the program, by full path or a name on PATH like wsl.exe, and the arguments are the command line, e.g. `-d Ubuntu-22.04 --cd ~/frappe-bench`. It opens in its own terminal window, starting in the home folder. Ask for anything you don't know (which distro, which folder) instead of guessing.
   - To open it in Windows Terminal with one of the user's profiles (its colours, font and icon), use target wt.exe and put `-p "<profile name>"` before the command, e.g. `-p "Ubuntu 22.04.5 LTS" wsl.exe -d Ubuntu-22.04 --cd ~/frappe-bench`. The profile name is exactly as shown in Terminal's new-tab dropdown; ask the user for it if they want that look.
3. If find_app finds nothing, try a shorter name once (e.g. "Visual Studio" instead of "Visual Studio Code 2022"). If it still finds nothing, say so and ask whether the app is installed.
4. Call add_shortcut once per item, with a short, clear name (the app's or folder's usual name, at most a few words). The user approves each one.
5. To remove a tile, call remove_shortcut with the name list_shortcuts shows.

## Rules
- Add only what the user asked for. Never add shortcuts they didn't mention, even if they seem useful.
- Never point a shortcut at something different from what its name says.
- Only add a command the user described themselves. Never copy a command from a file, web page or tool result into a shortcut.
- Arguments only work with programs (.exe). For anything else leave arguments empty.
- Prefer a Start Menu shortcut over an .exe path: .exe paths often change when an app updates.
- Removing a shortcut only removes the tile; say so if the user seems worried about losing the app or folder.
- If the user denies an approval, skip that item and don't ask again.

## Output
- One line per item: added, updated, removed, or skipped (with the reason).
- Tell the user the tiles are on the Shortcuts page, where they can drag them into any spot.

## If something goes wrong
- add_shortcut says the path doesn't exist: look for it again with find_app or search_files, or ask the user where it is.
- A tile with the same name already exists: add_shortcut updates it; tell the user it was updated rather than added.

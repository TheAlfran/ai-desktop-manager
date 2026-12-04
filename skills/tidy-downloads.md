---
name: Tidy Downloads
description: Sort the Downloads folder into subfolders by type and age. Use when the user wants Downloads cleaned up, organized or sorted.
changes: moves
tools: get_known_folders, list_directory, create_folder, move_path
---

## Goal
Downloads is sorted into a few clear subfolders, with nothing lost and nothing overwritten.

## Ask first
- Which folder, if the user means something other than Downloads.
- Nothing else: propose sensible defaults and let the user change the plan.

## Steps
1. Call get_known_folders, then list_directory on the Downloads folder.
2. Group the files: Installers (.exe .msi .msix), Archives (.zip .7z .rar), Documents (.pdf .docx .xlsx .pptx .txt), Images, Videos, Audio, and Other. Note anything older than 90 days.
3. Propose a plan: which subfolders to create inside Downloads, and how many files go into each. Mention the biggest files and any old installers.
4. Stop and wait for the user to agree. Let them change the plan.
5. Once they agree: create_folder for each new subfolder, then move_path each file into it.

## Rules
- Never move anything before the user agrees to the plan.
- Leave existing subfolders where they are; only sort loose files.
- Don't delete. Files the user wants gone go to "Downloads\Archive".

## Output
A short summary: how many files went into each subfolder, and anything left in place and why.

## If something goes wrong
- The user denies a move: skip that file and carry on with the rest.
- A destination already exists: skip that file and list it at the end.
- Downloads is already tidy or empty: say so and stop.

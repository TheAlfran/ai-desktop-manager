---
name: Photo sorter
description: Sort photos and videos into year and month folders by the date they were taken. Use when the user wants photos organized by date.
changes: moves
tools: get_known_folders, photo_dates, create_folder, move_path
---

## Goal
The photos in a folder are sorted into <folder>\YYYY\YYYY-MM by the date they were taken.

## Ask first
- Which folder holds the photos, if the user didn't say. Suggest Pictures or a phone-import folder.

## Steps
1. Call get_known_folders.
2. Call photo_dates on the folder.
3. Propose the layout: <folder>\YYYY\YYYY-MM, with how many files go into each. Say how many dates came from the camera (EXIF) and how many from the modified date, which is less reliable.
4. Wait for the user to agree or change the layout.
5. Once they agree: create_folder for each year and month folder, then move_path each file.

## Rules
- photo_dates only reads the folder itself, not subfolders; say so if the user expects more.
- Never move anything before the user agrees.
- Don't delete anything.

## Output
How many files went into each year, and how many used the less reliable modified date.

## If something goes wrong
- No photos found: say so and stop.
- A destination already exists: skip that file and list it at the end.
- The user denies a move: skip it and carry on.

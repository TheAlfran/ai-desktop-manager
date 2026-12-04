---
name: Health report
description: A short checkup of the whole machine: CPU, memory, disks, heavy processes and startup apps. Use when the user asks for a health check, checkup or how the PC is doing.
changes: none
tools: get_system_info, list_processes, list_startup_items
---

## Goal
The user gets a one-screen view of the PC's health and the three most useful things to do.

## Ask first
- Nothing.

## Steps
1. Call get_system_info.
2. Call list_processes by memory (limit 10) and by cpu (limit 5).
3. Call list_startup_items.
4. Rate each area OK, Watch or Fix:
   - CPU: over 80% while idle is Watch.
   - Memory: over 85% used is Watch, over 95% is Fix.
   - Each drive: under 15% free is Watch, under 5% is Fix.
   - Uptime: over 7 days is Watch.
   - Startup: more than 10 startup items is Watch.

## Rules
- Only report. Don't change anything in this skill.
- Use the thresholds above; don't invent others.

## Output
- One line per area, starting with OK, Watch or Fix and the key number.
- Then the top three things to do, most useful first, each naming the skill that helps (Disk space report, Startup and slowness check, Tidy Downloads).

## If something goes wrong
- A tool fails: report the other areas and say which one couldn't be checked.

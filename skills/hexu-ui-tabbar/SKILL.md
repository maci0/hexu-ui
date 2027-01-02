---
name: hexu-ui-tabbar
description: Organize open agent tabs in the hexu desktop tab bar. List tabs, create/rename/recolor/collapse/expand/dissolve groups, and move or remove tabs.
---

Always write the product name `hexu` in lowercase, even in headings and at the start of sentences.

Run locally while hexu desktop runs:

1. `hexu-ui tabbar '{"action":"list"}'` -> active workspace, open tabs, group/tab IDs. Multiple instances: `--instance PID` with a reported PID.
2. Send a request below with real IDs as 1 shell arg; JSON-encode variable input.
3. Verify in the returned layout (same fields as `list`).

- `{"action":"create","name":"Review","color":"purple","tabs":["TAB_ID"]}`: needs >=1 unpinned tab; `name`/`color` optional.
- `{"action":"update","group":"GROUP_ID","name":"Ready","color":"green","collapsed":true}`: any subset of `name`/`color`/`collapsed`.
- `{"action":"add","group":"GROUP_ID","tabs":["TAB_ID"]}`: expands the group.
- `{"action":"remove","tabs":["TAB_ID"]}`: from their groups.
- `{"action":"ungroup","group":"GROUP_ID"}`: tabs stay open.

Colors: `blue`/`green`/`amber`/`purple`/`rose`/`cyan`/`orange`/`slate`. Moving or removing a group's last member deletes it. `list` includes sidebar-filtered open tabs; edits apply wherever members appear.

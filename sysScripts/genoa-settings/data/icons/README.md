# Drawer icons

## Add an icon

1. Save the SVG in this directory.
2. In [Icon credits](ATTRIBUTION.md), replace the sample row with the file's details. Use `[Icon title](SOURCE_URL)` and `[License name](LICENSE_URL)` for the links. Copy the row for each additional icon.
3. Record any edits, such as `Renamed file only` or `Changed the fill to white`. Use `Unmodified` if nothing changed.
4. Check the source and license for each file. Keep any supplied notices and include the finished credits with the icons.

## What still needs code

The drawer currently uses named theme icons from `DRAWER_WIDGETS` in [drawer.rs](../../src/drawer.rs). Adding files here alone won't register them. Keep user-selectable icons separate from `AUTOMATIC_DRAWER_APPLICATIONS` so apps with their own icons keep them.

Check that the selected icon appears in Settings and Waybar after saving, then check that an existing automatic shortcut still works. Repeat for both a fresh install and an update. The [updater](../../../updater/src/main.rs) runs the [install wizard](../../../install-wizard/src/main.rs) in refresh mode, so both paths can share the same asset installation step.

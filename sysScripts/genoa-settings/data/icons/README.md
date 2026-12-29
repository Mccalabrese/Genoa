# Drawer icons

## Add an icon

1. Save the SVG in this directory. Use a stable filename with a stem of up to 64 ASCII letters, digits, underscores or hyphens, such as `mail_message.svg`. Saved shortcuts use this stem.
2. In [Icon credits](ATTRIBUTION.md), replace the sample row with the file's details. Use `[Icon title](SOURCE_URL)` and `[License name](LICENSE_URL)` for the links. Copy the row for each additional icon.
3. Record any edits, such as `Renamed file only` or `Changed the fill to white`. Use `Unmodified` if nothing changed.
4. Check the source and license for each file. Keep any supplied notices and include the finished credits with the icons.

## Distribution

[Cargo](../../build.rs) bundles the SVGs into `genoa-settings`. Rebuild after adding files. The build changes the Adwaita fills `#474747` and `#2e3436` to `#f6f5f4` for dark panels. The source SVGs stay unchanged.

The [install wizard](../../../install-wizard/src/main.rs) runs `genoa-settings --render-managed-config` during installation and refresh. That command and the Settings window copy the bundled icons to `$XDG_DATA_HOME/genoa/icons/bundled/` (normally `~/.local/share/genoa/icons/bundled/`).

## Personal icons

In **Settings → App drawer**, choose an app, open **Choose an icon**, then click a picture or **Import icon…**. Imports accept local PNG and SVG files up to 1 MiB. Genoa stores a PNG copy in the separate `personal/` directory. Updates leave these copies alone.

Select **Save app drawer** to apply the shortcuts to Waybar. Choosing the same app again lets you change its icon in place. Apps with dedicated icons skip the picker.

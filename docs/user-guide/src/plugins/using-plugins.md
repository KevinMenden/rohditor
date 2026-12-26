# Using plugins

Plugins add adjustments, [commands](plugin-commands.md), export formats, **Model packs** and **Preset packs** without changing Rohditor's own code. Install only plugins you trust.

![The Plugins section in Settings](../images/plugins.png)

## Install, update and remove

1. Press <kbd>Ctrl</kbd>+<kbd>,</kbd> and open **Settings → Plugins**.
2. Click **Install…** and choose a plugin folder, `.zip` or `.tar.gz` archive. Review its name, version and capabilities, then click **Accept & Install**.
3. To replace an installed plugin, click **Update…** on its card. Review the version change and any new capabilities, then click **Accept Update**.
4. To turn a plugin off or on again, click the switch on its card.
5. To uninstall, click **Remove** and then **Remove?**. This does not delete edits in your photos.

New installs start switched on, and an update keeps your choice. While a plugin is off, its adjustments, export formats, models and presets are not offered. Photos keep their **Plugin edits**, but are shown and exported without them.

To use a plugin on a photo, see [Plugin adjustments](plugin-adjustments.md) and [Presets](../editing/presets-and-copy-paste.md).

## Export formats

Plugin formats appear in the [export](../library/export.md) and batch export dialogs, with their options. Export presets that use the format of a plugin that is off or removed stay, but you cannot export with them until it is back.

## Capabilities

Most plugins need no capabilities. `bundle-read` lets a plugin read files from its own folder.

A manually copied plugin whose capabilities you have not accepted shows **Approval required**. Click **Accept capabilities**, then **Accept?**, only if you trust it.

## Tips

- With two or more plugin adjustments on a photo, the fitted view looks a little softer while you drag a slider, mask or brush, and blur-like effects can look stronger. It settles when you let go. The 1:1 view and exports are not affected.
- If a plugin fails, its card shows **Off until restart**. Your edits are kept.
- To make a plugin of your own, see [Write your first plugin](https://github.com/KevinMenden/rohditor/blob/main/docs/plugins/README.md).

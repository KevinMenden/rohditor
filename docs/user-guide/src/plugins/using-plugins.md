# Using plugins

Plugins add adjustments, [commands](plugin-commands.md), export formats, **Model packs** and **Preset packs** without changing Rohditor's own code. Install only plugins you trust.

![The Plugins section in Settings](../images/plugins.png)

## Install, update and remove

1. Press <kbd>Ctrl</kbd>+<kbd>,</kbd> and open **Settings → Plugins**.
2. Click **Install…** and choose a plugin folder, `.zip` or `.tar.gz` archive. Review its name, version and capabilities, then click **Accept & Install**.
3. To replace an installed plugin, click **Update…** on its card. Review the version change and any new capabilities, then click **Accept Update**.
4. To uninstall, click **Remove** and then **Remove?**. This does not delete edits in your photos.

New installs start enabled. Their adjustments are in the Develop panel: see [Plugin adjustments](plugin-adjustments.md). An update keeps the plugin's current enabled choice.

## Export formats

Formats of enabled plugins appear in the [export](../library/export.md) and batch export dialogs, with the options they offer. If you turn a plugin off or remove it, presets that use its format stay, but you cannot export with them until it is back.

## Capabilities

Plugins have no additional capabilities by default. `bundle-read` lets a plugin read files from its own folder; always check the review before accepting.

A manually copied plugin whose capabilities you have not accepted shows **Approval required**. Click **Accept capabilities**, then **Accept?**, only if you trust it.

Updating or removing a plugin keeps its **Plugin edits** in each photo's **Recipe**. Rohditor warns about missing, unapproved or different-version plugins instead of discarding those edits.

With two or more **Plugin edits** switched on, the fitted view looks a little softer while you drag a slider, mask or brush, and blur-like effects can look stronger. It settles when you let go. The 1:1 view and exports are not affected.

A plugin fault stops the current render before a partial frame is cached or exported. Retry to render without the faulted edit; the plugin stays off until Rohditor restarts.

# Settings

What each setting does, and how it is set when you first start Rohditor.

![The settings dialog with its sections on the left and the Processing settings on the right](../images/settings.png)

Press <kbd>Ctrl</kbd>+<kbd>,</kbd> to open the settings, and type in the search field to find one by
name. A change is saved and used at once, unless the table says that it needs a restart. These
settings apply to all photos; the edits of one photo are in the
[Develop panel](../editing/develop-panel.md).

## Appearance

| Setting | What it does | Default |
| --- | --- | --- |
| **Color theme** | The tint of the panels and the accent color: Violet, Ocean, Citrus or Ember. The area around the photo stays gray. | Violet |

## Processing

| Setting | What it does | Default |
| --- | --- | --- |
| **Demosaic algorithm** | How the sensor's color mosaic becomes a full-color photo: Malvar-He-Cutler, RCD, AMaZE or Neural. Neural also removes noise and needs a model that you install yourself. This is the default: a photo can use another one, see [Demosaic](../editing/demosaic.md). | AMaZE |
| **Output gamut mapping** | What happens to colors that the output color space cannot hold. **Clip** cuts them off. **Chroma compress** makes them less saturated but keeps their hue and lightness. | Clip |

## Neural Models

Models are optional and run on your computer. **Download** gets one of Rohditor's own models;
**Install…** adds a model file you already have.

| Model | Used for | Download |
| --- | --- | --- |
| **Subject mask**, **Sky mask** | [Masks](../editing/local-adjustments.md) that find the subject or the sky | 188 MB, 176 MB |
| **Upscale** | **AI upscale** in the [export](../library/export.md) | 4 MB |
| **Interactive mask** | Selecting an object with a click | None yet, install a SAM 2.1 model |
| **Demosaic & raw denoise** | The Neural demosaic algorithm | None yet |

If you have several models for a task, click **Select** on the one to use. It is used from then on.
A photo can use another demosaic model than the selected one, see
[Demosaic](../editing/demosaic.md).

## Plugins

**Install…** adds a plugin folder, `.zip` or `.tar.gz` archive after you review its capabilities.
Each plugin card has a switch to turn it off, **Update…** and **Remove**. See [Using plugins](../plugins/using-plugins.md).

## Editing

| Setting | What it does | Default |
| --- | --- | --- |
| **Automatic noise reduction** | Starts noisy photos with color noise reduction. Photos you have edited, and those with little noise, stay as they are. | On |
| **Allow agents to edit photos** | Lets [AI agents](../agents/mcp-server.md) on your computer see and edit your photos. | Off |
| **Custom agent** | The command of an [agent of your own](../agents/custom-agent.md), to choose in the Agent panel. | Empty |

## Library

| Setting | What it does | Default |
| --- | --- | --- |
| **Library folders** | The folders Rohditor watches, so that you can search all of them at once. Folders you open under **Files** are added too. | None |
| **Search index** | **Rescan** looks for new and changed photos. **Rebuild Index** starts the index over; no edits or ratings are lost. | |
| **Auto-advance** | Opens the next photo after you rate, label, pick or reject the open one with a key. | On |
| **Write ratings, labels and keywords to XMP sidecars** | Also saves them in an `.xmp` file next to the photo, for Lightroom, Capture One and darktable. Rohditor always reads such files. | Off |
| **Write smart previews** | Keeps a small copy (`.rohsmart`) of each photo you open or edit next to the RAW, for the phone app. Each takes about 1 to 3 MB. Opening a folder renews the outdated ones in it, for example after an update. Copies the [LUTs](../editing/luts.md) they use there too. For a whole folder at once, see [From a shoot to your phone](../library/phone.md). | Off |
| **Default creator**, **Default copyright** | Written into [exported](../library/export.md) photos that do not name their own. | Empty |
| **Folder for published albums** | The main folder in which a [published album](../library/publish-albums.md) is proposed a folder of its own. | None |

## Performance

| Setting | What it does | Default |
| --- | --- | --- |
| **CPU only** | Does not use the graphics card for processing photos. Try it if photos look wrong. Needs a restart. | Off |

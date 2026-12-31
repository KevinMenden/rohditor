# Batch export

Export many photos at once, with the same format and size, while you keep working.

![The batch export dialog with the folder, the file name and an example of it](../images/batch-export.png)

## How to use it

1. Select the photos with <kbd>Ctrl</kbd>-click or <kbd>Shift</kbd>-click, or all of them with
   <kbd>Ctrl</kbd>+<kbd>A</kbd>.
2. Press <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>E</kbd>, or right-click and choose
   **Export Selection…**.
3. Choose the **Folder**. Leave it empty to save each file next to its photo.
4. Set the **File name**, and check it in the **Example** below.
5. Choose the format and size as for [a single photo](export.md), then click **Export**.

## File names

Text in braces is filled in for each photo:

| Type | To get |
| --- | --- |
| `{name}` | The name of the RAW file, without its ending |
| `{seq}` | A number that counts up: 1, 2, 3 |
| `{seq:4}` | The same with four digits: 0001, 0002 |
| `{date}` | The capture date, such as 2026-05-31 |
| `{camera}` | The camera model |

The default, `{name}-edited`, turns `River.ARW` into `River-edited.jpg`.

## If it exists

- **Skip**, the default, keeps the existing file and does not export that photo.
- **Rename** adds a number to the new file, such as `River-edited-1.jpg`.
- **Replace** overwrites the existing file.

## Tips

- The status bar shows the progress. The cross next to it cancels the export; files that are done
  stay.
- At the end, a summary lists any photo that failed, and why.
- To export a whole album, right-click it in the **Albums** tab and choose **Export Photos…**.
  To keep a folder up to date with it, [publish the album](publish-albums.md) instead.
- Each photo is exported with its own edits, and one without edits as it looks when you open it.
  To give them the same look first, see
  [Presets and copy/paste](../editing/presets-and-copy-paste.md).

# Getting started

Install Rohditor, open a folder of RAW photos, make a first edit and export it.

![Rohditor with a photo open: the files on the left, the filmstrip below and the Develop panel on the right](images/getting-started.png)

## Install

Download the package for Linux, macOS or Windows from
[GitHub Releases](https://github.com/KevinMenden/rohditor/releases). The
[README](https://github.com/KevinMenden/rohditor#getting-started) has the steps for each system,
including how to get past the first-launch warning on macOS and Windows.

## Edit your first photo

1. Click **Open Folder** (<kbd>Ctrl</kbd>+<kbd>K</kbd>) and choose a folder with RAW photos. It
   appears under **Files** on the left.
2. Click a photo in the file list or in the filmstrip. <kbd>←</kbd> and <kbd>→</kbd> go to the
   previous and next one.
3. In the [Develop panel](editing/develop-panel.md) on the right, click **Auto** next to
   **Tone** for a starting point, then drag sliders such as **Exposure** until you like the photo.
4. Press <kbd>\\</kbd> to see the photo without your edits, and again to return.
5. Click the export button at the top right (<kbd>Ctrl</kbd>+<kbd>E</kbd>) to
   [save a JPEG](library/export.md).

## Tips

- Rohditor never changes your RAW files. Your edits are saved automatically in a small `.rohdit`
  file, the sidecar, next to each photo. Move it along with the photo.
- If a sidecar is damaged, its photo opens without your edits and a notice says so. When you then
  change the photo, Rohditor keeps the damaged file next to it, with `.unreadable` added to its name.
- Thumbnails show your edits too, a moment after they are saved. Photos you have not edited show the
  camera's own picture.
- If your edits cannot be saved, for example because the disk is full, Rohditor tells you and keeps
  them while it is running. Free some space, then open the photo and close it again to save them.
  Quitting before that loses them.
- When a cloud folder or another program changes the open photo's sidecar, Rohditor loads that edit
  and tells you, and undo brings yours back. If you had unsaved changes, yours stay and the other
  edit becomes a [snapshot](editing/snapshots.md).
- A photo that was last edited in a newer Rohditor opens with a notice at the bottom, and your
  changes to it are not saved. Update Rohditor to go on editing it. The same happens when a newer
  Rohditor saves the photo while you have unsaved changes: they stay on screen, but are not saved.
  Until you update, you also cannot export the photo, copy its settings or save them as a preset.
- <kbd>Ctrl</kbd>+<kbd>Z</kbd> undoes a step, <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>Z</kbd> redoes
  it.
- Scroll over the photo to zoom and drag to move it. Double-click to fit it to the window again.
- The status bar shows the photo's size with your crop, as exported at **Original** size, and how
  large you see it: at 100%, one photo pixel fills one screen pixel.
- Is a photo missing? Its format may not be supported yet: see the
  [supported cameras](reference/supported-cameras.md).

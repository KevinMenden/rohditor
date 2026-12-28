# How edits are saved

Rohditor saves your edits by itself, a moment after each change, and never changes your RAW files.

The edits of a photo are in a small `.rohdit` file next to it, the sidecar. Move it along with the
photo.

## When something goes wrong

- **Your edits cannot be saved**, for example because the disk is full: Rohditor tells you and keeps
  them while it is running. Free some space, then open the photo and close it again to save them.
  Quitting tries once more too, and edits that still cannot be saved then are lost.
- **A sidecar is damaged:** the photo opens without your edits, and a notice says so. When you then
  change the photo, Rohditor keeps the damaged file next to it, with `.unreadable` added to its name.

## When something else changes the sidecar

- **A cloud folder or another program changes the open photo's sidecar:** Rohditor loads that edit
  and tells you, and undo brings yours back. If you had unsaved changes, yours stay and the other
  edit becomes a [snapshot](snapshots.md).
- **Your sync app keeps two sidecars of one photo:** Rohditor lets you
  [choose between them](edited-in-two-places.md).
- **The photo was last edited in a newer Rohditor:** it opens with a notice at the bottom, and your
  changes to it are not saved. You also cannot export it, copy its settings or save them as a
  preset. Update Rohditor to go on editing it. The same happens when a newer Rohditor saves the
  photo while you have unsaved changes: they stay on screen, but are not saved.

# Virtual copies

A virtual copy lets you keep several independent versions of the same photo without duplicating its RAW file.

## How to use it

1. Right-click a photo in the gallery, filmstrip, or folder tree and choose **Create Virtual Copy**. You can also use **Photo → Create Virtual Copy** or the command palette (`photo: create virtual copy`).
2. The new copy appears next to its original with a **Copy 2** badge (then **Copy 3**, and so on) and is selected for editing.
3. Edit, rate, label, flag, add metadata, or place the copy in an album independently of its original.
4. Select the original and a copy together to compare them side by side or export both in one batch. Exported copies include `-copy-N` in `{name}` so files do not collide.
5. To remove a copy, choose **Delete Virtual Copy…** from the context menu, **Photo** menu, or command palette. Rohditor asks first and keeps the RAW file untouched. Other versions of the copy's edit, from [editing in two places](edited-in-two-places.md), are deleted with it.

## Tips

- Each virtual copy stores its own edits, marks, metadata, and snapshots in a sidecar named `<file>.copy-<n>.rohdit` beside the RAW file.
- Virtual copies never read or write XMP sidecars.
- Creating a copy copies the current edits of the source photo or copy so you can branch from any look.

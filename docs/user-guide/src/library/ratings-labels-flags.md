# Ratings, labels and flags

Mark the photos worth keeping with one key each, then show only those.

![Gallery thumbnails with stars, color labels and flags](../images/ratings-labels-flags.png)

## How to use it

1. Open the first photo of a shoot, or click it in the gallery (<kbd>G</kbd>).
2. Press <kbd>P</kbd> to pick it or <kbd>X</kbd> to reject it. Rohditor goes on to the next photo.
3. Go through the picked photos again and rate them with <kbd>1</kbd> to <kbd>5</kbd>.
4. Set **Stars**, **Label** or **Flag** above the thumbnails to show only the photos that match.

## The keys

| Mark | Keys |
| --- | --- |
| Stars | <kbd>1</kbd> to <kbd>5</kbd>, <kbd>0</kbd> for none |
| Color label | <kbd>6</kbd> Red, <kbd>7</kbd> Yellow, <kbd>8</kbd> Green, <kbd>9</kbd> Blue |
| Flag | <kbd>P</kbd> Picked, <kbd>X</kbd> Rejected, <kbd>U</kbd> Unflagged |

## Tips

- Press a label's key again to remove the label. **Purple** has no key: search for it in the command
  palette (<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>P</kbd>).
- You can also click the stars on a thumbnail. Click the current rating again to remove it.
- With several photos selected, a key marks all of them and stays where it is.
- To stay on a photo after marking it, turn off **Settings → Library → Auto-advance**.
- Rejected photos are only faded. Rohditor never deletes them.
- Hesitating between two photos? [Compare them](compare-photos.md) side by side.

## With Lightroom, Capture One or darktable

Rohditor reads the stars, color labels and keywords in the `.xmp` files of other editors, until you
change them in Rohditor. To send your stars, labels and keywords back to them, turn on
**Settings → Library → Write ratings, labels and keywords to XMP sidecars**.

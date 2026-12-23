# Merge photos

Combine several photos of the same scene into one new photo with less noise, which you edit like
any other RAW photo.

![The Merge Photos dialog with the base photo and the strength](../images/merge-photos.png)

## How to use it

1. Take a burst: several photos right after each other, with the same exposure.
2. Select them with <kbd>Ctrl</kbd>-click or <kbd>Shift</kbd>-click, then right-click one and
   choose **Merge Photos…**.
3. Choose the **Base photo**, or leave it at **Sharpest**. The merged photo shows its moment and
   starts with its edits. Only the noise reduction is set anew.
4. Choose the **Strength**, and click **Merge**.
5. When it is done, click **Open** in the notification.

The merged photo is saved next to the base photo: `River.ARW` becomes `River-merged.dng`. Your
photos are not changed, and no existing file is replaced.

## Strength

- **Low** is the most careful with things that moved, and leaves more noise.
- **Standard** suits most bursts.
- **High** leaves the least noise, but what moved can leave faint traces.

## Tips

- Hold the camera as still as you can. Small movements between the photos are lined up.
- The photos must come from the same camera, with the same size and exposure. If they cannot be
  merged, the dialog says why.
- More photos leave less noise. Four photos can leave about half of it.
- The status bar shows the progress. The cross next to it cancels the merge, and no file is left.
- Photos from cameras with an X-Trans sensor cannot be merged.

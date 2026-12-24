# Merge photos

Combine several photos of the same scene into one new photo, which you edit like any other RAW
photo.

- **Less noise** averages a burst: photos with the same exposure.
- **HDR** combines a bracket: photos with different exposures. The new photo has the highlights of
  the darkest one and the clean shadows of the brightest one.

![The Merge Photos dialog with the base photo and the strength](../images/merge-photos.png)

## How to use it

1. Take the photos right after each other. For HDR, use your camera's bracketing, for example three
   photos 2 stops apart.
2. Select them with <kbd>Ctrl</kbd>-click or <kbd>Shift</kbd>-click, then right-click one and
   choose **Merge Photos…**.
3. **Merge for** is already set to **HDR** if the exposures differ.
4. Choose the **Base photo**, or leave it at **Sharpest** or **Middle exposure**. The merged photo
   shows its moment and starts with its edits. Only the noise reduction is set anew.
5. Click **Merge**. When it is done, click **Open** in the notification.

The merged photo is saved next to the base photo: `River.ARW` becomes `River-merged.dng`. Your
photos are not changed, and no existing file is replaced.

## Strength

For less noise. **Low** is the most careful with things that moved, **High** leaves the least noise
but can leave faint traces of them. **Standard** suits most bursts.

## Tips

- An HDR photo opens as bright as its base photo. To bring back a white sky, lower **Exposure**,
  then raise **Shadows**.
- Hold the camera as still as you can. Small movements are lined up.
- The photos must come from the same camera, with the same size. If they cannot be merged, the
  dialog says why.
- Four photos can leave about half of the noise.
- The cross in the status bar cancels the merge, and no file is left.
- Photos from cameras with an X-Trans sensor cannot be merged.

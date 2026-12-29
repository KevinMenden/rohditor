# Lightroom presets

Bring your Lightroom presets along: Rohditor turns `.xmp` files, and the older `.lrtemplate` ones,
into presets of its own.

## How to import them

1. Scroll to the **Presets** section at the end of the [Develop panel](develop-panel.md) and click
   **Import**.
2. Choose one or more files. Presets that came as a `.zip` have to be unpacked first.
3. Read the list of what could not be taken over, if there is one, and click **Close**.
4. Use them like any other [preset](presets-and-copy-paste.md), with the **Amount** slider.

A preset changes only what it changed in Lightroom. If it only sets the contrast, your photo keeps
its exposure.

## Similar, not the same

Lightroom and Rohditor calculate differently, so expect the same mood and not the same picture. How
strong each slider becomes is an estimate for now. Use **Amount** if a look is too strong, or
change single sliders afterwards.

These parts are left out, and the list names them for each preset:

- Camera calibration, camera profiles and the looks stored in them
- Masks
- White balance, crop and lens corrections
- Sharpening and noise reduction
- The brightness and balance of color grading
- Point color and lens blur
- The tone sliders from before 2012, and tone curves that go down

A preset that has nothing else is not imported.

## Tips

- To get a file out of Lightroom Classic, right-click the preset there and choose **Export**.
- If a name is taken, the new preset gets a number. Importing never replaces a preset.
- A preset that uses Lightroom's automatic tone gets
  [Auto tone first](presets-for-many-photos.md).
- Film looks often are a stored look, which is left out. If you have the same look as a `.cube` file,
  import it as a [LUT](luts.md).
- You can have up to 1024 presets.

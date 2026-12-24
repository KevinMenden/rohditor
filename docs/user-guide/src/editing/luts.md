# LUTs

A LUT gives a photo a ready-made look, such as that of a film, from a `.cube` file.

![The LUT section with a look chosen, next to the photo it colors](../images/luts.png)

## How to use it

1. In the Develop panel, click **Import** next to **LUT** in the **Color** group.
2. Choose one or more `.cube` files. A single one is applied to the photo right away.
3. Choose another one, or **None**, next to **Look**.
4. Drag **Amount** to the left to mix in less of it.

## Pick the right files

Use LUTs made for photos, which expect a normal picture (sRGB or Rec. 709). LUTs that convert the
log footage of a video camera, such as S-Log or V-Log, are not meant for photos: they make them far
too contrasty.

Rohditor reads 3D LUTs in the `.cube` format. If it cannot use a file, a message says why.

## Remove a LUT

Choose **Remove LUT…** next to **Look**, then the LUT. Photos that use it keep it in their edit, but
are shown and exported without it. Import the same file again to get the look back.

## In the phone app

With **Write smart previews** on in the [settings](../reference/settings.md), Rohditor also copies
the LUT of each photo you open next to it, as a `.rohlut` file. The phone app downloads and applies
it. Until it arrives, a note under the photo names it. You cannot change the LUT on the phone.
Removing a LUT on the computer leaves these copies, so the phone keeps applying it.

## Tips

- The look comes after the other color settings, so **Exposure** and **White balance** still work as
  usual under it.
- **Auto** sets the light about as it would without the look, so it does not work against it.
- Rohditor keeps its own copy of the files you import, so you can delete the originals.
- A photo or [preset](presets-and-copy-paste.md) from another computer needs the same file there.
  The section says so when it is missing. The file may have another name.

# Demosaic

Choose how a photo gets its full colors from the sensor, for that photo alone.

A sensor pixel sees only red, green or blue. Demosaicing works out the other two colors. No method
is the best for every photo, and the differences are small: look for them in fine detail.

## How to use it

1. Open a photo and zoom to full size (<kbd>Ctrl</kbd>+<kbd>1</kbd>).
2. In the [Develop panel](develop-panel.md), find **Demosaic** under **Detail**.
3. Choose a **Method**, and compare fine patterns such as fabric, hair or leaves.

| Method | Good for |
| --- | --- |
| **App default** | Whatever is chosen in the [settings](../reference/settings.md), now and later |
| **AMaZE** | Fine detail at low ISO |
| **RCD** | Round shapes and thin lines, with fewer artifacts in noisy photos |
| **Malvar-He-Cutler** | Speed |
| **Neural** | High ISO: it removes noise at the same time |

## Tips

- **Neural** needs a [model](../reference/settings.md#neural-models). With it, **Neural denoise**
  appears under **Noise reduction**.
- If a photo asks for **Neural** on a computer without the model, Rohditor uses AMaZE and says so
  here and after an export. Your choice is kept.
- [Presets and copy/paste](presets-and-copy-paste.md) carry the method to other photos.
- Photos that are already demosaiced, such as linear DNG files, do not have this menu.

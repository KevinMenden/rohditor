# Demosaic

Choose how a photo gets its full colors from the sensor, for that photo alone.

A sensor pixel sees only red, green or blue. Demosaicing works out the other two colors. No method
is the best for every photo, and the differences are small: look for them in fine detail.

## How to use it

1. Open a photo and zoom to full size (<kbd>Ctrl</kbd>+<kbd>1</kbd>).
2. In the [Develop panel](develop-panel.md), find **Demosaic** under **Detail**.
3. Choose a **Method**, and look at fine patterns such as fabric, hair or leaves.

| Method | Good for |
| --- | --- |
| **App default** | Whatever is chosen in the [settings](../reference/settings.md), now and later |
| **AMaZE** | Fine detail at low ISO |
| **RCD** | Round shapes and thin lines, with fewer artifacts in noisy photos |
| **Malvar-He-Cutler** | Speed |
| **Neural (model from Settings)** | High ISO: it removes noise at the same time |
| A model by its name | The same, always with this model |

## Compare two methods or models

1. Open the **Compare** menu at the bottom right and choose a method or model under **Demosaic**.
2. In the same menu, choose a view such as **Compare split**.
3. Zoom to full size. Each side is labelled with its method and has all your edits.
4. To keep the other method, choose **Use this method** in the menu.

The other side is developed separately, so it takes a moment to appear, and longer with a
neural model.

## Tips

- **Neural** needs a [model](../reference/settings.md#neural-models). With it, **Neural denoise**
  appears under **Noise reduction**.
- If the model is not installed, Rohditor uses AMaZE, never another neural model, and says so here
  and after an export. Your choice is kept, and works again once you install the model.
- [Presets and copy/paste](presets-and-copy-paste.md) carry the method to other photos.
- Photos that are already demosaiced, such as linear DNG files, do not have this menu.

# Plugin commands

A plugin command looks at the open photo and sets sliders for you, for example the exposure that suits
its midtones.

![The commands of a plugin in the command palette](../images/plugin-commands.png)

## How to use it

1. [Install a plugin](using-plugins.md) that has commands. Its card in **Settings → Plugins** lists them.
2. Open a photo and press <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>P</kbd>.
3. Type `plugin`, choose a command and press <kbd>Enter</kbd>.

The sliders move when the command is done. Everything it changed is one step for **Undo**
(<kbd>Ctrl</kbd>+<kbd>Z</kbd>), and you can adjust the sliders afterwards as usual.

## Tips

- You can keep editing while a command runs, but it replaces your changes to the sliders it sets. The
  status bar shows its name and a button to cancel it.
- Choosing another command, or closing the photo, stops the one that is running.
- A command changes slider values only. It cannot add masks or change the crop, and it never touches
  the RAW file.
- If a command cannot do anything with a photo, a message says why and the photo stays as it is.
- To run a command on many photos at once, use the [command line](command-line.md).

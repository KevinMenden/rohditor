# Plugins on the command line

`rohditor-cli` runs the same plugins as the app, so scripted exports look like the ones you make by hand.

## How to use it

1. List the plugins and whether they are enabled: `rohditor-cli plugin list`.
2. Export photos with their saved edits, plugins included: `rohditor-cli export ~/Pictures/Trip`.
3. Develop one photo with a plugin adjustment:

```sh
rohditor-cli develop River.ARW River.jpg --plugin rohditor.bw-mixer:red=0.6,normalize=false
```

`--plugin` takes the plugin's id, then its controls. Repeat it to apply several; they run in that
order. If a plugin has more than one adjustment, name it after a slash: `some.plugin/grain`.

| Control | Value |
| --- | --- |
| Slider | A number in its range |
| Toggle | `true` or `false` |
| Choice | The name of the option, or its position counted from 0 |

To export in a [plugin's format](using-plugins.md#export-formats), name the plugin and the format, and
set its options with `--format-option`, once for each:

```sh
rohditor-cli export ~/Pictures/Trip --format rohditor.webp-export:webp --format-option smaller=false
```

To run a [plugin command](plugin-commands.md) on photos and save the result as their edits, name the
plugin and its command:

```sh
rohditor-cli command rohditor.auto-exposure/midtones ~/Pictures/Trip
```

Controls you leave out keep their defaults. A wrong name or value stops the command and lists what
is allowed.

## Tips

- `develop --recipe River.ARW.rohdit` starts from saved edits instead of the edit options.
  `--plugin` adds to them.
- `--plugins-dir FOLDER` uses the plugins in another folder, which holds one folder per plugin,
  named after its id. It works with `plugin list`, `develop`,
  `export` and `command`.
- Plugins you turned off in the app, or whose capabilities you have not accepted, do not run here
  either. See [Using plugins](using-plugins.md).
- If a plugin that saved edits need is missing, the photo is exported without it and a warning says so.

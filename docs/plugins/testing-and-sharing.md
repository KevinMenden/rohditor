# Testing, faults and sharing

## Unit tests

Plugin functions are plain Rust, so `cargo test` runs them on your computer. Build a small `Tile` or
`Photo` by hand; the plugins in [`sdk/`](../../sdk) show how. Only `log` and `read_asset` need the app.

## Try it without the app

`rohditor-cli` runs plugins on a photo directly. The release downloads do not include it, so build it
from a clone of Rohditor with `cargo build --release -p rohditor-cli`. You then find it in
`target/release`.

It takes a folder of plugins, in which each plugin's folder has the name of its `id`:

```sh
mkdir -p plugins/your-name.fade
cp rohditor-plugin.toml plugins/your-name.fade/
cp target/wasm32-wasip2/release/fade.wasm plugins/your-name.fade/plugin.wasm

rohditor-cli plugin list --plugins-dir plugins
rohditor-cli develop photo.ARW out.jpg --plugins-dir plugins --plugin your-name.fade:amount=0.8,warm=true
```

`plugin list` says why a plugin does not load. A plugin with `capabilities` runs here only after you
accepted them in the app, so install it there once. For commands and export formats, see
[Plugins on the command line](../user-guide/src/plugins/command-line.md).

To install by hand, put the folder in the app's own plugins folder and restart. **Settings → Plugins**
shows where that is; on Linux it is `~/.local/share/rohditor/plugins`.

## Messages

`log(LogLevel::Info, "…")` writes to the log of the command line, and on Linux also of the desktop app.
Set `RUST_LOG` to see it:

```sh
RUST_LOG=rohditor_plugin=debug rohditor-cli develop …
RUST_LOG=rohditor_plugin=debug rohditor-desktop
```

Use it for rare events: in each render, only the first 32 messages of each thread are
kept.

## Faults

A fault turns the plugin off until Rohditor restarts, so that it cannot break every render. Saved edits
stay. The plugin's card in Settings then says **Off until restart** and why, and the command line prints
the reason.

| Message or cause | What to do |
| --- | --- |
| `wasi:cli/environment` … has not been defined | Usually a **panic**, such as an index out of bounds or `unwrap`: Rust asks for the environment before it prints one. Repeat the case in a unit test, which shows the line. |
| `wasi:random` … has not been defined | A `HashMap` or `HashSet`, which start with random numbers. Use `BTreeMap` or `BTreeSet`. |
| Another `wasi:` … has not been defined | `std::time`, `std::fs`, `std::env` or `println!`. Plugins have no access to the system. Use `log` and `read_asset`. |
| Too slow | An adjustment has 5 s for a tile, a command 30 s, an export 60 s and more for large photos. |
| Too much memory | The limit is 256 MiB, and more for the export of a large photo. |
| Wrong length | Return `width * height * 3` numbers, without the margin. |
| `NaN` or infinite | See [What a pixel is](pixels.md#what-a-pixel-is). |
| `Err(…)` from an adjustment | An adjustment cannot refuse a photo. Return the pixels unchanged instead. |

`Err(…)` from a command or an export format is not a fault: it declines that photo, and the user sees
the text.

## Files of your own

With `capabilities = ["bundle-read"]`, `read_asset("tables/film.bin")` reads a file from the plugin's folder,
up to 16 MiB. Keep the result in a `std::sync::OnceLock` instead of reading it for every tile. The user is
asked to accept the capability when they install the plugin.

## Share it

Pack the plugin's folder, not only the files in it, as `.zip` or `.tar.gz`:

```sh
cd dist && zip -r fade-0.1.0.zip fade
```

People install the archive with **Install…**. There is no plugin store yet, so publish it where you
like, for example as a GitHub release.

For an update, raise `version`. Photos edited with another version show a warning, because they may look
different.

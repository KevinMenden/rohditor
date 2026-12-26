# Write your first plugin

A Rohditor **Plugin** adds adjustments, commands, export formats, presets or models to the app. Code
runs as a sandboxed WebAssembly component: one `plugin.wasm` works on Linux, macOS and Windows, and
the app draws the controls you declare.

This page takes you from an empty folder to a plugin you use on a photo. The rest is reference:

- [The manifest](manifest.md): every field of `rohditor-plugin.toml`.
- [Working with pixels](pixels.md): the pixel format, `margin`, and why previews and exports must match.
- [Testing, faults and sharing](testing-and-sharing.md): finding out what went wrong, and packing a plugin.
- [Compatibility and licensing](compatibility-and-licensing.md): what a new Rohditor version may
  change, and which licenses apply.
- [The contract](../../wit/README.md): the exact rules, also for languages other than Rust.

## 1. Set up

Install a current version of [Rust](https://rustup.rs), then the target that plugins are built for:

```sh
rustup target add wasm32-wasip2
```

## 2. Create the project

A plugin is a library crate and a manifest. Make a folder `fade` with these three files. (They follow
[`sdk/template`](../../sdk/template), which you can also copy.)

`Cargo.toml`:

```toml
[package]
name = "fade"
version = "0.1.0"
edition = "2024"

[lib]
crate-type = ["cdylib"]

[dependencies]
rohditor-plugin-sdk = { git = "https://github.com/KevinMenden/rohditor" }

[profile.release]
opt-level = "s"
lto = true
strip = true
panic = "abort"
```

`rohditor-plugin.toml`, the manifest. Choose an `id` that nobody else will use, for example starting
with your name:

```toml
id = "your-name.fade"
name = "Fade"
version = "0.1.0"
api_version = "0.1"

[[adjustment]]
id = "fade"
label = "Fade"
stage = "rendered"

[[adjustment.param]]
id = "amount"
label = "Amount"
kind = "slider"
min = 0.0
max = 1.0
step = 0.01
default = 0.3

[[adjustment.param]]
id = "warm"
label = "Warm shadows"
kind = "toggle"
default = false
```

`src/lib.rs`:

```rust
use rohditor_plugin_sdk::{Params, Tile, export_plugin};

/// Lifts the darkest tones, like a faded print.
fn fade(tile: &Tile, params: &Params) -> Result<Vec<f32>, String> {
    let amount = params.number("amount")?;
    let black = if params.toggle("warm")? {
        [0.06, 0.045, 0.03]
    } else {
        [0.045; 3]
    };
    Ok(tile.map_core(|rgb, _, _| {
        [0, 1, 2].map(|c| rgb[c] + amount * black[c] * (1.0 - rgb[c]))
    }))
}

export_plugin!("fade" => fade);
```

The name on the left of `=>` is the `id` of the `[[adjustment]]`, and `params` finds a control by its
`id`. `map_core` calls your function for each pixel with its color and its position in the photo.

## 3. Build it

```sh
cargo build --release --target wasm32-wasip2
```

The app wants a folder that holds the manifest and the component, named `plugin.wasm`:

```sh
mkdir -p dist/fade
cp rohditor-plugin.toml dist/fade/
cp target/wasm32-wasip2/release/fade.wasm dist/fade/plugin.wasm
```

## 4. Use it

1. In Rohditor, open **Settings → Plugins**, click **Install…** and choose `dist/fade`.
2. Click **Accept & Install**.
3. Open a photo. In the **Plugins** group of the Develop panel, click **Add adjustment** and choose
   **Fade**.

After a change, build and copy again, then click **Update…** on the plugin's card and choose the same
folder. The [command line](testing-and-sharing.md#try-it-without-the-app) is faster for many tries.

## The other kinds

One plugin can provide any mix of these. Each code kind has its own macro, used once.

| Kind | You write | Example |
| --- | --- | --- |
| Adjustment | `fn(&Tile, &Params) -> Result<Vec<f32>, String>` in `export_plugin!` | [`sdk/bw-mixer`](../../sdk/bw-mixer) |
| Command | `fn(&Photo) -> Result<Vec<Change>, String>` in `export_commands!` | [`sdk/auto-exposure`](../../sdk/auto-exposure) |
| Export format | `fn(&Image, &Metadata, &Params) -> Result<Vec<u8>, String>` in `export_formats!` | [`sdk/webp-export`](../../sdk/webp-export) |
| Preset pack | Preset files, no code | [Preset and model packs](manifest.md#preset-and-model-packs) |
| Model pack | `.dtmodel` files, no code | [Preset and model packs](manifest.md#preset-and-model-packs) |

### Commands

A command looks at one photo and returns the settings to change. The user finds it in the command
palette, and everything it changes is one undo step. Declare it with a
[`[[command]]` table](manifest.md#commands) in the manifest, with the same `id` as in the code.

```rust
use rohditor_plugin_sdk::{Change, Photo, export_commands};

/// Half a stop brighter than it is now.
fn brighten(photo: &Photo) -> Result<Vec<Change>, String> {
    let exposure = photo.setting("light.exposure").ok_or("no exposure setting")?;
    Ok(vec![Change::new("light.exposure", exposure.value + 0.5)])
}

export_commands!("brighten" => brighten);
```

- [Named parameters](../../wit/named-parameters.md) lists the settings with their ranges. Values
  outside a range are moved into it. One unknown name, or a value that is not finite, refuses the
  whole answer.
- `photo.rgb()` is a small copy of the photo with its white balance and RAW settings, but **without**
  exposure and everything after it. A command that measures the exposure can therefore return an
  absolute value, and running it twice changes nothing more. One that measures the white balance must
  start from the current value in `photo.setting(…)`, or it drifts further with every run.
- A command gets one photo at a time, also when it runs on a whole folder, so it cannot compare photos.
- Return `Err("why")` for a photo you cannot handle. The user sees the text and nothing changes.
- Commands have no controls, and cannot set masks, curves, crops or the controls of plugin adjustments.

### Export formats

An export format turns the finished image into the bytes of a file. Color space, size and sharpening
are already done, and Rohditor writes the file. Embed `image.icc_profile`, or other programs show the
colors wrong. Declare it with an [`[[export]]` table](manifest.md#export-formats). `Err("why")` declines the photo, for example when it is too large for the format. See
[Export Formats](../../wit/README.md#7-export-formats).

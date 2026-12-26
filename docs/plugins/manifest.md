# The manifest

`rohditor-plugin.toml` says what a plugin is, what it adds and which controls it shows. Rohditor reads
it when the plugin is installed and at every start. An unknown field, a wrong type or a value outside
its limits keeps the plugin from loading, and its card in **Settings → Plugins** says which field.

## The plugin

| Field | Value |
| --- | --- |
| `id` | Unique name of the plugin. Saved edits refer to it, so never change it. Also the name of its folder in the plugins folder. |
| `name` | The name people see, at most 80 bytes. |
| `version` | Your version, 1 to 32 ASCII characters without spaces. Saved edits remember it, and the app warns when the installed one differs. |
| `api_version` | The version of the plugin contract, now `"0.1"`. See [Compatibility](compatibility-and-licensing.md). |
| `capabilities` | Optional list of extra access, which the user has to accept. Only `"bundle-read"` exists. |

An `id`, here and below, has 1 to 64 lowercase letters, digits, `-`, `_` or `.`, and starts with a letter
or digit. A plugin needs at least one of the tables below. Their ids must all differ within the plugin.

## Adjustments

```toml
[[adjustment]]
id = "glow"
label = "Glow"
stage = "rendered"
margin = 32
```

| Field | Value |
| --- | --- |
| `id`, `label` | The name in code and in saved edits, and the name people see. |
| `stage` | Where in the pipeline it runs. Only `"rendered"` works: after exposure, tone and color, before texture, clarity, dehaze and effects. `"scene-linear"` and `"display"` are reserved and refused. |
| `margin` | How many pixels around a tile the code can read, 0 to 64. The default is 0. See [Looking at neighboring pixels](pixels.md#looking-at-neighboring-pixels). |

## Controls

Adjustments (`[[adjustment.param]]`) and export formats (`[[export.param]]`) can have controls. The app
draws them in the order of the manifest.

```toml
[[adjustment.param]]
id = "radius"
label = "Radius"
kind = "slider"
min = 0.0
max = 1.0
step = 0.01
default = 0.5

[[adjustment.param]]
id = "protect"
label = "Protect highlights"
kind = "toggle"
default = true

[[adjustment.param]]
id = "mode"
label = "Mode"
kind = "choice"
options = ["Soft", "Hard"]
default = 0
```

| `kind` | Fields | In code |
| --- | --- | --- |
| `slider` | `min`, `max`, `step` and `default`, all required | `params.number("radius")?` |
| `toggle` | `default`, else `false` | `params.toggle("protect")?` |
| `choice` | `options`; `default` is a position counted from 0, else 0 | `params.choice("mode")?`, a position counted from 0 |

Values always arrive inside their limits. Saved edits hold them by `id`, so keep the ids and the order
of `options` when you publish an update.

## Commands

```toml
[[command]]
id = "brighten"
label = "Half a stop brighter"
```

A command has no controls.

## Export formats

```toml
[[export]]
id = "webp"
label = "WebP (lossless)"
extensions = ["webp"]
bit_depths = [8]
```

`extensions` are lowercase and without a dot; new files get the first one. Those of RAW files and of
saved edits are refused. `bit_depths` holds `8`, `16` or both, and the first is the default.

## Preset and model packs

```toml
[[presets]]
id = "film"
path = "presets"

[[models]]
id = "upscaler"
path = "upscaler.dtmodel"
```

`path` is inside the plugin's folder, with `/` between its parts. A `[[presets]]` path is one preset
file or a folder of them: the `.json` files that Rohditor saves in the `presets` folder of its
configuration folder. It can also hold [style skills](../user-guide/src/agents/style-skills.md). A
`[[models]]` path is a `.dtmodel` package.

A plugin with only these two tables has no code, and needs neither `plugin.wasm` nor `bundle-read`.

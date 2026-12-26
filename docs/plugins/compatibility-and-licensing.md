# Compatibility and licensing

## Compatibility

`api_version` in the manifest is the version of the plugin contract your plugin was written for. It has
nothing to do with the version of Rohditor or of your plugin.

- Now there is only `0.1`.
- **Before 1.0**, a new minor version (`0.2`, `0.3`) may change existing parts of the contract. Rohditor
  runs plugins of the newest version and of the one before it. Once `0.3` exists, plugins for `0.1` have to be
  updated.
- **From 1.0 on**, plugins keep working for every `1.x`. Only `2.0` may break them.
- A plugin for a version that Rohditor does not support is not loaded, and its card says which versions
  are.

New kinds of plugins and new settings for commands are added without breaking older plugins. So look up
settings and controls by name, and ignore the ones you do not know. The whole policy is in
[the contract](../../wit/README.md#10-api-versioning-and-compatibility-policy).

The SDK is not on crates.io yet. A `git` dependency follows Rohditor's main branch, and `Cargo.lock` keeps
the commit you built with until you run `cargo update`. Commit that file.

## Licensing

- The contract (`wit/`), the SDK, the template and the example plugins are under **MIT or Apache 2.0**, as
  you choose. You may copy the template and the examples into a plugin of your own.
- The Rohditor app is under the **GPL, version 3 or later**. It has **no exception for plugins**.

Whether a plugin that runs in a GPL program has to be under the GPL as well is a legal question that this
project does not answer for you. A license that is compatible with the GPL avoids it. If you plan another
kind of license, get advice first. The reasons are in the
[decision record](../decisions/0001-plugin-architecture.md#licensing).

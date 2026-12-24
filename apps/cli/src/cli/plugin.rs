//! `plugin`: list the installed **Plugins** with their status, and find the plugins that the
//! other commands run (`--plugins-dir`).
//!
//! Plugins live in the `plugins` folder of the Rohditor data directory and their on/off state
//! in the settings of the configuration directory (see [`AppDirs`]), both shared with the
//! desktop app, where they are turned on and off.

use std::fmt::Write as _;
use std::path::PathBuf;

use anyhow::{Result, bail};
use clap::{Args, Subcommand};
use rohditor_app_dirs::AppDirs;
use rohditor_engine::plugins::{PluginRegistry, PluginStatus};
use rohditor_engine::settings;

use super::output::write_stdout;

#[derive(Debug, Subcommand)]
pub(super) enum PluginCommand {
    /// List the installed plugins, whether they are enabled, and why any cannot be loaded.
    List {
        #[command(flatten)]
        plugins: PluginsDirArgs,
    },
}

/// Where a command finds its plugins.
#[derive(Debug, Clone, Default, Args)]
pub(super) struct PluginsDirArgs {
    /// Use the plugins in this folder, which holds one folder per plugin named after its id,
    /// instead of the installed ones. The editor's settings still decide which are turned on and
    /// which capabilities are accepted.
    #[arg(long, value_name = "DIR")]
    plugins_dir: Option<PathBuf>,
}

impl PluginsDirArgs {
    /// Load the plugins of `--plugins-dir`, or the installed ones that the desktop app uses.
    pub(super) fn discover(&self) -> Result<PluginRegistry> {
        if let Some(directory) = &self.plugins_dir
            && !directory.is_dir()
        {
            bail!("--plugins-dir {} is not a folder", directory.display());
        }
        let directories = AppDirs::locate();
        let settings = settings::load(directories.config.as_deref()).settings;
        Ok(PluginRegistry::discover(
            self.plugins_dir
                .clone()
                .or_else(|| directories.plugins())
                .as_deref(),
            directories.plugin_cache().as_deref(),
            &settings,
        ))
    }
}

pub(super) fn plugin(command: &PluginCommand) -> Result<()> {
    match command {
        PluginCommand::List { plugins } => write_stdout(&list(&plugins.discover()?)),
    }
}

/// Where plugins go, then one line per plugin folder with its status.
fn list(registry: &PluginRegistry) -> String {
    let mut text = match registry.dir() {
        Some(dir) => format!("plugins folder: {}\n", dir.display()),
        None => "no data directory, so no plugins\n".to_owned(),
    };
    if registry.plugins().is_empty() {
        text.push_str("    (none installed)\n");
    }
    for plugin in registry.plugins() {
        let _ = write!(text, "  {}", plugin.id);
        if let Some(manifest) = plugin.manifest() {
            let _ = write!(text, " ({}, version {})", manifest.name, manifest.version);
        }
        let _ = writeln!(text, ": {}", describe_status(&plugin.status()));
    }
    text.pop();
    text
}

pub(super) fn describe_status(status: &PluginStatus) -> String {
    match status {
        PluginStatus::Enabled => "enabled".to_owned(),
        PluginStatus::Disabled => "disabled".to_owned(),
        PluginStatus::ConsentRequired(reason) => format!("approval required: {reason}"),
        PluginStatus::LoadError(reason) => format!("cannot load: {reason}"),
        PluginStatus::RuntimeDisabled(reason) => format!("faulted: {reason}"),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use rohditor_engine::settings::AppSettings;

    use super::*;

    #[test]
    fn lists_each_plugin_folder_with_its_status() {
        let plugins =
            std::env::temp_dir().join(format!("rohditor-cli-plugins-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&plugins));
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../crates/plugin/tests/fixtures/test-plugin");
        let installed = plugins.join("test.fixture");
        std::fs::create_dir_all(&installed).expect("create plugin folder");
        for file in ["rohditor-plugin.toml", "plugin.wasm"] {
            std::fs::copy(fixture.join(file), installed.join(file)).expect("copy fixture");
        }
        std::fs::create_dir(plugins.join("broken")).expect("create broken folder");
        let mut settings = AppSettings::default();
        settings.set_plugin_enabled("test.fixture", false);

        let text = list(&PluginRegistry::discover(Some(&plugins), None, &settings));
        std::fs::remove_dir_all(&plugins).expect("remove scratch folder");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], format!("plugins folder: {}", plugins.display()));
        assert!(lines[1].starts_with("  broken: cannot load: "), "{text}");
        assert_eq!(
            lines[2],
            "  test.fixture (Test fixture, version 0.1.0): disabled"
        );
        assert_eq!(lines.len(), 3);
    }

    #[test]
    fn says_when_none_are_installed() {
        let text = list(&PluginRegistry::discover(
            None,
            None,
            &AppSettings::default(),
        ));
        assert_eq!(
            text,
            "no data directory, so no plugins\n    (none installed)"
        );
    }
}

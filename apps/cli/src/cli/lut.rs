//! `lut`: import and list the LUTs that recipes can use, and find the one `develop --lut` names.
//!
//! LUTs live in the `luts` folder of the Rohditor configuration directory (see [`AppDirs`]),
//! shared with the desktop app.

use std::fmt::Write as _;
use std::path::PathBuf;

use anyhow::{Result, anyhow, bail};
use clap::Subcommand;
use rohditor_app_dirs::AppDirs;
use rohditor_engine::luts::{InstalledLut, LutStore};

use super::output::write_stdout;

#[derive(Debug, Subcommand)]
pub(super) enum LutCommand {
    /// List the installed LUTs.
    List,
    /// Check 3D `.cube` files and copy them into the LUT folder.
    Import {
        #[arg(value_name = "FILE.cube", required = true)]
        files: Vec<PathBuf>,
    },
}

pub(super) fn lut(command: &LutCommand) -> Result<()> {
    let mut store = installed();
    match command {
        LutCommand::List => write_stdout(&list(&store)),
        LutCommand::Import { files } => {
            for file in files {
                let lut = store.import(file).map_err(|error| anyhow!(error))?;
                write_stdout(&format!("Installed {} as {}", lut.name, lut.path.display()))?;
            }
            Ok(())
        }
    }
}

/// The LUTs of the current user.
pub(super) fn installed() -> LutStore {
    LutStore::open(AppDirs::locate().config.as_deref())
}

/// The installed LUT called `name`, ignoring case.
pub(super) fn find_by_name<'a>(store: &'a LutStore, name: &str) -> Result<&'a InstalledLut> {
    let wanted = name.to_lowercase();
    let mut matches = (store.luts().iter()).filter(|lut| lut.name.to_lowercase() == wanted);
    match (matches.next(), matches.next()) {
        (Some(lut), None) => Ok(lut),
        (Some(_), Some(_)) => bail!("more than one LUT is called \"{name}\"; rename one"),
        (None, _) => bail!("no LUT \"{name}\" is installed; see `rohditor-cli lut list`"),
    }
}

/// Where LUTs go, then one name per line, then the files that were skipped.
fn list(store: &LutStore) -> String {
    let mut text = match store.directory() {
        Some(directory) => format!("LUT folder: {}\n", directory.display()),
        None => "no configuration directory, so no LUTs\n".to_owned(),
    };
    if store.luts().is_empty() {
        text.push_str("    (none installed)\n");
    }
    for lut in store.luts() {
        let _ = writeln!(text, "  {}", lut.name);
    }
    for warning in store.warnings() {
        let _ = writeln!(text, "{warning}");
    }
    text.pop();
    text
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn imported_luts_are_listed_and_found_whatever_their_case() {
        let config = tempfile::tempdir().expect("scratch folder");
        let file = config.path().join("Warm Film.cube");
        fs::write(&file, format!("LUT_3D_SIZE 2\n{}", "0 0 0\n".repeat(8))).expect("fixture");
        let mut store = LutStore::open(Some(config.path()));
        store.import(&file).expect("import");

        let text = list(&store);
        assert!(text.ends_with("\n  Warm Film"), "{text}");
        let found = find_by_name(&store, "warm film").expect("installed");
        assert_eq!(found.name, "Warm Film");
        let error = find_by_name(&store, "Warm").expect_err("not a full name");
        assert!(error.to_string().contains("lut list"), "{error}");
    }
}

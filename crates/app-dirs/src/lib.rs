//! Where the apps keep their files: configuration, data and cache directories.
//!
//! The desktop app and the CLI share the neural model in the data directory, so both
//! ask this crate instead of building paths themselves. The locations follow each
//! platform's convention (via the `directories` crate); on Linux they are the XDG
//! ones: `$XDG_CONFIG_HOME/rohditor`, `$XDG_DATA_HOME/rohditor` and
//! `$XDG_CACHE_HOME/rohditor`, falling back to `~/.config`, `~/.local/share` and
//! `~/.cache`; other platforms follow the `directories` crate's layout (on Windows,
//! for example, `config`, `data` and `cache` subfolders of `rohditor`). The lower crates
//! never look these up; an app passes the directories in.

use std::path::PathBuf;

use directories::ProjectDirs;

/// The application directory name below each platform base directory.
const APPLICATION: &str = "rohditor";

/// The directories of the current user. A directory is `None` when the platform
/// cannot say where the user's home is; callers then run without that storage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppDirs {
    /// Settings, sessions, presets and camera profiles.
    pub config: Option<PathBuf>,
    /// Installed neural models and plugins, the search index and publish records.
    pub data: Option<PathBuf>,
    /// Regenerable files such as thumbnails and compiled plugins.
    pub cache: Option<PathBuf>,
    /// Per-user runtime directory for ephemeral sockets; falls back to `cache` on platforms
    /// without a separate runtime directory.
    pub runtime: Option<PathBuf>,
}

impl AppDirs {
    /// The directories of the current user.
    #[must_use]
    pub fn locate() -> Self {
        let Some(directories) = ProjectDirs::from("", "", APPLICATION) else {
            return Self {
                config: None,
                data: None,
                cache: None,
                runtime: None,
            };
        };
        let runtime = directories
            .runtime_dir()
            .map(std::path::Path::to_path_buf)
            .or_else(|| Some(directories.cache_dir().to_path_buf()));
        Self {
            config: Some(directories.config_dir().to_path_buf()),
            data: Some(directories.data_dir().to_path_buf()),
            cache: Some(directories.cache_dir().to_path_buf()),
            runtime,
        }
    }

    /// Where thumbnails are cached: `thumbnails` inside the cache directory.
    #[must_use]
    pub fn thumbnail_cache(&self) -> Option<PathBuf> {
        self.cache.as_ref().map(|cache| cache.join("thumbnails"))
    }

    /// Where photos' noise estimates are kept: `noise` inside the cache directory.
    #[must_use]
    pub fn noise_cache(&self) -> Option<PathBuf> {
        self.cache.as_ref().map(|cache| cache.join("noise"))
    }

    /// Where photos' fitted camera looks are kept: `camera-looks` inside the cache directory.
    #[must_use]
    pub fn camera_look_cache(&self) -> Option<PathBuf> {
        self.cache.as_ref().map(|cache| cache.join("camera-looks"))
    }

    /// Where plugins are installed, one folder each: `plugins` inside the data directory.
    #[must_use]
    pub fn plugins(&self) -> Option<PathBuf> {
        self.data.as_ref().map(|data| data.join("plugins"))
    }

    /// Where compiled plugins are cached: `plugins` inside the cache directory.
    #[must_use]
    pub fn plugin_cache(&self) -> Option<PathBuf> {
        self.cache.as_ref().map(|cache| cache.join("plugins"))
    }

    /// Where the catalog search index database lives: `catalog.sqlite` inside the data directory.
    #[must_use]
    pub fn catalog_index(&self) -> Option<PathBuf> {
        self.data.as_ref().map(|data| data.join("catalog.sqlite"))
    }

    /// Where it is recorded what each published album has at its destination: `publish` inside the
    /// data directory.
    #[must_use]
    pub fn publish_records(&self) -> Option<PathBuf> {
        self.data.as_ref().map(|data| data.join("publish"))
    }

    /// The local socket (Unix domain socket or Windows named pipe) where a running desktop
    /// instance listens for MCP clients.
    #[must_use]
    pub fn mcp_socket(&self) -> Option<PathBuf> {
        #[cfg(unix)]
        {
            self.runtime.as_ref().map(|dir| dir.join("mcp.sock"))
        }
        #[cfg(windows)]
        {
            self.runtime.as_ref().map(|dir| {
                // FNV-1a 64-bit hash of the per-user runtime path so named pipes stay scoped per user.
                let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
                for byte in dir.to_string_lossy().as_bytes() {
                    hash ^= u64::from(*byte);
                    hash = hash.wrapping_mul(0x0100_0000_01b3);
                }
                PathBuf::from(format!(r"\\.\pipe\rohditor-mcp-{hash:016x}"))
            })
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::path::Path;
    use std::process::Command;

    use super::*;

    /// Set in the child process of [`linux_locations_follow_xdg`].
    const CHILD_MARKER: &str = "ROHDITOR_APP_DIRS_TEST_CHILD";
    /// Printed by the child once its assertions have passed.
    const CHILD_CHECKED: &str = "app-dirs child checked";

    /// The environment is process-wide and unsafe to change, so run the check in a
    /// child process started with the variables set.
    #[test]
    fn linux_locations_follow_xdg() {
        let run = |variables: &[(&str, &str)], removed: &[&str]| {
            let mut command = Command::new(std::env::current_exe().expect("test binary"));
            command
                .args(["--exact", "tests::xdg_child", "--ignored", "--nocapture"])
                .env(CHILD_MARKER, "1");
            for name in removed {
                command.env_remove(name);
            }
            for (name, value) in variables {
                command.env(name, value);
            }
            let output = command.output().expect("child test starts");
            let stdout = String::from_utf8_lossy(&output.stdout);
            // A renamed child test would match nothing and exit 0, so look for its line.
            assert!(
                output.status.success() && stdout.contains(CHILD_CHECKED),
                "{stdout}"
            );
        };
        run(
            &[
                ("XDG_CONFIG_HOME", "/xdg/config"),
                ("XDG_DATA_HOME", "/xdg/data"),
                ("XDG_CACHE_HOME", "/xdg/cache"),
                ("XDG_RUNTIME_DIR", "/xdg/runtime"),
                ("HOME", "/home/me"),
            ],
            &[],
        );
        // Without the XDG variables the home directory decides, and runtime falls back to cache.
        run(
            &[("HOME", "/home/me"), ("CHILD_FALLBACK", "1")],
            &[
                "XDG_CONFIG_HOME",
                "XDG_DATA_HOME",
                "XDG_CACHE_HOME",
                "XDG_RUNTIME_DIR",
            ],
        );
    }

    /// Asserts the locations for the environment [`linux_locations_follow_xdg`] set.
    #[test]
    #[ignore = "runs in a child process of linux_locations_follow_xdg"]
    fn xdg_child() {
        if std::env::var_os(CHILD_MARKER).is_none() {
            return;
        }
        let directories = AppDirs::locate();
        let expected = if std::env::var_os("CHILD_FALLBACK").is_some() {
            [
                "/home/me/.config",
                "/home/me/.local/share",
                "/home/me/.cache",
                "/home/me/.cache",
            ]
        } else {
            ["/xdg/config", "/xdg/data", "/xdg/cache", "/xdg/runtime"]
        };
        let join = |base: &str| Path::new(base).join("rohditor");
        assert_eq!(directories.config, Some(join(expected[0])));
        assert_eq!(directories.data, Some(join(expected[1])));
        assert_eq!(directories.cache, Some(join(expected[2])));
        assert_eq!(directories.runtime, Some(join(expected[3])));
        assert_eq!(
            directories.thumbnail_cache(),
            Some(join(expected[2]).join("thumbnails"))
        );
        assert_eq!(
            directories.noise_cache(),
            Some(join(expected[2]).join("noise"))
        );
        assert_eq!(
            directories.camera_look_cache(),
            Some(join(expected[2]).join("camera-looks"))
        );
        assert_eq!(
            directories.catalog_index(),
            Some(join(expected[1]).join("catalog.sqlite"))
        );
        assert_eq!(
            directories.publish_records(),
            Some(join(expected[1]).join("publish"))
        );
        assert_eq!(
            directories.mcp_socket(),
            Some(join(expected[3]).join("mcp.sock"))
        );
        println!("{CHILD_CHECKED}");
    }
}

//! The popup's settings: the command line over the config file over the
//! built-in defaults.
//!
//! A setting is a leaf of the config file: `report-dir`, `monitors`, each
//! Type-C port or USB socket under `sides`, `blur` and `opacity`. A setting
//! the command line gives replaces the file's; one it doesn't give comes
//! from the file, else from the default. So `--side port1=left` replaces
//! only port1's side, while `--monitor` replaces the whole `monitors` list:
//! a list has no keys to merge by, and adding to it would leave the command
//! line no way to narrow it. A USB socket has two names, known only from a
//! reading, so the sides of both layers are kept (`placement::SideChoices`)
//! and the command line's wins by either name (`placement::resolve_sides`).

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use clap::Parser;
use serde::Deserialize;

use crate::model::backdrop::FillOpacity;
use crate::model::observation::ReceptacleName;
use crate::model::placement::{Monitors, Side, SideChoices};

/// Where the config file sits under the user's config directory
/// (`$XDG_CONFIG_HOME`, else `~/.config`: XDG Base Directory Specification
/// 0.8, as `dirs::config_dir` reads it).
const CONFIG_FILE: &str = "cablegram/config.toml";

// The command line. A plain comment: clap would print a doc comment here
// at the top of `--help`.
#[derive(Parser, Debug)]
pub struct Args {
    /// Read settings from this file instead of
    /// $XDG_CONFIG_HOME/cablegram/config.toml. Unlike the default file, it
    /// must exist.
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,
    /// Screen edge for the cards of a Type-C port or USB socket, by its
    /// sysfs name, e.g. `--side port1=left` or `--side usb3-port6=right`.
    /// Overrides the firmware's physical_location.
    #[arg(long = "side", value_parser = parse_side)]
    sides: Vec<(ReceptacleName, Side)>,
    /// Where cablegram-powerd writes its reports [default: /run/cablegram].
    #[arg(long)]
    report_dir: Option<PathBuf>,
    /// Read hardware state from this tree instead of /sys (for tests).
    #[arg(long, default_value = "/sys", hide = true)]
    sysfs_root: PathBuf,
    /// Blur what is behind the cards. Needs a compositor with the
    /// ext-background-effect protocol; without it, cablegram says why and
    /// draws plain cards.
    #[arg(long)]
    blur: bool,
    /// How opaque the cards' fill is, from 0 (clear) to 1 (opaque), with or
    /// without blur [default: 0.86, or 0.8 over a blur].
    #[arg(long)]
    opacity: Option<FillOpacity>,
    /// Show the cards only on this monitor, by connector name (e.g. eDP-1;
    /// repeat for more). Without it, every monitor shows them.
    #[arg(long = "monitor", value_name = "CONNECTOR")]
    monitors: Vec<String>,
}

fn parse_side(arg: &str) -> Result<(ReceptacleName, Side), String> {
    let (name, side) = arg
        .split_once('=')
        .ok_or("expected NAME=left or NAME=right, NAME a Type-C port or USB socket")?;
    Ok((ReceptacleName(name.to_string()), side.parse()?))
}

/// The config file's settings; an empty or absent field is one it doesn't
/// give.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct FileSettings {
    #[serde(default)]
    sides: BTreeMap<ReceptacleName, Side>,
    #[serde(default)]
    monitors: Vec<String>,
    #[serde(default)]
    blur: bool,
    opacity: Option<FillOpacity>,
    report_dir: Option<PathBuf>,
}

/// The settings the popup runs with.
#[derive(Debug, PartialEq)]
pub struct Settings {
    /// The user's side for each Type-C port or USB socket named; the rest
    /// take the firmware's, else `placement::DEFAULT_SIDE`
    /// (`placement::resolve_sides`).
    pub sides: SideChoices,
    pub monitors: Monitors,
    pub blur: bool,
    /// The cards' fill; `None`: the backdrop's default (`Backdrop::fill`),
    /// known once the blur check has run.
    pub opacity: Option<FillOpacity>,
    pub report_dir: PathBuf,
    pub sysfs_root: PathBuf,
}

/// The config file to read.
#[derive(Debug, PartialEq)]
pub enum ConfigFile {
    /// Given with `--config`: it must exist.
    Named(PathBuf),
    /// The default location: a missing file gives no settings.
    Default(PathBuf),
}

impl ConfigFile {
    pub fn path(&self) -> &Path {
        match self {
            ConfigFile::Named(path) | ConfigFile::Default(path) => path,
        }
    }
}

/// Why the settings can't be read.
#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    /// Neither `--config` nor a config directory to look in.
    #[error(
        "no config directory: no XDG_CONFIG_HOME, HOME or home in the user database; pass --config"
    )]
    NoConfigDir,
    #[error("cannot read {}: {error}", path.display())]
    Read { path: PathBuf, error: io::Error },
    /// toml's message names the line, shows it, and says what is wrong
    /// with its key or value.
    #[error("{}: {error}", path.display())]
    Parse {
        path: PathBuf,
        error: toml::de::Error,
    },
}

impl Args {
    /// The config file: `--config`, else `config.toml` under `config_dir`
    /// (`dirs::config_dir`).
    pub fn config_file(&self, config_dir: Option<PathBuf>) -> Result<ConfigFile, SettingsError> {
        match (&self.config, config_dir) {
            (Some(path), _) => Ok(ConfigFile::Named(path.clone())),
            (None, Some(dir)) => Ok(ConfigFile::Default(dir.join(CONFIG_FILE))),
            (None, None) => Err(SettingsError::NoConfigDir),
        }
    }
}

/// The settings `file` gives, from `contents`, the result of reading it.
pub fn parse_config(
    file: &ConfigFile,
    contents: io::Result<String>,
) -> Result<FileSettings, SettingsError> {
    let path = file.path().to_path_buf();
    match (contents, file) {
        (Ok(text), _) => {
            toml::from_str(&text).map_err(|error| SettingsError::Parse { path, error })
        }
        (Err(error), ConfigFile::Default(_)) if error.kind() == io::ErrorKind::NotFound => {
            Ok(FileSettings::default())
        }
        (Err(error), _) => Err(SettingsError::Read { path, error }),
    }
}

/// The settings to run with: `args` over `file` over the defaults. The
/// defaults of the file's settings live here and nowhere else, except the
/// opacity's, which depends on the backdrop (`Backdrop::fill`);
/// `--sysfs-root`, which only the command line has, keeps its clap default.
pub fn resolve(args: Args, file: FileSettings) -> Settings {
    let sides = SideChoices {
        command_line: args.sides.into_iter().collect(),
        config_file: file.sides,
    };
    let monitors = match args.monitors.is_empty() {
        true => file.monitors,
        false => args.monitors,
    };
    Settings {
        sides,
        monitors: match monitors.is_empty() {
            true => Monitors::All,
            false => Monitors::Named(monitors.into_iter().collect()),
        },
        blur: args.blur || file.blur,
        opacity: args.opacity.or(file.opacity),
        report_dir: args
            .report_dir
            .or(file.report_dir)
            .unwrap_or_else(|| cablegram_report::REPORT_DIR.into()),
        sysfs_root: args.sysfs_root,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use clap::CommandFactory;

    use super::*;

    #[test]
    fn the_help_states_the_defaults() {
        // The flags have no clap defaults (with the derive API, a clap
        // default can't be told from a typed value, so it would hide the
        // file's settings); their help states the defaults in words.
        let help = Args::command().render_long_help().to_string();
        assert!(help.starts_with("Usage: "), "{help}");
        for default in [
            cablegram_report::REPORT_DIR.to_string(),
            format!(
                "{}, or {} over a blur",
                FillOpacity::PLAIN,
                FillOpacity::BLURRED
            ),
        ] {
            assert!(help.contains(&format!("[default: {default}]")), "{help}");
        }
    }

    fn args(argv: &[&str]) -> Args {
        Args::try_parse_from(["cablegram"].iter().chain(argv)).unwrap()
    }

    fn default_file() -> ConfigFile {
        ConfigFile::Default(PathBuf::from("/home/user/.config/cablegram/config.toml"))
    }

    /// The settings from `argv` and a default config file holding `toml`.
    fn settings(argv: &[&str], toml: &str) -> Settings {
        resolve(
            args(argv),
            parse_config(&default_file(), Ok(toml.into())).unwrap(),
        )
    }

    fn opacity(value: f32) -> FillOpacity {
        FillOpacity::try_from(value).unwrap()
    }

    fn port(name: &str) -> ReceptacleName {
        ReceptacleName(name.into())
    }

    fn parse_error(toml: &str) -> String {
        parse_config(&default_file(), Ok(toml.into()))
            .unwrap_err()
            .to_string()
    }

    const FULL_FILE: &str = r#"
        report-dir = "/run/elsewhere"
        monitors = ["DP-1", "DP-2"]

        blur = true
        opacity = 0.6

        [sides]
        port0 = "left"
        port1 = "right"
    "#;

    #[test]
    fn without_flags_or_file_the_defaults_apply() {
        assert_eq!(
            settings(&[], ""),
            Settings {
                sides: SideChoices::default(),
                monitors: Monitors::All,
                blur: false,
                opacity: None,
                report_dir: PathBuf::from("/run/cablegram"),
                sysfs_root: PathBuf::from("/sys"),
            }
        );
    }

    #[test]
    fn the_file_gives_every_setting() {
        assert_eq!(
            settings(&[], FULL_FILE),
            Settings {
                sides: SideChoices {
                    command_line: BTreeMap::new(),
                    config_file: BTreeMap::from([
                        (port("port0"), Side::Left),
                        (port("port1"), Side::Right),
                    ]),
                },
                monitors: Monitors::Named(BTreeSet::from(["DP-1".into(), "DP-2".into()])),
                blur: true,
                opacity: Some(opacity(0.6)),
                report_dir: PathBuf::from("/run/elsewhere"),
                sysfs_root: PathBuf::from("/sys"),
            }
        );
    }

    #[test]
    fn the_home_manager_config_file_parses() {
        assert_eq!(
            settings(&[], include_str!("../tests/home-manager-config.toml")),
            Settings {
                sides: SideChoices {
                    command_line: BTreeMap::new(),
                    config_file: BTreeMap::from([
                        (port("port0"), Side::Right),
                        (port("port1"), Side::Left),
                    ]),
                },
                monitors: Monitors::Named(BTreeSet::from(["eDP-1".into()])),
                blur: true,
                opacity: Some(opacity(0.65)),
                report_dir: PathBuf::from("/run/cablegram"),
                sysfs_root: PathBuf::from("/sys"),
            }
        );
    }

    #[test]
    fn flags_replace_the_settings_they_name() {
        let resolved = settings(
            &[
                "--side",
                "port1=left",
                "--monitor",
                "eDP-1",
                "--report-dir",
                "/tmp/reports",
                "--opacity",
                "0.9",
            ],
            FULL_FILE,
        );
        // Both layers' sides are kept for `placement::resolve_sides`.
        assert_eq!(
            resolved.sides.command_line,
            BTreeMap::from([(port("port1"), Side::Left)])
        );
        assert_eq!(resolved.sides.config_file.len(), 2);
        // The list is replaced, not added to.
        assert_eq!(
            resolved.monitors,
            Monitors::Named(BTreeSet::from(["eDP-1".into()]))
        );
        assert_eq!(resolved.report_dir, PathBuf::from("/tmp/reports"));
        assert_eq!(resolved.opacity, Some(opacity(0.9)));
        // Not given on the command line: the file's.
        assert!(resolved.blur);
    }

    #[test]
    fn blur_and_opacity_are_separate_settings() {
        // An opacity applies with or without blur, and doesn't turn it on.
        let resolved = settings(&["--opacity", "0.3"], "");
        assert_eq!(
            (resolved.blur, resolved.opacity),
            (false, Some(opacity(0.3)))
        );
        let resolved = settings(&["--blur"], "");
        assert_eq!((resolved.blur, resolved.opacity), (true, None));
        let resolved = settings(&["--opacity", "0.3"], "blur = true\nopacity = 0.6");
        assert_eq!(
            (resolved.blur, resolved.opacity),
            (true, Some(opacity(0.3)))
        );
    }

    #[test]
    fn unknown_keys_are_errors_naming_the_file_and_key() {
        let message = parse_error("monitor = [\"DP-1\"]");
        assert!(
            message.starts_with("/home/user/.config/cablegram/config.toml: "),
            "{message}"
        );
        assert!(message.contains("unknown field `monitor`"), "{message}");
    }

    #[test]
    fn invalid_values_are_errors_naming_the_key() {
        let message = parse_error("opacity = 1.5");
        assert!(message.contains("opacity = 1.5"), "{message}");
        assert!(message.contains("1.5 is outside 0 to 1"), "{message}");
        let message = parse_error("[sides]\nport0 = \"top\"");
        assert!(message.contains("port0 = \"top\""), "{message}");
        assert!(message.contains("side must be left or right"), "{message}");
        let message = parse_error("blur = \"yes\"");
        assert!(message.contains("blur = \"yes\""), "{message}");
        assert!(message.contains("expected a boolean"), "{message}");
    }

    #[test]
    fn a_missing_default_file_gives_no_settings() {
        let missing = Err(io::Error::from(io::ErrorKind::NotFound));
        let file_settings = parse_config(&default_file(), missing).unwrap();
        assert_eq!(resolve(args(&[]), file_settings), settings(&[], ""));
    }

    #[test]
    fn a_missing_named_file_is_an_error() {
        let named = ConfigFile::Named(PathBuf::from("/etc/cablegram.toml"));
        let missing = Err(io::Error::from(io::ErrorKind::NotFound));
        let message = parse_config(&named, missing).unwrap_err().to_string();
        assert!(
            message.starts_with("cannot read /etc/cablegram.toml: "),
            "{message}"
        );
    }

    #[test]
    fn an_unreadable_default_file_is_an_error() {
        let denied = Err(io::Error::from(io::ErrorKind::PermissionDenied));
        assert!(parse_config(&default_file(), denied).is_err());
    }

    #[test]
    fn the_config_file_is_the_named_one_else_under_the_config_dir() {
        let config_dir = Some(PathBuf::from("/home/user/.config"));
        assert_eq!(
            args(&["--config", "/etc/cablegram.toml"])
                .config_file(config_dir.clone())
                .unwrap(),
            ConfigFile::Named(PathBuf::from("/etc/cablegram.toml"))
        );
        assert_eq!(args(&[]).config_file(config_dir).unwrap(), default_file());
        assert!(matches!(
            args(&[]).config_file(None),
            Err(SettingsError::NoConfigDir)
        ));
    }
}

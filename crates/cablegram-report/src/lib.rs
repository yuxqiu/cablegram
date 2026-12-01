//! The report file contract between `cablegram-powerd` and `cablegram`:
//! what a report holds, where it lives, and how it is written.
//!
//! The `ucsi` types inside `PortPower` serialise as they are, so their
//! names are part of the file format too: `PowerRole`, `NonPdMode`,
//! `PdContract` (stored as its `rdo` and `source_pdos`), `SourcePdos` (a
//! list of `Pdo`s) and `Pdo`. Both binaries ship from this workspace, so the format
//! has no version.

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use ucsi::{NonPdMode, PdContract, PowerRole};

/// Default directory for the reports, one `<port>.json` per Type-C port.
/// The NixOS module creates it as the service's `RuntimeDirectory`
/// (`nix/nixos-module.nix`).
pub const REPORT_DIR: &str = "/run/cablegram";

/// A `/sys/class/typec` port name, e.g. `port1`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(transparent)]
pub struct PortName(pub String);

impl fmt::Display for PortName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Where the report for `port` lives.
pub fn report_path(dir: &Path, port: &PortName) -> PathBuf {
    dir.join(format!("{port}.json"))
}

/// The port a report file belongs to, from its name; `None` for anything
/// that isn't a finished report, such as the temporary file `write_report`
/// renames into place.
pub fn report_port(path: &Path) -> Option<PortName> {
    if path.extension()? != "json" {
        return None;
    }
    Some(PortName(path.file_stem()?.to_string_lossy().into_owned()))
}

/// Writes a port's report so readers never see half a file: a temporary
/// sibling first, then a rename over the report.
///
/// The temporary name carries the process id, so a `--once` run beside the
/// service never renames the other's file. It is created with `create_new`,
/// which refuses any existing entry, a planted symlink included, and
/// `rename` replaces the report's directory entry without following a link
/// there: the helper (root) never writes through a symlink planted at the
/// report or temporary name. `dir` itself is trusted; it must not be
/// writable by others.
pub fn write_report(dir: &Path, port: &PortName, power: &PortPower) -> io::Result<()> {
    let tmp = dir.join(format!("{port}.json.{}.tmp", std::process::id()));
    // Left behind by an earlier process with the same id that died between
    // writing and renaming. Removing a symlink removes the link itself.
    match fs::remove_file(&tmp) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
    file.write_all(&serde_json::to_vec_pretty(power)?)?;
    fs::rename(tmp, report_path(dir, port))
}

/// The contents of a report file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PortPower {
    Disconnected,
    /// Connected without a USB-PD contract (default USB power, BC 1.2 or
    /// Type-C current).
    NoPowerDelivery {
        role: PowerRole,
        mode: NonPdMode,
    },
    /// A USB-PD contract. Its PDOs are the profiles of whichever side
    /// supplies the power: the partner when `role` is `sink`, this machine
    /// when it is `source`.
    Contract {
        role: PowerRole,
        contract: PdContract,
    },
    Error {
        message: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_files_are_named_after_their_port() {
        let port = PortName("port1".into());
        let path = report_path(Path::new("/run/cablegram"), &port);
        assert_eq!(path, Path::new("/run/cablegram/port1.json"));
        assert_eq!(report_port(&path), Some(port));
        assert_eq!(
            report_port(Path::new("/run/cablegram/port1.json.1234.tmp")),
            None
        );
    }

    #[test]
    fn report_with_pdos_out_of_source_order_is_refused() {
        let json = r#"{"state":"contract","role":"sink","contract":{"rdo":268635436,
            "source_pdos":[{"type":"fixed","voltage_mv":20000,"max_current_ma":3000}]}}"#;
        let error = serde_json::from_str::<PortPower>(json).unwrap_err();
        assert!(error.to_string().contains("5 V"), "{error}");
    }

    #[test]
    fn report_whose_rdo_selects_a_missing_pdo_is_refused() {
        // Object position 2 of a list with one PDO.
        let json = r#"{"state":"contract","role":"sink","contract":{"rdo":537332162,
            "source_pdos":[{"type":"fixed","voltage_mv":5000,"max_current_ma":3000}]}}"#;
        let error = serde_json::from_str::<PortPower>(json).unwrap_err();
        assert!(error.to_string().contains("PDO 2"), "{error}");
    }

    #[test]
    fn writing_a_report_never_follows_a_planted_link() {
        let scratch = tempfile::tempdir().unwrap();
        let dir = scratch.path();
        let victim = dir.join("victim");
        fs::write(&victim, "precious").unwrap();
        let port = PortName("port0".into());
        let tmp = dir.join(format!("port0.json.{}.tmp", std::process::id()));
        std::os::unix::fs::symlink(&victim, &tmp).unwrap();

        write_report(dir, &port, &PortPower::Disconnected).unwrap();

        assert_eq!(fs::read_to_string(&victim).unwrap(), "precious");
        let written = fs::read_to_string(report_path(dir, &port)).unwrap();
        assert_eq!(
            serde_json::from_str::<PortPower>(&written).unwrap(),
            PortPower::Disconnected
        );
        assert!(!tmp.exists() && tmp.symlink_metadata().is_err());
    }

    #[test]
    fn report_json_shape() {
        assert_eq!(
            serde_json::to_string(&PortPower::Disconnected).unwrap(),
            r#"{"state":"disconnected"}"#
        );
        let no_pd = PortPower::NoPowerDelivery {
            role: PowerRole::Source,
            mode: NonPdMode::TypeC1_5A,
        };
        let json = serde_json::to_string(&no_pd).unwrap();
        assert_eq!(serde_json::from_str::<PortPower>(&json).unwrap(), no_pd);
    }
}

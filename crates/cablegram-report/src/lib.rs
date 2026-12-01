//! The report file contract between `cablegram-powerd` and `cablegram`:
//! what a report holds, where it lives, and how it is written.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use ucsi::{Contract, NonPdMode, Pdo, PowerRole};

/// Default directory for the reports, one `<port>.json` per Type-C port.
/// The NixOS module creates it as the service's `RuntimeDirectory`
/// (`nix/nixos-module.nix`).
pub const REPORT_DIR: &str = "/run/cablegram";

/// A `/sys/class/typec` port name, e.g. `port1`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PortName(pub String);

/// Where the report for `port` lives.
pub fn report_path(dir: &Path, port: &PortName) -> PathBuf {
    dir.join(format!("{}.json", port.0))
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

/// Writes a port's report so readers never see half a file: a sibling
/// first, then a rename over the report.
pub fn write_report(dir: &Path, port: &PortName, power: &PortPower) -> io::Result<()> {
    let path = report_path(dir, port);
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_vec_pretty(power)?)?;
    fs::rename(tmp, path)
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
    /// A USB-PD contract. `source_pdos` are the profiles of whichever side
    /// supplies the power: the partner when `role` is `sink`, this machine
    /// when it is `source`.
    Contract {
        role: PowerRole,
        contract: Contract,
        source_pdos: Vec<Pdo>,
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
            report_port(Path::new("/run/cablegram/port1.json.tmp")),
            None
        );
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

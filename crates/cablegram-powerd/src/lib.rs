//! The power report `cablegram-powerd` publishes for each Type-C port, the rules
//! both it and `cablegram` share about ports and report files, and the
//! logic that builds a report from UCSI answers. The UCSI transport is
//! passed in, so this logic runs without root or hardware in tests.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use ucsi::{
    Command, Connector, ConnectorStatus, Contract, NonPdMode, Pdo, PdoPage, PowerRole, Response,
    Supply,
};

/// Default directory for the reports, one `<port>.json` per Type-C port.
/// The NixOS module creates it as the service's `RuntimeDirectory`
/// (`nix/nixos-module.nix`).
pub const REPORT_DIR: &str = "/run/cablegram";

/// A `/sys/class/typec` port name, e.g. `port1`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PortName(pub String);

/// Whether something is plugged into a port. A Type-C partner is the
/// device at the other end; a cable alone, without one, isn't a plug.
pub fn is_plugged(port: &usbeehive::TypeCPort) -> bool {
    port.partner.is_some()
}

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

/// What sysfs says about a port, to check the firmware's answer against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SysfsPort {
    Unplugged,
    Plugged(PowerRole),
}

/// Asks the firmware about one connector.
///
/// The firmware's connected bit and power role must agree with sysfs. If
/// they don't, the port was mapped to the wrong connector, and the result
/// is an error instead of another port's charger.
pub fn read_port_power<E: std::fmt::Display>(
    connector: Connector,
    sysfs: SysfsPort,
    mut query: impl FnMut(Command) -> Result<Response, E>,
) -> Result<PortPower, String> {
    let mut run = |cmd: Command| query(cmd).map_err(|e| format!("{cmd:?}: {e}"));

    let status = run(Command::ConnectorStatus { connector })?.connector_status();
    let (role, supply) = match (status, sysfs) {
        (ConnectorStatus::Disconnected, SysfsPort::Unplugged) => {
            return Ok(PortPower::Disconnected);
        }
        (ConnectorStatus::Connected { role, supply }, SysfsPort::Plugged(sysfs_role))
            if role == sysfs_role =>
        {
            (role, supply)
        }
        (other, _) => {
            return Err(format!(
                "UCSI connector {} reports {other:?} but sysfs reports {sysfs:?}: either the port \
                 is mapped to the wrong connector, or it changed while being read",
                connector.number()
            ));
        }
    };
    let rdo = match supply {
        Supply::NoPowerDelivery(mode) => return Ok(PortPower::NoPowerDelivery { role, mode }),
        Supply::PowerDelivery { rdo } => rdo,
    };

    let owner = role.source_pdo_owner();
    let mut raw_pdos = Vec::new();
    let mut page = Some(PdoPage::First);
    while let Some(current) = page {
        let received = run(Command::SourcePdos {
            connector,
            owner,
            page: current,
        })?
        .pdos();
        page = current.next(received.len());
        raw_pdos.extend(received);
    }

    let contract = ucsi::contract(&raw_pdos, rdo).map_err(|e| e.to_string())?;
    Ok(PortPower::Contract {
        role,
        contract,
        source_pdos: raw_pdos.into_iter().map(Pdo::decode).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ucsi::PdoOwner;

    // Captured on the test laptop (docs/hardware-findings.md).
    const STATUS_PD_SINK: &str = "0x0000000000000001438709c2402b0000";
    const PDOS_1_TO_4: &str = "0x000641c20004b12c0002d12c2f81912c";
    const PDOS_5_TO_7: &str = "0x00000000000000000000000000000000";
    const STATUS_DISCONNECTED: &str = "0x00000000000000000000000000000000";

    /// A fake firmware that answers from a fixed table and records the
    /// commands it was sent.
    fn firmware<'a>(
        sent: &'a mut Vec<Command>,
        answers: &'a [(Command, &'a str)],
    ) -> impl FnMut(Command) -> Result<Response, String> + 'a {
        move |cmd| {
            sent.push(cmd);
            let (_, text) = answers
                .iter()
                .find(|(c, _)| *c == cmd)
                .ok_or_else(|| format!("no answer for {cmd:?}"))?;
            Ok(Response::parse(text).unwrap())
        }
    }

    fn connector() -> Connector {
        Connector::new(2).unwrap()
    }

    fn status() -> Command {
        Command::ConnectorStatus {
            connector: connector(),
        }
    }

    fn pdos(owner: PdoOwner, page: PdoPage) -> Command {
        Command::SourcePdos {
            connector: connector(),
            owner,
            page,
        }
    }

    #[test]
    fn captured_answers_give_a_90_watt_report() {
        let partner = PdoOwner::Partner;
        let answers = [
            (status(), STATUS_PD_SINK),
            (pdos(partner, PdoPage::First), PDOS_1_TO_4),
            (pdos(partner, PdoPage::Second), PDOS_5_TO_7),
        ];
        let mut sent = Vec::new();
        let power = read_port_power(
            connector(),
            SysfsPort::Plugged(PowerRole::Sink),
            firmware(&mut sent, &answers),
        )
        .unwrap();
        let PortPower::Contract {
            role,
            contract,
            source_pdos,
        } = power
        else {
            panic!("expected a contract, got {power:?}");
        };
        assert_eq!(role, PowerRole::Sink);
        assert_eq!(contract.power_mw(), 90_000);
        assert_eq!(contract.object_position, 4);
        assert_eq!(source_pdos.len(), 4);
        assert_eq!(
            sent,
            vec![
                status(),
                pdos(partner, PdoPage::First),
                pdos(partner, PdoPage::Second)
            ]
        );
    }

    #[test]
    fn as_source_the_contract_points_into_local_pdos() {
        // PD mode, connected, PWR_DIR (bit 20) set, RDO for PDO 1 at 1.5 A:
        // what a phone charging from the laptop would report.
        let rdo: u32 = (1 << 28) | (150 << 10) | 150;
        let first_word: u32 = (3 << 16) | (1 << 19) | (1 << 20);
        let status_text = format!(
            "0x{:016x}{:016x}",
            0,
            (u64::from(rdo) << 32) | u64::from(first_word)
        );
        let local_5v_3a = "0x0000000000000000000000002f81912c";
        let answers = [
            (status(), status_text.as_str()),
            (pdos(PdoOwner::Local, PdoPage::First), local_5v_3a),
        ];
        let mut sent = Vec::new();
        let sysfs = SysfsPort::Plugged(PowerRole::Source);
        let power = read_port_power(connector(), sysfs, firmware(&mut sent, &answers)).unwrap();
        let PortPower::Contract { role, contract, .. } = power else {
            panic!("expected a contract, got {power:?}");
        };
        assert_eq!(role, PowerRole::Source);
        assert_eq!(contract.power_mw(), 7_500);
        // One short page: no second read.
        assert_eq!(sent, vec![status(), pdos(PdoOwner::Local, PdoPage::First)]);
    }

    #[test]
    fn disconnected_port_sends_only_the_status_query() {
        let answers = [(status(), STATUS_DISCONNECTED)];
        let mut sent = Vec::new();
        let power = read_port_power(
            connector(),
            SysfsPort::Unplugged,
            firmware(&mut sent, &answers),
        );
        assert_eq!(power, Ok(PortPower::Disconnected));
        assert_eq!(sent, vec![status()]);
    }

    #[test]
    fn connected_disagreement_with_sysfs_is_an_error() {
        let answers = [(status(), STATUS_PD_SINK)];
        let mut sent = Vec::new();
        let err = read_port_power(
            connector(),
            SysfsPort::Unplugged,
            firmware(&mut sent, &answers),
        )
        .unwrap_err();
        assert!(err.contains("mapped to the wrong connector"), "{err}");
    }

    #[test]
    fn role_disagreement_with_sysfs_is_an_error() {
        let answers = [(status(), STATUS_PD_SINK)];
        let mut sent = Vec::new();
        let sysfs = SysfsPort::Plugged(PowerRole::Source);
        let err = read_port_power(connector(), sysfs, firmware(&mut sent, &answers)).unwrap_err();
        assert!(err.contains("mapped to the wrong connector"), "{err}");
    }

    #[test]
    fn transport_failure_is_an_error() {
        let mut sent = Vec::new();
        assert!(
            read_port_power(
                connector(),
                SysfsPort::Plugged(PowerRole::Sink),
                firmware(&mut sent, &[])
            )
            .is_err()
        );
    }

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

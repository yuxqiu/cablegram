//! The helper's logic, kept free of I/O so it runs without root or hardware
//! in tests: which UCSI connector a Type-C port is, and how a power report
//! is built from the firmware's answers. The UCSI transport is passed in.

use cablegram_report::PortPower;
use ucsi::{Command, Connector, ConnectorStatus, Pdo, PdoPage, PowerRole, Response, Supply};

/// The UCSI connector whose firmware node is `port_node`, given the names of
/// all ACPI child devices of the UCSI device.
///
/// The kernel gives connector N the N-th child node of the UCSI device, in
/// the order the children were registered (`ucsi_find_fwnode`,
/// `drivers/usb/typec/ucsi/ucsi.c`; `acpi_get_next_subnode`,
/// `drivers/acpi/property.c`). A child without a `_HID` is named
/// `device:<hex>`, numbered from one counter in that same registration order
/// (`acpi_device_set_name`, `drivers/acpi/scan.c`), so sorting by that
/// number restores the kernel's order. A child with a `_HID` gets its number
/// from a separate counter, so its place in the order is unknown and this
/// fails instead of guessing.
pub fn ucsi_connector_for_node<'a>(
    port_node: &str,
    child_nodes: impl IntoIterator<Item = &'a str>,
) -> Result<Connector, String> {
    let mut numbered = child_nodes
        .into_iter()
        .map(|name| {
            name.strip_prefix("device:")
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .map(|number| (number, name))
                .ok_or_else(|| {
                    format!(
                        "UCSI child node {name:?} isn't named device:<hex>; connector order unknown"
                    )
                })
        })
        .collect::<Result<Vec<_>, _>>()?;
    numbered.sort_unstable();
    let position = numbered
        .iter()
        .position(|&(_, name)| name == port_node)
        .ok_or_else(|| format!("{port_node:?} isn't a child node of the UCSI device"))?;
    u8::try_from(position + 1)
        .ok()
        .and_then(Connector::new)
        .ok_or_else(|| {
            format!(
                "{port_node:?} is child {} of the UCSI device, beyond UCSI's connector range",
                position + 1
            )
        })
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

    #[test]
    fn connector_is_the_position_in_registration_order() {
        // Listed out of order, as readdir may return them. The numbers are
        // hex and compared as numbers: 0x100 comes after 0xff, though "100"
        // sorts before "ff" as text.
        let children = ["device:100", "device:ff", "device:09"];
        let number = |node| ucsi_connector_for_node(node, children).map(Connector::number);
        assert_eq!(number("device:09"), Ok(1));
        assert_eq!(number("device:ff"), Ok(2));
        assert_eq!(number("device:100"), Ok(3));
    }

    #[test]
    fn connector_order_with_a_hid_child_is_refused() {
        let error = ucsi_connector_for_node("device:62", ["device:62", "PNP0C0A:00"]).unwrap_err();
        assert!(error.contains("PNP0C0A:00"), "{error}");
    }

    #[test]
    fn port_node_outside_the_ucsi_device_is_refused() {
        assert!(ucsi_connector_for_node("device:01", ["device:62"]).is_err());
    }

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
}

//! The helper's logic, kept free of I/O so it runs without root or hardware
//! in tests: whether the machine lets it run at all (debugfs mounted, no
//! lockdown), which UCSI connector a Type-C port is, and how a power report
//! is built from the firmware's answers. The UCSI transport is passed in.

use cablegram_report::PortPower;
use cablegram_report::kernel_text;
use ucsi::{
    Command, Connector, ConnectorStatus, PdContract, PdoPage, PowerRole, Response, SourcePdos,
    Supply,
};

/// Whether debugfs is mounted at `mount_point`, from the text of
/// `/proc/self/mountinfo`: the fifth field is the mount point, and the
/// first field after the ` - ` separator is the file system type
/// (`proc(5)`).
pub fn debugfs_mounted_at(mountinfo: &str, mount_point: &str) -> bool {
    mountinfo.lines().any(|line| {
        let Some((mount, fs)) = line.split_once(" - ") else {
            return false;
        };
        mount.split(' ').nth(4) == Some(mount_point) && fs.split(' ').next() == Some("debugfs")
    })
}

/// The kernel lockdown mode that blocks the helper, from the text of
/// `/sys/kernel/security/lockdown` (e.g. `none [integrity] confidentiality`,
/// the active mode in brackets). Both `integrity` and `confidentiality`
/// refuse to open the UCSI `command` file: it is writable, and
/// `LOCKDOWN_DEBUGFS` is an integrity reason (`debugfs_locked_down`,
/// `fs/debugfs/file.c`; `enum lockdown_reason`, `include/linux/security.h`).
pub fn blocking_lockdown(lockdown: &str) -> Option<&str> {
    let active = lockdown.split_once('[')?.1.split_once(']')?.0;
    (active != "none").then_some(active)
}

/// An ACPI device's `status` attribute: its `_STA` value, printed
/// `"%llu\n"` (`status_show`, drivers/acpi/device_sysfs.c).
pub fn acpi_status(text: &str) -> Result<u64, String> {
    kernel_text::value(text)
        .and_then(kernel_text::decimal)
        .ok_or_else(|| kernel_text::unexpected(text))
}

/// One ACPI child device of the UCSI device: its sysfs name, and its `_STA`
/// value when it has one (`acpi_status`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcpiChild<'a> {
    pub name: &'a str,
    pub status: Option<u64>,
}

impl AcpiChild<'_> {
    /// Whether the kernel counts the device as present: `_STA` has the
    /// present (bit 0) or functional (bit 3) bit set, or the device has no
    /// `_STA`, which ACPI treats as present (`acpi_device_is_present`,
    /// drivers/acpi/scan.c).
    fn is_present(&self) -> bool {
        self.status.is_none_or(|sta| sta & 0b1001 != 0)
    }
}

/// The UCSI connector whose firmware node is `port_node`, given all ACPI
/// child devices of the UCSI device.
///
/// The kernel gives connector N the N-th present child node of the UCSI
/// device, in the order the children were registered (`ucsi_find_fwnode`,
/// `drivers/usb/typec/ucsi/ucsi.c`; for ACPI nodes `device_for_each_child_node`
/// walks `acpi_get_next_present_subnode`, `drivers/acpi/property.c`, which
/// skips children that aren't present). A child without a `_HID` is named
/// `device:<hex>`, numbered from one counter in that same registration order
/// (`acpi_device_set_name`, `drivers/acpi/scan.c`), so sorting by that
/// number restores the kernel's order. A child with a `_HID` gets its number
/// from a separate counter, so its place in the order is unknown and this
/// fails instead of guessing. ACPI device names are unique across the
/// `acpi` bus, so finding `port_node` among the names also shows it is a
/// child of the UCSI device.
pub fn ucsi_connector_for_node<'a>(
    port_node: &str,
    child_nodes: impl IntoIterator<Item = AcpiChild<'a>>,
) -> Result<Connector, String> {
    let mut numbered = child_nodes
        .into_iter()
        .filter(AcpiChild::is_present)
        .map(|AcpiChild { name, .. }| {
            // `"%s:%02x"` (`acpi_device_set_name`, drivers/acpi/scan.c).
            name.strip_prefix("device:")
                .and_then(kernel_text::lower_hex)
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

impl SysfsPort {
    /// From whether the port has a partner and its active `power_role`.
    /// The firmware's connected bit follows the partner (the device at the
    /// other end), not a bare cable, so sysfs is compared on the same terms.
    pub fn new(has_partner: bool, power_role: &str) -> Result<Self, String> {
        if !has_partner {
            return Ok(SysfsPort::Unplugged);
        }
        match power_role {
            "sink" => Ok(SysfsPort::Plugged(PowerRole::Sink)),
            "source" => Ok(SysfsPort::Plugged(PowerRole::Source)),
            other => Err(format!("unexpected power_role {other:?}")),
        }
    }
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
    let mut source_pdos = Vec::new();
    let mut page = Some(PdoPage::First);
    while let Some(current) = page {
        let received = run(Command::SourcePdos {
            connector,
            owner,
            page: current,
        })?
        .pdos(current);
        page = current.next(received.len());
        source_pdos.extend(received);
    }

    let source_pdos = SourcePdos::new(source_pdos).map_err(|e| e.to_string())?;
    let contract = PdContract::new(rdo, source_pdos).map_err(|e| e.to_string())?;
    Ok(PortPower::Contract { role, contract })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ucsi::PdoOwner;

    #[test]
    fn acpi_status_is_decimal_as_the_kernel_prints_it() {
        assert_eq!(acpi_status("15\n"), Ok(15));
        assert_eq!(acpi_status("0\n"), Ok(0));
        for junk in ["15", "+15\n", " 15\n", "0xf\n", "\n"] {
            assert!(acpi_status(junk).is_err(), "{junk:?}");
        }
    }

    #[test]
    fn debugfs_mount_is_found_by_mount_point_and_type() {
        let mounted = "102 43 0:8 / /sys/kernel/debug rw,nosuid shared:26 - debugfs debugfs rw\n";
        assert!(debugfs_mounted_at(mounted, "/sys/kernel/debug"));
        let tracefs_only = "103 43 0:9 / /sys/kernel/tracing rw - tracefs tracefs rw\n";
        assert!(!debugfs_mounted_at(tracefs_only, "/sys/kernel/debug"));
        let wrong_type = "104 43 0:10 / /sys/kernel/debug rw - tmpfs none rw\n";
        assert!(!debugfs_mounted_at(wrong_type, "/sys/kernel/debug"));
    }

    #[test]
    fn only_lockdown_none_lets_the_helper_run() {
        assert_eq!(
            blocking_lockdown("[none] integrity confidentiality\n"),
            None
        );
        assert_eq!(
            blocking_lockdown("none [integrity] confidentiality\n"),
            Some("integrity")
        );
        assert_eq!(
            blocking_lockdown("none integrity [confidentiality]\n"),
            Some("confidentiality")
        );
    }

    #[test]
    fn connector_is_the_position_in_registration_order() {
        // Listed out of order, as readdir may return them. The numbers are
        // hex and compared as numbers: 0x100 comes after 0xff, though "100"
        // sorts before "ff" as text.
        let children = ["device:100", "device:ff", "device:09"];
        let number =
            |node| ucsi_connector_for_node(node, present(&children)).map(Connector::number);
        assert_eq!(number("device:09"), Ok(1));
        assert_eq!(number("device:ff"), Ok(2));
        assert_eq!(number("device:100"), Ok(3));
    }

    #[test]
    fn connector_order_with_a_hid_child_is_refused() {
        let error = ucsi_connector_for_node("device:62", present(&["device:62", "PNP0C0A:00"]))
            .unwrap_err();
        assert!(error.contains("PNP0C0A:00"), "{error}");
    }

    #[test]
    fn port_node_outside_the_ucsi_device_is_refused() {
        assert!(ucsi_connector_for_node("device:01", present(&["device:62"])).is_err());
    }

    /// Children without `_STA`, which count as present.
    fn present<'a>(names: &[&'a str]) -> Vec<AcpiChild<'a>> {
        names
            .iter()
            .map(|&name| AcpiChild { name, status: None })
            .collect()
    }

    #[test]
    fn connectors_count_only_present_children() {
        let child = |name, status| AcpiChild { name, status };
        // device:62's _STA is 0: not present, so device:63 is connector 1.
        let children = [
            child("device:62", Some(0)),
            child("device:63", Some(0xf)),
            child("device:64", None),
        ];
        let number = |node| ucsi_connector_for_node(node, children).map(Connector::number);
        assert_eq!(number("device:63"), Ok(1));
        assert_eq!(number("device:64"), Ok(2));
        assert!(number("device:62").is_err());
        // Functional without present still counts (bit 3).
        let functional = [child("device:62", Some(0b1000)), child("device:63", None)];
        assert_eq!(
            ucsi_connector_for_node("device:63", functional).map(Connector::number),
            Ok(2)
        );
    }

    // Captured on the test laptop (docs/hardware-findings.md).
    const STATUS_PD_SINK: &str = "0x0000000000000001438709c2402b0000\n";
    const PDOS_1_TO_4: &str = "0x000641c20004b12c0002d12c2f81912c\n";
    const PDOS_5_TO_7: &str = "0x00000000000000000000000000000000\n";
    const STATUS_DISCONNECTED: &str = "0x00000000000000000000000000000000\n";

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
        let PortPower::Contract { role, contract } = power else {
            panic!("expected a contract, got {power:?}");
        };
        let source_pdos = contract.source_pdos().clone();
        let contract = contract.contract();
        assert_eq!(role, PowerRole::Sink);
        assert_eq!(contract.power_mw(), 90_000);
        assert_eq!(source_pdos.as_slice().len(), 4);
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
            "0x{:016x}{:016x}\n",
            0,
            (u64::from(rdo) << 32) | u64::from(first_word)
        );
        let local_5v_3a = "0x0000000000000000000000002f81912c\n";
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
        assert_eq!(contract.contract().power_mw(), 7_500);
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
    fn sysfs_port_follows_the_partner_and_its_role() {
        assert_eq!(SysfsPort::new(false, "sink"), Ok(SysfsPort::Unplugged));
        assert_eq!(
            SysfsPort::new(true, "source"),
            Ok(SysfsPort::Plugged(PowerRole::Source))
        );
        assert!(SysfsPort::new(true, "").is_err());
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

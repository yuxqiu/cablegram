//! What a port's card says. The rules follow CablePeek (`Hardware.swift`,
//! `PortState.speedText` / `detail` / `verdict`), adapted to what Linux
//! exposes: no cable e-marker, and USB4 links reported separately from the
//! USB devices tunnelled through them.

use cablegram_report::PortPower;
use ucsi::{NonPdMode, PowerRole};

use crate::observation::{Device, DeviceKind, PowerReport};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    pub headline: String,
    pub lines: Vec<String>,
    pub tone: Tone,
}

/// The colour of the card's marker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// A link speed or a USB-PD power level is known.
    Good,
    /// Slow storage or a charger without USB-PD.
    Warning,
    /// Nothing measured yet, or power drawn from this machine without
    /// USB-PD.
    Neutral,
}

/// How long the port has been plugged in, as far as the card cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Data may still be arriving.
    Detecting,
    Settled,
}

/// Storage below this link speed is orange and named by its USB version.
/// CablePeek's `slowStorage`: under 1 Gb/s means USB 2.0 or older, whatever
/// the drive could do.
const SLOW_STORAGE_KBPS: u32 = 1_000_000;

/// The USB version whose top speed a slow link runs at. The kernel's
/// `speed` attribute is the negotiated speed: 480 Mb/s is High Speed
/// (USB 2.0); 12 and 1.5 Mb/s are Full and Low Speed (USB 1.1)
/// (drivers/usb/core/sysfs.c, `speed_show`).
fn slow_link_name(kbps: u32) -> &'static str {
    if kbps >= 480_000 {
        "USB 2.0"
    } else {
        "USB 1.1"
    }
}

pub fn card(devices: &[&Device], power: PowerReport<'_>, phase: Phase) -> Card {
    let power = PowerState::new(power, phase);
    let fastest = |kind| {
        devices
            .iter()
            .filter(|d| d.kind == kind)
            .max_by_key(|d| d.link_kbps)
    };
    let slowest_storage = devices
        .iter()
        .filter(|d| d.kind == DeviceKind::UsbStorage)
        .min_by_key(|d| d.link_kbps);

    // Storage first: its speed is what the user is about to wait on. Then
    // the USB4 link, which carries every tunnelled USB device and so bounds
    // them. Then the fastest other USB device (CablePeek's "main" device).
    if let Some(drive) = slowest_storage {
        let slow = drive.link_kbps < SLOW_STORAGE_KBPS;
        let version = if slow {
            format!(" · {}", slow_link_name(drive.link_kbps))
        } else {
            String::new()
        };
        let detail = format!(
            "{}{} · 100 GB in about {}{}",
            drive.name,
            version,
            copy_time(drive.link_kbps),
            power.charging_suffix()
        );
        let tone = if slow { Tone::Warning } else { Tone::Good };
        return Card {
            headline: link_speed(drive.link_kbps),
            lines: vec![detail],
            tone,
        };
    }
    if let Some(link) = fastest(DeviceKind::Usb4) {
        return Card {
            headline: link_speed(link.link_kbps),
            lines: vec![format!("{} · USB4{}", link.name, power.charging_suffix())],
            tone: Tone::Good,
        };
    }
    if let Some(device) = fastest(DeviceKind::Usb) {
        return Card {
            headline: link_speed(device.link_kbps),
            lines: vec![format!("{}{}", device.name, power.charging_suffix())],
            tone: Tone::Good,
        };
    }
    power.into_card()
}

/// The port's power, reduced to what the card shows.
enum PowerState {
    Pd {
        role: PowerRole,
        power_mw: u32,
    },
    /// No USB-PD contract. `power_mw` is the Type-C / BC 1.2 level at 5 V
    /// when the mode fixes one.
    NoPd {
        role: PowerRole,
        power_mw: Option<u32>,
    },
    Detecting,
    HelperNotRunning,
    /// The helper has nothing to show: no report yet, a stale one, or an
    /// error it logged.
    NoReport,
}

impl PowerState {
    /// While detecting, only a USB-PD contract is believed. Type-C power
    /// comes first and USB-PD follows within about 0.5 s (CablePeek,
    /// `refresh()`), so a 5 V level or a missing report may be about to
    /// change.
    fn new(report: PowerReport<'_>, phase: Phase) -> Self {
        match (report, phase) {
            (PowerReport::Known(PortPower::Contract { role, contract, .. }), _) => PowerState::Pd {
                role: *role,
                power_mw: contract.power_mw(),
            },
            (_, Phase::Detecting) => PowerState::Detecting,
            (PowerReport::HelperNotRunning, Phase::Settled) => PowerState::HelperNotRunning,
            (PowerReport::Known(PortPower::NoPowerDelivery { role, mode }), Phase::Settled) => {
                PowerState::NoPd {
                    role: *role,
                    power_mw: five_volt_power_mw(*mode),
                }
            }
            (
                PowerReport::Missing
                | PowerReport::Known(PortPower::Disconnected | PortPower::Error { .. }),
                Phase::Settled,
            ) => PowerState::NoReport,
        }
    }

    fn charging_suffix(&self) -> String {
        match self {
            PowerState::Pd {
                role: PowerRole::Sink,
                power_mw,
            }
            | PowerState::NoPd {
                role: PowerRole::Sink,
                power_mw: Some(power_mw),
            } => {
                format!(" · charging at {}", watts(*power_mw))
            }
            _ => String::new(),
        }
    }

    /// The card when no data device is attached: a charger, or a device
    /// that only draws power.
    fn into_card(self) -> Card {
        let five_volts = |power_mw: Option<u32>| power_mw.map_or_else(|| "5 V".into(), watts);
        let (headline, lines, tone) = match self {
            PowerState::Pd {
                role: PowerRole::Sink,
                power_mw,
            } => (watts(power_mw), vec!["USB-PD charger"], Tone::Good),
            PowerState::Pd {
                role: PowerRole::Source,
                power_mw,
            } => (watts(power_mw), vec!["Powering the device"], Tone::Good),
            PowerState::NoPd {
                role: PowerRole::Sink,
                power_mw,
            } => (
                five_volts(power_mw),
                vec!["Slow charger, no USB-PD"],
                Tone::Warning,
            ),
            PowerState::NoPd {
                role: PowerRole::Source,
                power_mw,
            } => (
                five_volts(power_mw),
                vec!["Powering the device, no USB-PD"],
                Tone::Neutral,
            ),
            PowerState::Detecting => ("Detecting …".into(), vec![], Tone::Neutral),
            PowerState::HelperNotRunning => (
                "No data".into(),
                vec!["Power data needs cablegram-powerd"],
                Tone::Neutral,
            ),
            PowerState::NoReport => (
                "No data".into(),
                vec!["No data device detected"],
                Tone::Neutral,
            ),
        };
        Card {
            headline,
            lines: lines.into_iter().map(String::from).collect(),
            tone,
        }
    }
}

/// Power at 5 V for the non-PD modes that fix a current: Type-C Current
/// 1.5 A and 3.0 A (USB Type-C spec), BC 1.2 up to 1.5 A. Default USB power
/// is 500 or 900 mA depending on the USB version, so it stays unknown.
fn five_volt_power_mw(mode: NonPdMode) -> Option<u32> {
    match mode {
        NonPdMode::TypeC3_0A => Some(15_000),
        NonPdMode::TypeC1_5A | NonPdMode::BatteryCharging => Some(7_500),
        NonPdMode::None | NonPdMode::Default | NonPdMode::Reserved(_) => None,
    }
}

/// Whole units when exact, else one decimal: "90 W", "7.5 W".
fn watts(power_mw: u32) -> String {
    one_decimal(power_mw, "W")
}

/// CablePeek's `fmt`: whole Gb/s from 1 Gb/s up, else Mb/s ("1.5 Mb/s" for
/// low-speed USB).
fn link_speed(kbps: u32) -> String {
    if kbps >= 1_000_000 {
        format!("{} Gb/s", (f64::from(kbps) / 1e6).round())
    } else {
        one_decimal(kbps, "Mb/s")
    }
}

/// `thousandths` / 1000 with its unit, whole when exact, else one decimal.
fn one_decimal(thousandths: u32, unit: &str) -> String {
    if thousandths.is_multiple_of(1000) {
        format!("{} {unit}", thousandths / 1000)
    } else {
        format!("{:.1} {unit}", f64::from(thousandths) / 1000.0)
    }
}

/// Time to copy 100 GB at the link's practical rate. The MB/s per link
/// speed are CablePeek's `realMBs` (approximate maxima after protocol
/// overhead); below 400 Mb/s it takes 70 % of the raw rate. Rounded to the
/// unit shown.
fn copy_time(kbps: u32) -> String {
    let megabytes_per_s = match kbps / 1000 {
        20_000.. => 2000.0,
        10_000.. => 1000.0,
        5_000.. => 430.0,
        400.. => 40.0,
        _ => f64::from(kbps) / 8000.0 * 0.7,
    };
    let seconds = 100_000.0 / megabytes_per_s;
    if seconds < 90.0 {
        format!("{} s", seconds.round())
    } else if seconds < 5400.0 {
        format!("{} min", (seconds / 60.0).round())
    } else {
        format!("{:.1} h", seconds / 3600.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ucsi::Contract;

    fn device(name: &str, kind: DeviceKind, link_mbps: u32) -> Device {
        Device {
            name: name.into(),
            kind,
            link_kbps: link_mbps * 1000,
            linked_port: None,
        }
    }

    /// A contract at `voltage_mv` × `current_ma`.
    fn contract(role: PowerRole, voltage_mv: u32, current_ma: u32) -> PortPower {
        PortPower::Contract {
            role,
            contract: Contract {
                object_position: 1,
                voltage_mv,
                current_ma,
            },
            source_pdos: Vec::new(),
        }
    }

    fn no_pd(role: PowerRole, mode: NonPdMode) -> PortPower {
        PortPower::NoPowerDelivery { role, mode }
    }

    fn text(c: &Card) -> (&str, Vec<&str>) {
        (
            c.headline.as_str(),
            c.lines.iter().map(String::as_str).collect(),
        )
    }

    #[test]
    fn usb4_display_that_charges() {
        let display = device("Display 27", DeviceKind::Usb4, 40_000);
        let hub = device("Display Hub", DeviceKind::Usb, 10_000);
        let c = card(
            &[&display, &hub],
            PowerReport::Known(&contract(PowerRole::Sink, 20_000, 4_500)),
            Phase::Settled,
        );
        assert_eq!(
            text(&c),
            ("40 Gb/s", vec!["Display 27 · USB4 · charging at 90 W"])
        );
        assert_eq!(c.tone, Tone::Good);
    }

    #[test]
    fn fast_drive_shows_copy_time() {
        let drive = device("Pocket SSD", DeviceKind::UsbStorage, 10_000);
        let c = card(&[&drive], PowerReport::Missing, Phase::Settled);
        assert_eq!(
            text(&c),
            ("10 Gb/s", vec!["Pocket SSD · 100 GB in about 2 min"])
        );
    }

    #[test]
    fn slow_drive_names_its_usb_version() {
        let drive = device("Backup Stick", DeviceKind::UsbStorage, 480);
        let c = card(&[&drive], PowerReport::Missing, Phase::Settled);
        assert_eq!(
            text(&c),
            (
                "480 Mb/s",
                vec!["Backup Stick · USB 2.0 · 100 GB in about 42 min"]
            )
        );
        assert_eq!(c.tone, Tone::Warning);
    }

    #[test]
    fn full_speed_drive_is_usb_1_1() {
        let drive = device("Old Stick", DeviceKind::UsbStorage, 12);
        let c = card(&[&drive], PowerReport::Missing, Phase::Settled);
        assert_eq!(
            text(&c),
            (
                "12 Mb/s",
                vec!["Old Stick · USB 1.1 · 100 GB in about 26.5 h"]
            )
        );
    }

    #[test]
    fn storage_beats_a_faster_hub() {
        let hub = device("Hub", DeviceKind::Usb, 10_000);
        let drive = device("Stick", DeviceKind::UsbStorage, 5_000);
        assert_eq!(
            card(&[&hub, &drive], PowerReport::Missing, Phase::Settled).headline,
            "5 Gb/s"
        );
    }

    #[test]
    fn slowest_of_several_drives_is_the_headline() {
        let a = device("A", DeviceKind::UsbStorage, 5_000);
        let b = device("B", DeviceKind::UsbStorage, 480);
        assert_eq!(
            card(&[&a, &b], PowerReport::Missing, Phase::Settled).headline,
            "480 Mb/s"
        );
    }

    #[test]
    fn fastest_other_device_is_the_headline() {
        let mouse = device("Mouse", DeviceKind::Usb, 12);
        let lan = device("2.5G LAN", DeviceKind::Usb, 5_000);
        let c = card(&[&mouse, &lan], PowerReport::Missing, Phase::Settled);
        assert_eq!(text(&c), ("5 Gb/s", vec!["2.5G LAN"]));
    }

    #[test]
    fn low_speed_device_shows_its_fraction() {
        let keyboard = Device {
            name: "Keyboard".into(),
            kind: DeviceKind::Usb,
            link_kbps: 1_500,
            linked_port: None,
        };
        assert_eq!(
            card(&[&keyboard], PowerReport::Missing, Phase::Settled).headline,
            "1.5 Mb/s"
        );
    }

    #[test]
    fn pd_contract_is_believed_while_detecting() {
        let c = card(
            &[],
            PowerReport::Known(&contract(PowerRole::Sink, 20_000, 3_250)),
            Phase::Detecting,
        );
        assert_eq!(text(&c), ("65 W", vec!["USB-PD charger"]));
    }

    #[test]
    fn powering_a_phone_over_pd() {
        let c = card(
            &[],
            PowerReport::Known(&contract(PowerRole::Source, 5_000, 1_500)),
            Phase::Settled,
        );
        assert_eq!(text(&c), ("7.5 W", vec!["Powering the device"]));
    }

    #[test]
    fn five_volt_level_waits_until_settled() {
        let report = no_pd(PowerRole::Sink, NonPdMode::TypeC3_0A);
        assert_eq!(
            card(&[], PowerReport::Known(&report), Phase::Detecting).headline,
            "Detecting …"
        );
        let settled = card(&[], PowerReport::Known(&report), Phase::Settled);
        assert_eq!(text(&settled), ("15 W", vec!["Slow charger, no USB-PD"]));
        assert_eq!(settled.tone, Tone::Warning);
    }

    #[test]
    fn default_usb_power_has_no_wattage() {
        let c = card(
            &[],
            PowerReport::Known(&no_pd(PowerRole::Sink, NonPdMode::Default)),
            Phase::Settled,
        );
        assert_eq!(c.headline, "5 V");
    }

    #[test]
    fn nothing_known_says_detecting_then_no_data() {
        let detecting = card(&[], PowerReport::Missing, Phase::Detecting);
        assert_eq!(text(&detecting), ("Detecting …", vec![]));
        let settled = card(&[], PowerReport::Missing, Phase::Settled);
        assert_eq!(text(&settled), ("No data", vec!["No data device detected"]));
    }

    #[test]
    fn missing_helper_is_named_once_settled() {
        assert_eq!(
            card(&[], PowerReport::HelperNotRunning, Phase::Detecting).headline,
            "Detecting …"
        );
        let c = card(&[], PowerReport::HelperNotRunning, Phase::Settled);
        assert_eq!(
            text(&c),
            ("No data", vec!["Power data needs cablegram-powerd"])
        );
    }

    #[test]
    fn disconnected_or_failed_report_shows_no_data() {
        for power in [
            PortPower::Disconnected,
            PortPower::Error {
                message: "x".into(),
            },
        ] {
            assert_eq!(
                card(&[], PowerReport::Known(&power), Phase::Settled).headline,
                "No data"
            );
        }
    }

    #[test]
    fn copy_time_formats() {
        assert_eq!(copy_time(40_000_000), "50 s");
        assert_eq!(copy_time(5_000_000), "4 min");
        // 12 Mb/s × 70 % = 1.05 MB/s → 95 238 s.
        assert_eq!(copy_time(12_000), "26.5 h");
    }
}

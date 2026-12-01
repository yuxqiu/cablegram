//! What a port's card says. The rules follow CablePeek (`Hardware.swift`,
//! `PortState.speedText` / `detail` / `verdict`), adapted to what Linux
//! exposes: no cable e-marker, and USB4 links reported separately from the
//! USB devices tunnelled through them.
//!
//! A card is built in two steps: `CardFacts::new` decides what is true for
//! the port, and `CardFacts::render` words it, in one fixed order.

use std::fmt;

use cablegram_report::PortPower;
use ucsi::{NonPdMode, Pdo, PowerRole};

use crate::model::observation::{
    Device, DeviceKind, Medium, Usb4Link, Usb4Protocol, UsbCapability, UsbClass, UsbPosition,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    pub headline: String,
    /// The lines under the headline: the device and its link, then the
    /// port's power, e.g. "Display 27 · USB4 · 2 × 20 Gb/s" and "Charging
    /// at 90 W". A line breaks only between facts (`pack_lines`).
    pub lines: Vec<String>,
    pub tone: Tone,
}

/// The card as one log line: the headline, then each line, after " | ".
/// Device names come from the device's descriptors, so control characters
/// are escaped: a name can't start a fake log line.
impl fmt::Display for Card {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.headline.escape_debug())?;
        for line in &self.lines {
            write!(f, " | {}", line.escape_debug())?;
        }
        Ok(())
    }
}

/// The colour of the card's marker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// A link speed or a USB-PD power level is known.
    Good,
    /// Slow storage, a device held back by its link, or a charger without
    /// USB-PD.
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

/// What a card knows about its port's power. The tracker derives it from
/// the helper's reports, keeping only reports written for the current plug.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PowerReport<'a> {
    HelperNotRunning,
    /// The helper runs but has no report for this plug yet.
    Missing,
    Known(&'a PortPower),
}

impl Card {
    /// The card for a port: its devices (already attributed to it), what the
    /// helper reports about its power, and whether it is still settling.
    pub fn new(devices: &[&Device], power: PowerReport<'_>, phase: Phase) -> Card {
        CardFacts::new(devices, PowerState::new(power, phase)).render()
    }
}

/// What a card says, before it is worded.
enum CardFacts {
    /// A card about the device at the plug, headed by its link speed. It
    /// names a slow drive behind it, and mentions power only when this
    /// machine charges from the port.
    Device {
        name: String,
        link_kbps: u32,
        link: Option<LinkFact>,
        drive: Option<SlowDrive>,
        charging: Option<Charging>,
    },
    /// A card about power alone: no data device is on the port.
    Power(PowerState),
}

/// A drive with a medium in it, behind the device at the plug, on a link
/// below `SLOW_LINK_KBPS`: what the user is about to wait on.
struct SlowDrive {
    name: String,
    link: SlowLink,
}

/// This machine charges from the port's device. `charger_max_mw` is the
/// charger's best offer when it is above the contract.
#[derive(Clone, Copy)]
struct Charging {
    mw: u32,
    charger_max_mw: Option<u32>,
}

/// What the device line says about the link, after the device's name.
enum LinkFact {
    Slow(SlowLink),
    Usb4(Usb4Link),
}

/// A USB link below `SLOW_LINK_KBPS` worth a warning. `link` names the USB
/// version whose top speed the link runs at.
enum SlowLink {
    /// Storage that only does USB 2.0 or older.
    Usb2Storage { link: &'static str },
    /// A device that can run SuperSpeed on a slower link: the cable or the
    /// port holds it back.
    HeldBack { class: UsbClass, link: &'static str },
}

/// A line of the card holds at most this many characters, unless one fact
/// alone is longer. A design choice: a little more than the longest
/// device line with a short name, "Pocket SSD · USB 3 drive on a USB 2.0
/// link" (42).
pub const LINE_CHARS: usize = 44;

/// Storage below this link speed is orange and named by its USB version.
/// CablePeek's `slowStorage`: under 1 Gb/s means USB 2.0 or older, whatever
/// the drive could do. SuperSpeed (USB 3) links start at 5 Gb/s, so every
/// link below this is also below SuperSpeed.
const SLOW_LINK_KBPS: u32 = 1_000_000;

/// What the card says about a device's link: a slow link worth a warning
/// (`slow_link`), or a USB4 link's protocol and lanes.
fn link_fact(device: &Device) -> Option<LinkFact> {
    match device.kind {
        DeviceKind::Usb { .. } => slow_link(device).map(LinkFact::Slow),
        DeviceKind::Usb4(link) => Some(LinkFact::Usb4(link)),
    }
}

/// A USB link below `SLOW_LINK_KBPS` that is worth a warning: storage, or
/// a SuperSpeed device held back. A slow mouse is normal.
fn slow_link(device: &Device) -> Option<SlowLink> {
    let DeviceKind::Usb {
        class,
        capability,
        link_kbps,
        ..
    } = device.kind
    else {
        return None;
    };
    if link_kbps >= SLOW_LINK_KBPS {
        return None;
    }
    let link = slow_link_name(link_kbps);
    match (capability, class) {
        (UsbCapability::SuperSpeed, _) => Some(SlowLink::HeldBack { class, link }),
        (UsbCapability::Usb2, UsbClass::Storage(_)) => Some(SlowLink::Usb2Storage { link }),
        (UsbCapability::Usb2, UsbClass::Other) => None,
    }
}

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

impl CardFacts {
    /// The card answers "what did this plug get me": its headline is the
    /// link at the plug. That is the USB4 router if the port has one (it
    /// carries every tunnelled USB device), else the fastest USB device on
    /// a root-hub port (a stick, or a dock's hub; a USB 3 hub's two halves
    /// are both there, and the faster one is the link), else the fastest USB
    /// device at all. A drive behind it is named only when it holds a
    /// medium and is slow, so an empty card reader in a dock never heads
    /// the card. With no data device, the card is about power alone.
    fn new(devices: &[&Device], power: PowerState) -> Self {
        let fastest = |keep: fn(&Device) -> bool| {
            devices
                .iter()
                .copied()
                .filter(|d| keep(d))
                .max_by_key(|d| d.link_kbps())
        };
        let at_plug = fastest(|d| matches!(d.kind, DeviceKind::Usb4(_)))
            .or_else(|| {
                fastest(|d| {
                    matches!(
                        d.kind,
                        DeviceKind::Usb {
                            position: UsbPosition::RootPort,
                            ..
                        }
                    )
                })
            })
            .or_else(|| fastest(|_| true));
        let Some(at_plug) = at_plug else {
            return CardFacts::Power(power);
        };
        let drive = devices
            .iter()
            .copied()
            .filter(|d| !std::ptr::eq(*d, at_plug))
            .filter(|d| {
                matches!(
                    d.kind,
                    DeviceKind::Usb {
                        class: UsbClass::Storage(Medium::Inserted),
                        ..
                    }
                )
            })
            .filter_map(|d| Some((d, slow_link(d)?)))
            .min_by_key(|(d, _)| d.link_kbps())
            .map(|(d, link)| SlowDrive {
                name: d.name.clone(),
                link,
            });
        CardFacts::Device {
            name: at_plug.name.clone(),
            link_kbps: at_plug.link_kbps(),
            link: link_fact(at_plug),
            drive,
            charging: power.charging(),
        }
    }

    /// The wording: the headline, then the device and its link, then the
    /// power, each packed into lines of whole facts.
    fn render(self) -> Card {
        match self {
            CardFacts::Device {
                name,
                link_kbps,
                link,
                drive,
                charging,
            } => {
                let tone = match (&link, &drive) {
                    (Some(LinkFact::Slow(_)), _) | (_, Some(_)) => Tone::Warning,
                    (Some(LinkFact::Usb4(_)) | None, None) => Tone::Good,
                };
                let device_parts =
                    std::iter::once(name).chain(link.iter().flat_map(LinkFact::parts));
                let drive_parts = drive
                    .into_iter()
                    .flat_map(|drive| [drive.name, drive.link.text()]);
                let power_parts = charging.iter().map(Charging::text);
                Card {
                    headline: link_speed(link_kbps),
                    lines: [
                        pack_lines(device_parts),
                        pack_lines(drive_parts),
                        pack_lines(power_parts),
                    ]
                    .concat(),
                    tone,
                }
            }
            CardFacts::Power(power) => power.render(),
        }
    }
}

/// Joins `parts` with " · " into lines of at most `LINE_CHARS` characters,
/// breaking only between parts. A part longer than that gets a line of its
/// own.
fn pack_lines(parts: impl IntoIterator<Item = String>) -> Vec<String> {
    const SEPARATOR: &str = " · ";
    let mut lines: Vec<String> = Vec::new();
    for part in parts {
        match lines.last_mut() {
            Some(line)
                if line.chars().count() + SEPARATOR.chars().count() + part.chars().count()
                    <= LINE_CHARS =>
            {
                line.push_str(SEPARATOR);
                line.push_str(&part);
            }
            _ => lines.push(part),
        }
    }
    lines
}

impl SlowLink {
    fn text(&self) -> String {
        match self {
            SlowLink::Usb2Storage { link } => (*link).into(),
            SlowLink::HeldBack { class, link } => {
                let noun = match class {
                    UsbClass::Storage(_) => "drive",
                    UsbClass::Other => "device",
                };
                format!("USB 3 {noun} on a {link} link")
            }
        }
    }
}

impl LinkFact {
    /// The fact as one or more parts, each kept whole on a line.
    fn parts(&self) -> Vec<String> {
        match self {
            LinkFact::Slow(slow) => vec![slow.text()],
            LinkFact::Usb4(link) => {
                let protocol = link.protocol.map(|protocol| match protocol {
                    Usb4Protocol::Usb4 => "USB4".to_string(),
                    Usb4Protocol::Thunderbolt => "Thunderbolt".to_string(),
                });
                let lanes = format!("{} × {}", link.lanes, link_speed(link.lane_kbps));
                protocol.into_iter().chain([lanes]).collect()
            }
        }
    }
}

/// ", up to 90 W" for a known best offer, after `lead` (e.g. "charger "),
/// else nothing.
fn up_to(lead: &str, charger_max_mw: &Option<u32>) -> String {
    charger_max_mw.map_or(String::new(), |mw| format!(", {lead}up to {}", watts(mw)))
}

impl Charging {
    fn text(&self) -> String {
        let charger = up_to("charger ", &self.charger_max_mw);
        format!("Charging at {}{charger}", watts(self.mw))
    }
}

/// The port's power, reduced to what the card shows.
enum PowerState {
    /// A USB-PD contract that charges this machine.
    PdCharging(Charging),
    /// A USB-PD contract in which this machine powers the device.
    PdPowering {
        mw: u32,
    },
    /// No USB-PD contract; `mw` is the Type-C / BC 1.2 level at 5 V when the
    /// mode fixes one.
    SlowCharging {
        mw: Option<u32>,
    },
    SlowPowering {
        mw: Option<u32>,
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
            (PowerReport::Known(PortPower::Contract { role, contract }), _) => {
                let mw = contract.contract().power_mw();
                let source_pdos = contract.source_pdos();
                match role {
                    PowerRole::Sink => PowerState::PdCharging(Charging {
                        mw,
                        charger_max_mw: source_pdos
                            .as_slice()
                            .iter()
                            .filter_map(Pdo::fixed_power_mw)
                            .max()
                            .filter(|max| *max > mw),
                    }),
                    PowerRole::Source => PowerState::PdPowering { mw },
                }
            }
            (_, Phase::Detecting) => PowerState::Detecting,
            (PowerReport::HelperNotRunning, Phase::Settled) => PowerState::HelperNotRunning,
            (PowerReport::Known(PortPower::NoPowerDelivery { role, mode }), Phase::Settled) => {
                let mw = five_volt_power_mw(*mode);
                match role {
                    PowerRole::Sink => PowerState::SlowCharging { mw },
                    PowerRole::Source => PowerState::SlowPowering { mw },
                }
            }
            (
                PowerReport::Missing
                | PowerReport::Known(PortPower::Disconnected | PortPower::Error { .. }),
                Phase::Settled,
            ) => PowerState::NoReport,
        }
    }

    /// The card when no data device is on the port: a charger, or a device
    /// that only draws power.
    fn render(self) -> Card {
        let five_volts = |mw: Option<u32>| mw.map_or_else(|| "5 V".into(), watts);
        let (headline, line, tone) = match self {
            PowerState::PdCharging(Charging { mw, charger_max_mw }) => (
                watts(mw),
                Some(format!("USB-PD charger{}", up_to("", &charger_max_mw))),
                Tone::Good,
            ),
            PowerState::PdPowering { mw } => {
                (watts(mw), Some("Powering the device".into()), Tone::Good)
            }
            PowerState::SlowCharging { mw } => (
                five_volts(mw),
                Some("Slow charger, no USB-PD".into()),
                Tone::Warning,
            ),
            PowerState::SlowPowering { mw } => (
                five_volts(mw),
                Some("Powering the device, no USB-PD".into()),
                Tone::Neutral,
            ),
            PowerState::Detecting => ("Detecting …".into(), None, Tone::Neutral),
            PowerState::HelperNotRunning => (
                "No data".into(),
                Some("Power data needs cablegram-powerd".into()),
                Tone::Neutral,
            ),
            PowerState::NoReport => (
                "No data".into(),
                Some("No data device detected".into()),
                Tone::Neutral,
            ),
        };
        Card {
            headline,
            lines: pack_lines(line),
            tone,
        }
    }

    /// The power line of a card about a device: only when this machine
    /// charges and the power is known.
    fn charging(&self) -> Option<Charging> {
        match *self {
            PowerState::PdCharging(charging) => Some(charging),
            PowerState::SlowCharging { mw: Some(mw) } => Some(Charging {
                mw,
                charger_max_mw: None,
            }),
            _ => None,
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

/// `thousandths` / 1000 with its unit, rounded to one decimal, and shown
/// whole when that decimal is 0: "90 W", "7.5 W", and "20 W" for 19.98 W
/// (9 V × 2.22 A).
fn one_decimal(thousandths: u32, unit: &str) -> String {
    let tenths = (thousandths + 50) / 100;
    match tenths % 10 {
        0 => format!("{} {unit}", tenths / 10),
        tenth => format!("{}.{tenth} {unit}", tenths / 10),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ucsi::{PdContract, SourcePdos};

    const USB2: UsbCapability = UsbCapability::Usb2;
    const USB3: UsbCapability = UsbCapability::SuperSpeed;

    /// A device on a link of `link_mbps`; a USB4 kind must already carry
    /// lanes that add up to it.
    fn device(name: &str, kind: DeviceKind, link_mbps: u32) -> Device {
        let kind = match kind {
            DeviceKind::Usb {
                class,
                capability,
                position,
                ..
            } => DeviceKind::Usb {
                class,
                capability,
                position,
                link_kbps: link_mbps * 1000,
            },
            DeviceKind::Usb4(link) => {
                assert_eq!(link.lanes * link.lane_kbps, link_mbps * 1000);
                DeviceKind::Usb4(link)
            }
        };
        Device {
            name: name.into(),
            kind,
            linked_port: None,
        }
    }

    /// A drive with a medium, on a root-hub port.
    fn storage(capability: UsbCapability) -> DeviceKind {
        usb(UsbClass::Storage(Medium::Inserted), capability)
    }

    /// Any other USB device, on a root-hub port.
    fn other(capability: UsbCapability) -> DeviceKind {
        usb(UsbClass::Other, capability)
    }

    fn usb(class: UsbClass, capability: UsbCapability) -> DeviceKind {
        DeviceKind::Usb {
            class,
            capability,
            position: UsbPosition::RootPort,
            // Set by `device`.
            link_kbps: 0,
        }
    }

    /// `kind`, behind a hub.
    fn behind_hub(kind: DeviceKind) -> DeviceKind {
        match kind {
            DeviceKind::Usb {
                class,
                capability,
                link_kbps,
                ..
            } => DeviceKind::Usb {
                class,
                capability,
                position: UsbPosition::BehindHub,
                link_kbps,
            },
            DeviceKind::Usb4(_) => kind,
        }
    }

    /// A USB4 link of `lanes` lanes at 20 Gb/s each.
    fn usb4(protocol: Option<Usb4Protocol>, lanes: u32) -> DeviceKind {
        DeviceKind::Usb4(Usb4Link {
            protocol,
            lanes,
            lane_kbps: 20_000_000,
        })
    }

    /// A contract at `voltage_mv` × `current_ma`, from `source_pdos`.
    fn contract_from(
        role: PowerRole,
        voltage_mv: u32,
        current_ma: u32,
        source_pdos: Vec<Pdo>,
    ) -> PortPower {
        // The fixed PDO at `voltage_mv`, asked for at `current_ma` (pd.h:
        // object position at bit 28, operating and maximum current in
        // 10 mA units at bits 10 and 0).
        let position = 1 + source_pdos
            .iter()
            .position(|pdo| matches!(pdo, Pdo::Fixed { voltage_mv: v, .. } if *v == voltage_mv))
            .expect("a fixed PDO at the contract's voltage") as u32;
        let rdo = (position << 28) | ((current_ma / 10) << 10) | (current_ma / 10);
        let source_pdos = SourcePdos::new(source_pdos).expect("test PDOs in source order");
        let contract = PdContract::new(rdo, source_pdos).expect("the RDO selects a fixed PDO");
        PortPower::Contract { role, contract }
    }

    /// A contract at `voltage_mv` × `current_ma` from a charger that offers
    /// exactly that above 5 V.
    fn contract(role: PowerRole, voltage_mv: u32, current_ma: u32) -> PortPower {
        let pdos = if voltage_mv == 5_000 {
            vec![fixed(5_000, current_ma)]
        } else {
            vec![fixed(5_000, 3_000), fixed(voltage_mv, current_ma)]
        };
        contract_from(role, voltage_mv, current_ma, pdos)
    }

    fn fixed(voltage_mv: u32, max_current_ma: u32) -> Pdo {
        Pdo::Fixed {
            voltage_mv,
            max_current_ma,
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
        let display = device("Display 27", usb4(Some(Usb4Protocol::Usb4), 2), 40_000);
        let hub = device("Display Hub", other(USB3), 10_000);
        let c = Card::new(
            &[&display, &hub],
            PowerReport::Known(&contract(PowerRole::Sink, 20_000, 4_500)),
            Phase::Settled,
        );
        assert_eq!(
            text(&c),
            (
                "40 Gb/s",
                vec!["Display 27 · USB4 · 2 × 20 Gb/s", "Charging at 90 W"]
            )
        );
        assert_eq!(c.tone, Tone::Good);
    }

    #[test]
    fn thunderbolt_link_is_named_and_unknown_protocol_shows_lanes_only() {
        let tbt = device("Dock", usb4(Some(Usb4Protocol::Thunderbolt), 2), 40_000);
        let c = Card::new(&[&tbt], PowerReport::Missing, Phase::Settled);
        assert_eq!(c.lines, ["Dock · Thunderbolt · 2 × 20 Gb/s"]);
        let unknown = device("Dock", usb4(None, 1), 20_000);
        let c = Card::new(&[&unknown], PowerReport::Missing, Phase::Settled);
        assert_eq!(c.lines, ["Dock · 1 × 20 Gb/s"]);
    }

    #[test]
    fn long_lines_break_between_facts() {
        let dock = device(
            "Thunderbolt 4 Workstation Dock",
            usb4(Some(Usb4Protocol::Thunderbolt), 2),
            40_000,
        );
        let c = Card::new(&[&dock], PowerReport::Missing, Phase::Settled);
        assert_eq!(
            c.lines,
            [
                "Thunderbolt 4 Workstation Dock · Thunderbolt",
                "2 × 20 Gb/s"
            ]
        );
        let name = "An Unusually Long Device Name Over Forty-Four Characters";
        let drive = device(name, storage(USB3), 480);
        let c = Card::new(&[&drive], PowerReport::Missing, Phase::Settled);
        assert_eq!(c.lines, [name, "USB 3 drive on a USB 2.0 link"]);
    }

    #[test]
    fn a_card_logs_as_one_line_with_control_characters_escaped() {
        let card = Card {
            headline: "480 Mb/s".into(),
            lines: vec!["Stick\nport1: 90 W".into(), "Charging at 90 W".into()],
            tone: Tone::Warning,
        };
        assert_eq!(
            card.to_string(),
            "480 Mb/s | Stick\\nport1: 90 W | Charging at 90 W"
        );
    }

    #[test]
    fn numbers_round_to_a_tenth_and_drop_a_zero_tenth() {
        assert_eq!(watts(90_000), "90 W");
        assert_eq!(watts(7_500), "7.5 W");
        assert_eq!(watts(19_980), "20 W");
        assert_eq!(watts(15_030), "15 W");
        assert_eq!(watts(27_960), "28 W");
        assert_eq!(link_speed(1_500), "1.5 Mb/s");
    }

    #[test]
    fn fast_drive_shows_its_name() {
        let drive = device("Pocket SSD", storage(USB3), 10_000);
        let c = Card::new(&[&drive], PowerReport::Missing, Phase::Settled);
        assert_eq!(text(&c), ("10 Gb/s", vec!["Pocket SSD"]));
        assert_eq!(c.tone, Tone::Good);
    }

    #[test]
    fn slow_usb2_drive_names_its_usb_version() {
        let drive = device("Backup Stick", storage(USB2), 480);
        let c = Card::new(&[&drive], PowerReport::Missing, Phase::Settled);
        assert_eq!(text(&c), ("480 Mb/s", vec!["Backup Stick · USB 2.0"]));
        assert_eq!(c.tone, Tone::Warning);
    }

    #[test]
    fn full_speed_drive_is_usb_1_1() {
        let drive = device("Old Stick", storage(USB2), 12);
        let c = Card::new(&[&drive], PowerReport::Missing, Phase::Settled);
        assert_eq!(text(&c), ("12 Mb/s", vec!["Old Stick · USB 1.1"]));
    }

    #[test]
    fn usb3_drive_on_a_usb2_link_is_held_back() {
        let drive = device("Pocket SSD", storage(USB3), 480);
        let c = Card::new(&[&drive], PowerReport::Missing, Phase::Settled);
        assert_eq!(
            text(&c),
            (
                "480 Mb/s",
                vec!["Pocket SSD · USB 3 drive on a USB 2.0 link"]
            )
        );
        assert_eq!(c.tone, Tone::Warning);
    }

    #[test]
    fn usb3_device_on_a_usb2_link_is_held_back_but_a_slow_usb2_one_is_fine() {
        let lan = device("2.5G LAN", other(USB3), 480);
        let c = Card::new(&[&lan], PowerReport::Missing, Phase::Settled);
        assert_eq!(
            text(&c),
            (
                "480 Mb/s",
                vec!["2.5G LAN · USB 3 device on a USB 2.0 link"]
            )
        );
        assert_eq!(c.tone, Tone::Warning);
        let mouse = device("Mouse", other(USB2), 12);
        let c = Card::new(&[&mouse], PowerReport::Missing, Phase::Settled);
        assert_eq!((text(&c), c.tone), (("12 Mb/s", vec!["Mouse"]), Tone::Good));
    }

    #[test]
    fn the_link_at_the_plug_heads_the_card_and_a_slow_drive_behind_it_is_named() {
        let hub = device("Dock", other(USB3), 10_000);
        let drive = device("Backup Stick", behind_hub(storage(USB2)), 480);
        let c = Card::new(&[&hub, &drive], PowerReport::Missing, Phase::Settled);
        assert_eq!(
            text(&c),
            ("10 Gb/s", vec!["Dock", "Backup Stick · USB 2.0"])
        );
        assert_eq!(c.tone, Tone::Warning);
    }

    #[test]
    fn an_empty_card_reader_in_a_dock_is_not_shown() {
        let hub = device("Dock", other(USB3), 10_000);
        let reader = device(
            "SD Reader",
            behind_hub(usb(UsbClass::Storage(Medium::Empty), USB2)),
            480,
        );
        let c = Card::new(&[&hub, &reader], PowerReport::Missing, Phase::Settled);
        assert_eq!((text(&c), c.tone), (("10 Gb/s", vec!["Dock"]), Tone::Good));
    }

    #[test]
    fn a_fast_drive_behind_the_plug_is_not_named() {
        let hub = device("Dock", other(USB3), 10_000);
        let ssd = device("Pocket SSD", behind_hub(storage(USB3)), 5_000);
        let c = Card::new(&[&hub, &ssd], PowerReport::Missing, Phase::Settled);
        assert_eq!(text(&c), ("10 Gb/s", vec!["Dock"]));
    }

    #[test]
    fn the_slowest_drive_with_a_medium_is_named() {
        let hub = device("Dock", other(USB3), 10_000);
        let a = device("Stick", behind_hub(storage(USB2)), 480);
        let b = device("Old Stick", behind_hub(storage(USB2)), 12);
        let c = Card::new(&[&hub, &a, &b], PowerReport::Missing, Phase::Settled);
        assert_eq!(text(&c), ("10 Gb/s", vec!["Dock", "Old Stick · USB 1.1"]));
    }

    #[test]
    fn usb4_link_beats_the_usb_devices_tunnelled_through_it() {
        let display = device("Display 27", usb4(Some(Usb4Protocol::Usb4), 2), 40_000);
        let hub = device("Display Hub", other(USB3), 10_000);
        assert_eq!(
            Card::new(&[&hub, &display], PowerReport::Missing, Phase::Settled).headline,
            "40 Gb/s"
        );
    }

    #[test]
    fn fastest_other_device_is_the_headline() {
        let mouse = device("Mouse", other(USB2), 12);
        let lan = device("2.5G LAN", other(USB3), 5_000);
        let c = Card::new(&[&mouse, &lan], PowerReport::Missing, Phase::Settled);
        assert_eq!(text(&c), ("5 Gb/s", vec!["2.5G LAN"]));
    }

    #[test]
    fn low_speed_device_shows_its_fraction() {
        let keyboard = Device {
            name: "Keyboard".into(),
            kind: DeviceKind::Usb {
                class: UsbClass::Other,
                capability: USB2,
                position: UsbPosition::RootPort,
                link_kbps: 1_500,
            },
            linked_port: None,
        };
        assert_eq!(
            Card::new(&[&keyboard], PowerReport::Missing, Phase::Settled).headline,
            "1.5 Mb/s"
        );
    }

    #[test]
    fn charger_that_offers_more_than_the_contract_says_so() {
        let pdos = vec![fixed(5_000, 3_000), fixed(20_000, 5_000)];
        let report = contract_from(PowerRole::Sink, 20_000, 3_000, pdos);
        let c = Card::new(&[], PowerReport::Known(&report), Phase::Settled);
        assert_eq!(text(&c), ("60 W", vec!["USB-PD charger, up to 100 W"]));
        let dock = device("Dock", other(USB3), 10_000);
        let c = Card::new(&[&dock], PowerReport::Known(&report), Phase::Settled);
        assert_eq!(
            text(&c),
            (
                "10 Gb/s",
                vec!["Dock", "Charging at 60 W, charger up to 100 W"]
            )
        );
    }

    #[test]
    fn charger_at_its_best_offer_shows_no_headroom() {
        let pdos = vec![fixed(5_000, 3_000), fixed(20_000, 4_500)];
        let report = contract_from(PowerRole::Sink, 20_000, 4_500, pdos);
        let c = Card::new(&[], PowerReport::Known(&report), Phase::Settled);
        assert_eq!(text(&c), ("90 W", vec!["USB-PD charger"]));
    }

    #[test]
    fn pd_contract_is_believed_while_detecting() {
        let c = Card::new(
            &[],
            PowerReport::Known(&contract(PowerRole::Sink, 20_000, 3_250)),
            Phase::Detecting,
        );
        assert_eq!(text(&c), ("65 W", vec!["USB-PD charger"]));
    }

    #[test]
    fn powering_a_phone_over_pd_shows_no_headroom_of_our_own() {
        let pdos = vec![fixed(5_000, 3_000), fixed(20_000, 3_250)];
        let report = contract_from(PowerRole::Source, 5_000, 1_500, pdos);
        let c = Card::new(&[], PowerReport::Known(&report), Phase::Settled);
        assert_eq!(text(&c), ("7.5 W", vec!["Powering the device"]));
    }

    #[test]
    fn five_volt_level_waits_until_settled() {
        let report = no_pd(PowerRole::Sink, NonPdMode::TypeC3_0A);
        assert_eq!(
            Card::new(&[], PowerReport::Known(&report), Phase::Detecting).headline,
            "Detecting …"
        );
        let settled = Card::new(&[], PowerReport::Known(&report), Phase::Settled);
        assert_eq!(text(&settled), ("15 W", vec!["Slow charger, no USB-PD"]));
        assert_eq!(settled.tone, Tone::Warning);
    }

    #[test]
    fn default_usb_power_has_no_wattage() {
        let c = Card::new(
            &[],
            PowerReport::Known(&no_pd(PowerRole::Sink, NonPdMode::Default)),
            Phase::Settled,
        );
        assert_eq!(c.headline, "5 V");
    }

    #[test]
    fn nothing_known_says_detecting_then_no_data() {
        let detecting = Card::new(&[], PowerReport::Missing, Phase::Detecting);
        assert_eq!(text(&detecting), ("Detecting …", vec![]));
        let settled = Card::new(&[], PowerReport::Missing, Phase::Settled);
        assert_eq!(text(&settled), ("No data", vec!["No data device detected"]));
    }

    #[test]
    fn missing_helper_is_named_once_settled() {
        assert_eq!(
            Card::new(&[], PowerReport::HelperNotRunning, Phase::Detecting).headline,
            "Detecting …"
        );
        let c = Card::new(&[], PowerReport::HelperNotRunning, Phase::Settled);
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
                Card::new(&[], PowerReport::Known(&power), Phase::Settled).headline,
                "No data"
            );
        }
    }
}

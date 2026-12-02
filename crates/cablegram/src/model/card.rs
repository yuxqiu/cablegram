//! What the cards say. The rules follow CablePeek (`Hardware.swift`,
//! `PortState.speedText` / `detail` / `verdict`), adapted to what Linux
//! exposes: no cable e-marker, and USB4 links reported separately from the
//! USB devices tunnelled through them.
//!
//! Each card is about one device and shows that device's own link.
//! A receptacle shows its own card, about the device at it
//! (`device_at_receptacle`): a Type-C port's card (`port_card`) with the
//! port's power, or the power alone with no data device, and a USB
//! socket's (`socket_card`); and a card for each other device on it that
//! `gets_card` picks (`device_cards`).

use std::collections::BTreeMap;
use std::fmt;
use std::time::Instant;

use cablegram_report::PortPower;
use ucsi::{NonPdMode, Pdo, PowerRole};

use crate::model::inventory::PowerReport;
use crate::model::observation::{
    Attachment, Device, DeviceId, DeviceKind, Medium, RootPort, Usb4Link, Usb4Protocol, UsbAccess,
    UsbCapability, UsbClass,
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
    /// No power data, or power drawn from this machine without USB-PD.
    Neutral,
}

/// Whether USB-PD may still start on the port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsbPdPhase {
    /// The plug is younger than the spec's limit for a USB-PD source to
    /// wait for an answer (`tracker::NEGOTIATION_LIMIT`), so a port without
    /// a USB-PD contract may still get one, `until` then.
    Negotiating { until: Instant },
    /// USB-PD can no longer start: what the power report says stays.
    UsbPdOver,
}

/// What a receptacle's own card shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnCard {
    Shows(Card),
    /// The Type-C port's card would show power without USB-PD while USB-PD
    /// may still start, `until` then (`port_card`).
    AwaitsUsbPd {
        until: Instant,
    },
}

/// The Type-C port's card, given `devices`, the devices on the port: the
/// device at the port (`device_at_receptacle`) with the port's power when
/// this machine charges from it, or, with no data device, the power alone.
/// While USB-PD may still start (`UsbPdPhase::Negotiating`), a card whose power
/// USB-PD may still change awaits it instead: power this machine draws
/// without a contract, or a power-only card without one; a data device this
/// machine powers doesn't wait, as its card shows no power.
pub fn port_card(
    devices: &[(&DeviceId, &Device)],
    power: PowerReport<'_>,
    phase: UsbPdPhase,
) -> OwnCard {
    let power = PowerState::new(power);
    let device = device_at_receptacle(devices).map(|(_, device)| device);
    // Power without a USB-PD contract that USB-PD may still change: what
    // this machine draws, whether or not the card would draw a line for
    // it, and what it gives a device that only draws power, whose card is
    // that power alone. What it gives a data device isn't on its card.
    let awaits_usb_pd = match (device, power) {
        (_, PowerState::SlowCharging { .. }) | (None, PowerState::SlowPowering { .. }) => true,
        (Some(_), PowerState::SlowPowering { .. })
        | (
            _,
            PowerState::PdCharging(_)
            | PowerState::PdPowering { .. }
            | PowerState::HelperNotRunning
            | PowerState::NoReport,
        ) => false,
    };
    match (phase, device) {
        (UsbPdPhase::Negotiating { until }, _) if awaits_usb_pd => OwnCard::AwaitsUsbPd { until },
        (_, Some(device)) => OwnCard::Shows(device_card(device, power.charging())),
        (_, None) => OwnCard::Shows(power.render()),
    }
}

/// The card of `device`, the device at a USB socket
/// (`device_at_receptacle`), with no power, which a USB socket doesn't
/// report.
pub fn socket_card(device: &Device) -> Card {
    device_card(device, None)
}

/// The cards of the other devices on the receptacle, by device: one for
/// each device besides the device at it that `gets_card` picks. A device
/// without one, such as a card reader whose medium came out, isn't there.
pub fn device_cards(devices: &[(&DeviceId, &Device)]) -> BTreeMap<DeviceId, Card> {
    let at_receptacle = device_at_receptacle(devices).map(|(id, _)| id);
    let superspeed = reaches_superspeed(devices);
    devices
        .iter()
        .filter(|(id, device)| Some(*id) != at_receptacle && gets_card(device, superspeed))
        .map(|(id, device)| ((*id).clone(), device_card(device, None)))
        .collect()
}

/// The device whose card is the receptacle's: the USB4 router if there is
/// one (it carries every tunnelled USB device), else the fastest USB device
/// on a root-hub port that the kernel has authorized, else the fastest
/// blocked one. A USB 3 hub's two halves are both on root-hub ports; the
/// working, faster one stands for the hub, and the other is a hub, which
/// `gets_card` leaves out, so the hub shows as one card. `None` when the
/// receptacle has no data device.
pub fn device_at_receptacle<'a>(
    devices: &[(&'a DeviceId, &'a Device)],
) -> Option<(&'a DeviceId, &'a Device)> {
    let fastest = |keep: fn(&Device) -> bool| {
        devices
            .iter()
            .copied()
            .filter(|(_, d)| keep(d))
            .max_by_key(|(_, d)| d.link_kbps())
    };
    fastest(|d| matches!(d.kind, DeviceKind::Usb4(_)))
        .or_else(|| fastest(|d| on_root_hub_port(d) && is_authorized_usb(d)))
        .or_else(|| fastest(on_root_hub_port))
}

/// Whether any authorized USB device on the receptacle runs at SuperSpeed
/// or faster (`SLOW_LINK_KBPS` and up). When none does, the receptacle's
/// link itself is USB 2 for what can use it, as when a monitor gives all
/// four lanes to DisplayPort, or its hub's USB 3 half is blocked, and the
/// receptacle's card shows that with its headline.
fn reaches_superspeed(devices: &[(&DeviceId, &Device)]) -> bool {
    devices.iter().any(|(_, device)| {
        is_authorized_usb(device)
            && matches!(device.kind, DeviceKind::Usb { link_kbps, .. } if link_kbps >= SLOW_LINK_KBPS)
    })
}

/// A USB device on a root-hub port.
fn on_root_hub_port(device: &Device) -> bool {
    matches!(device.kind, DeviceKind::Usb { .. })
        && matches!(
            device.attachment,
            Attachment::Root(RootPort::RootHub { .. })
        )
}

/// A USB device the kernel has authorized.
fn is_authorized_usb(device: &Device) -> bool {
    matches!(
        device.kind,
        DeviceKind::Usb {
            access: UsbAccess::Authorized(_),
            ..
        }
    )
}

/// Whether a device on the receptacle, other than the device at it (whose
/// card is the receptacle's), gets a card of its own. It does when
/// it is something the user waits on or can fix:
/// - a drive holding a medium;
/// - a device held back to a slower link than it supports, when the hold
///   is its own: its own socket or cable holds it back, which another
///   socket or cable can fix. A part built into its dock or monitor, or
///   anything on a receptacle that doesn't reach SuperSpeed as a whole
///   (`receptacle_reaches_superspeed`),
///   is held back by its dock or the receptacle instead;
/// - a device the kernel hasn't authorized, which the user can allow,
///   unless it is a part built into its dock or monitor: the user didn't
///   plug it in, and a system that keeps it blocked would show its card on
///   every plug.
///
/// Everything else (input devices, audio, cameras, network, billboard,
/// hubs, blocked or not, an empty card reader) gets none. A USB4 router is
/// always the device at its port: only routers one cable away are read.
fn gets_card(device: &Device, receptacle_reaches_superspeed: bool) -> bool {
    let DeviceKind::Usb { access, .. } = device.kind else {
        return false;
    };
    let built_in = matches!(
        device.attachment,
        Attachment::BehindHub { built_in: true, .. }
    );
    match access {
        UsbAccess::Authorized(UsbClass::Hub) | UsbAccess::Blocked { hub: true } => false,
        UsbAccess::Authorized(UsbClass::Storage(Medium::Inserted)) => true,
        UsbAccess::Blocked { hub: false } => !built_in,
        UsbAccess::Authorized(_) => {
            let held_back = matches!(slow_link(device), Some(SlowLink::HeldBack { .. }));
            held_back && !built_in && receptacle_reaches_superspeed
        }
    }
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
    /// The kernel hasn't authorized the device: nothing else about it
    /// matters until the user allows it.
    NotAuthorized,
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

/// What the card says about a device's link: that it isn't authorized, a
/// slow link worth a warning (`slow_link`), or a USB4 link's protocol and
/// lanes.
fn link_fact(device: &Device) -> Option<LinkFact> {
    match device.kind {
        DeviceKind::Usb {
            access: UsbAccess::Blocked { .. },
            ..
        } => Some(LinkFact::NotAuthorized),
        DeviceKind::Usb { .. } => slow_link(device).map(LinkFact::Slow),
        DeviceKind::Usb4(link) => Some(LinkFact::Usb4(link)),
    }
}

/// A USB link below `SLOW_LINK_KBPS` that is worth a warning: storage, or
/// a SuperSpeed device held back. A slow mouse is normal, and a blocked
/// device's link isn't in use.
fn slow_link(device: &Device) -> Option<SlowLink> {
    let DeviceKind::Usb {
        access: UsbAccess::Authorized(class),
        capability,
        link_kbps,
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
        (UsbCapability::Usb2, UsbClass::Hub | UsbClass::Other) => None,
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

/// A card about `device`, headed by its own link speed: its name and link
/// facts, then `charging` on a line of its own.
fn device_card(device: &Device, charging: Option<Charging>) -> Card {
    let link = link_fact(device);
    let tone = match link {
        Some(LinkFact::NotAuthorized | LinkFact::Slow(_)) => Tone::Warning,
        Some(LinkFact::Usb4(_)) | None => Tone::Good,
    };
    let device_parts =
        std::iter::once(device.name.clone()).chain(link.iter().flat_map(LinkFact::parts));
    let power_parts = charging.iter().map(Charging::text);
    Card {
        headline: link_speed(device.link_kbps()),
        lines: [pack_lines(device_parts), pack_lines(power_parts)].concat(),
        tone,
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
                    UsbClass::Hub => "hub",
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
            LinkFact::NotAuthorized => vec!["blocked (not authorized)".into()],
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
#[derive(Clone, Copy)]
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
    HelperNotRunning,
    /// The helper has nothing to show: no report yet, a stale one, or an
    /// error it logged.
    NoReport,
}

impl PowerState {
    fn new(report: PowerReport<'_>) -> Self {
        match report {
            PowerReport::Known(PortPower::Contract { role, contract }) => {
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
            PowerReport::HelperNotRunning => PowerState::HelperNotRunning,
            PowerReport::Known(PortPower::NoPowerDelivery { role, mode }) => {
                let mw = five_volt_power_mw(*mode);
                match role {
                    PowerRole::Sink => PowerState::SlowCharging { mw },
                    PowerRole::Source => PowerState::SlowPowering { mw },
                }
            }
            PowerReport::Missing
            | PowerReport::Known(PortPower::Disconnected | PortPower::Error { .. }) => {
                PowerState::NoReport
            }
        }
    }

    /// The card when no data device is on the port: a charger, or a device
    /// that only draws power.
    fn render(&self) -> Card {
        let five_volts = |mw: Option<u32>| mw.map_or_else(|| "5 V".into(), watts);
        let (headline, line, tone) = match *self {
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
            PowerState::SlowCharging { mw: None }
            | PowerState::PdPowering { .. }
            | PowerState::SlowPowering { .. }
            | PowerState::HelperNotRunning
            | PowerState::NoReport => None,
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
mod tests;

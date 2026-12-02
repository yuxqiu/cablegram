use super::*;
use ucsi::{PdContract, SourcePdos};

const USB2: UsbCapability = UsbCapability::Usb2;
const USB3: UsbCapability = UsbCapability::SuperSpeed;

/// A device on a root-hub port, on a link of `link_mbps`; a USB4 kind
/// must already carry lanes that add up to it.
fn device(name: &str, kind: DeviceKind, link_mbps: u32) -> Device {
    let kind = match kind {
        DeviceKind::Usb {
            access, capability, ..
        } => DeviceKind::Usb {
            access,
            capability,
            link_kbps: link_mbps * 1000,
        },
        DeviceKind::Usb4(link) => {
            assert_eq!(link.lanes * link.lane_kbps, link_mbps * 1000);
            DeviceKind::Usb4(link)
        }
    };
    let attachment = match kind {
        DeviceKind::Usb { .. } => at_root_hub_port(),
        DeviceKind::Usb4(_) => {
            Attachment::Root(crate::model::observation::RootPort::Usb4 { linked_port: None })
        }
    };
    Device {
        name: name.into(),
        kind,
        attachment,
    }
}

/// On a root-hub port of a USB socket, with no kernel link.
fn at_root_hub_port() -> Attachment {
    Attachment::Root(crate::model::observation::RootPort::RootHub {
        linked_port: None,
        socket: crate::model::observation::UsbSocket("usb2-port1".into()),
    })
}

/// `device`, plugged into a hub.
fn behind_hub(device: Device) -> Device {
    in_hub(device, false)
}

/// `device`, built into a dock or monitor: its hub marks the port fixed.
fn built_in(device: Device) -> Device {
    in_hub(device, true)
}

fn in_hub(device: Device, built_in: bool) -> Device {
    Device {
        attachment: Attachment::BehindHub {
            root: DeviceId::Usb {
                bus_port: "2-3".into(),
            },
            built_in,
        },
        ..device
    }
}

/// A drive with a medium.
fn storage(capability: UsbCapability) -> DeviceKind {
    usb(UsbClass::Storage(Medium::Inserted), capability)
}

/// Any other USB device.
fn other(capability: UsbCapability) -> DeviceKind {
    usb(UsbClass::Other, capability)
}

fn hub(capability: UsbCapability) -> DeviceKind {
    usb(UsbClass::Hub, capability)
}

fn usb(class: UsbClass, capability: UsbCapability) -> DeviceKind {
    usb_with(UsbAccess::Authorized(class), capability)
}

/// A device the kernel hasn't authorized; `hub` from its descriptor.
fn blocked(hub: bool, capability: UsbCapability) -> DeviceKind {
    usb_with(UsbAccess::Blocked { hub }, capability)
}

fn usb_with(access: UsbAccess, capability: UsbCapability) -> DeviceKind {
    DeviceKind::Usb {
        access,
        capability,
        // Set by `device`.
        link_kbps: 0,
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

/// USB-PD may still start, for a while.
fn negotiating() -> UsbPdPhase {
    UsbPdPhase::Negotiating {
        until: std::time::Instant::now() + std::time::Duration::from_secs(5),
    }
}

/// The port's card for a port with `devices` on it, `None` while it waits
/// for USB-PD.
fn try_port_card(devices: &[&Device], power: PowerReport<'_>, phase: UsbPdPhase) -> Option<Card> {
    let ids = ids(devices);
    match super::port_card(&with_ids(&ids, devices), power, phase) {
        OwnCard::Shows(card) => Some(card),
        OwnCard::AwaitsUsbPd { .. } => None,
    }
}

/// The port's card for a port with `devices` on it, which must have one.
fn port_card(devices: &[&Device], power: PowerReport<'_>, phase: UsbPdPhase) -> Card {
    try_port_card(devices, power, phase).expect("a card")
}

/// Made-up ids for `devices`, in order.
fn ids(devices: &[&Device]) -> Vec<DeviceId> {
    (0..devices.len())
        .map(|i| DeviceId::Usb {
            bus_port: format!("2-{}", i + 1),
        })
        .collect()
}

fn with_ids<'a>(ids: &'a [DeviceId], devices: &[&'a Device]) -> Vec<(&'a DeviceId, &'a Device)> {
    ids.iter().zip(devices.iter().copied()).collect()
}

#[test]
fn usb4_display_that_charges() {
    let display = device("Display 27", usb4(Some(Usb4Protocol::Usb4), 2), 40_000);
    let hub = device("Display Hub", hub(USB3), 10_000);
    let c = port_card(
        &[&display, &hub],
        PowerReport::Known(&contract(PowerRole::Sink, 20_000, 4_500)),
        UsbPdPhase::UsbPdOver,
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
    let c = port_card(&[&tbt], PowerReport::Missing, UsbPdPhase::UsbPdOver);
    assert_eq!(c.lines, ["Dock · Thunderbolt · 2 × 20 Gb/s"]);
    let unknown = device("Dock", usb4(None, 1), 20_000);
    let c = port_card(&[&unknown], PowerReport::Missing, UsbPdPhase::UsbPdOver);
    assert_eq!(c.lines, ["Dock · 1 × 20 Gb/s"]);
}

#[test]
fn long_lines_break_between_facts() {
    let dock = device(
        "Thunderbolt 4 Workstation Dock",
        usb4(Some(Usb4Protocol::Thunderbolt), 2),
        40_000,
    );
    let c = port_card(&[&dock], PowerReport::Missing, UsbPdPhase::UsbPdOver);
    assert_eq!(
        c.lines,
        [
            "Thunderbolt 4 Workstation Dock · Thunderbolt",
            "2 × 20 Gb/s"
        ]
    );
    let name = "An Unusually Long Device Name Over Forty-Four Characters";
    let drive = device(name, storage(USB3), 480);
    let c = port_card(&[&drive], PowerReport::Missing, UsbPdPhase::UsbPdOver);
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
    let c = port_card(&[&drive], PowerReport::Missing, UsbPdPhase::UsbPdOver);
    assert_eq!(text(&c), ("10 Gb/s", vec!["Pocket SSD"]));
    assert_eq!(c.tone, Tone::Good);
}

#[test]
fn slow_usb2_drive_names_its_usb_version() {
    let drive = device("Backup Stick", storage(USB2), 480);
    let c = port_card(&[&drive], PowerReport::Missing, UsbPdPhase::UsbPdOver);
    assert_eq!(text(&c), ("480 Mb/s", vec!["Backup Stick · USB 2.0"]));
    assert_eq!(c.tone, Tone::Warning);
}

#[test]
fn full_speed_drive_is_usb_1_1() {
    let drive = device("Old Stick", storage(USB2), 12);
    let c = port_card(&[&drive], PowerReport::Missing, UsbPdPhase::UsbPdOver);
    assert_eq!(text(&c), ("12 Mb/s", vec!["Old Stick · USB 1.1"]));
}

#[test]
fn usb3_drive_on_a_usb2_link_is_held_back() {
    let drive = device("Pocket SSD", storage(USB3), 480);
    let c = port_card(&[&drive], PowerReport::Missing, UsbPdPhase::UsbPdOver);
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
    let c = port_card(&[&lan], PowerReport::Missing, UsbPdPhase::UsbPdOver);
    assert_eq!(
        text(&c),
        (
            "480 Mb/s",
            vec!["2.5G LAN · USB 3 device on a USB 2.0 link"]
        )
    );
    assert_eq!(c.tone, Tone::Warning);
    let mouse = device("Mouse", other(USB2), 12);
    let c = port_card(&[&mouse], PowerReport::Missing, UsbPdPhase::UsbPdOver);
    assert_eq!((text(&c), c.tone), (("12 Mb/s", vec!["Mouse"]), Tone::Good));
}

/// A device the kernel hasn't authorized (usbguard) says so, whatever its
/// link: it can't be used until the user allows it.
#[test]
fn a_blocked_device_says_it_is_not_authorized() {
    let hub = device("USB2.1 Hub", blocked(true, USB3), 480);
    let c = port_card(&[&hub], PowerReport::Missing, UsbPdPhase::UsbPdOver);
    assert_eq!(
        text(&c),
        ("480 Mb/s", vec!["USB2.1 Hub · blocked (not authorized)"])
    );
    assert_eq!(c.tone, Tone::Warning);
}

/// The cards a settled port with `devices` on it shows, in order: the
/// port's card, then the other devices' cards.
fn cards(devices: &[&Device], power: PowerReport<'_>) -> Vec<Card> {
    let ids = ids(devices);
    let devices = with_ids(&ids, devices);
    let own = match super::port_card(&devices, power, UsbPdPhase::UsbPdOver) {
        OwnCard::Shows(card) => card,
        OwnCard::AwaitsUsbPd { .. } => panic!("a settled port's card awaits nothing"),
    };
    std::iter::once(own)
        .chain(device_cards(&devices).into_values())
        .collect()
}

#[test]
fn a_charging_usb_c_monitor_with_a_hub_is_one_card() {
    // Its hub's two halves, then what sits behind them.
    let hub3 = device("Monitor Hub", hub(USB3), 10_000);
    let hub2 = device("Monitor Hub", hub(USB2), 480);
    let controls = behind_hub(device("Monitor Controls", other(USB2), 12));
    let audio = behind_hub(device("Monitor Audio", other(USB2), 12));
    let billboard = behind_hub(device("Billboard", other(USB2), 12));
    let webcam = behind_hub(device("Monitor Camera", other(USB2), 480));
    let report = contract(PowerRole::Sink, 20_000, 3_250);
    let shown = cards(
        &[&hub2, &controls, &audio, &hub3, &billboard, &webcam],
        PowerReport::Known(&report),
    );
    let shown: Vec<_> = shown.iter().map(text).collect();
    assert_eq!(
        shown,
        [("10 Gb/s", vec!["Monitor Hub", "Charging at 65 W"])]
    );
}

#[test]
fn a_dock_with_an_ssd_is_two_cards_each_with_its_own_link() {
    let dock = device("Dock", hub(USB3), 5_000);
    let ssd = behind_hub(device("Pocket SSD", storage(USB3), 10_000));
    let shown = cards(&[&ssd, &dock], PowerReport::Missing);
    let shown: Vec<_> = shown.iter().map(|c| (text(c), c.tone)).collect();
    // The SSD is faster than the dock's link, but the dock is at the
    // port: each card shows its own device's link.
    assert_eq!(
        shown,
        [
            (("5 Gb/s", vec!["Dock"]), Tone::Good),
            (("10 Gb/s", vec!["Pocket SSD"]), Tone::Good),
        ]
    );
}

/// The headlines and lines of the cards a settled port with `devices` shows.
fn shown(devices: &[&Device]) -> Vec<(String, Vec<String>)> {
    cards(devices, PowerReport::Missing)
        .into_iter()
        .map(|c| (c.headline, c.lines))
        .collect()
}

fn texts(cards: &[(&str, &[&str])]) -> Vec<(String, Vec<String>)> {
    cards
        .iter()
        .map(|(h, lines)| (h.to_string(), lines.iter().map(|l| l.to_string()).collect()))
        .collect()
}

#[test]
fn a_monitor_hub_at_usb_2_holds_back_its_built_in_usb_3_parts_without_a_card_each() {
    // DisplayPort has all four lanes: only the hub's USB 2 half is there.
    let hub = device("Monitor Hub", hub(USB3), 480);
    let webcam = built_in(device("Monitor Camera", other(USB3), 480));
    let audio = built_in(device("Monitor Audio", other(USB2), 12));
    let controls = built_in(device("Monitor Controls", other(USB2), 12));
    // A USB 3 device plugged into it is held back by the port, too.
    let lan = behind_hub(device("2.5G LAN", other(USB3), 480));
    assert_eq!(
        shown(&[&hub, &webcam, &audio, &controls, &lan]),
        texts(&[("480 Mb/s", &["Monitor Hub · USB 3 hub on a USB 2.0 link"])])
    );
}

#[test]
fn a_network_adapter_in_a_usb_3_dock_gets_a_card_only_when_its_own_link_holds_it_back() {
    let dock = device("Dock", hub(USB3), 10_000);
    let fast = behind_hub(device("2.5G LAN", other(USB3), 5_000));
    assert_eq!(shown(&[&dock, &fast]), texts(&[("10 Gb/s", &["Dock"])]));
    let slow = behind_hub(device("2.5G LAN", other(USB3), 480));
    assert_eq!(
        shown(&[&dock, &slow]),
        texts(&[
            ("10 Gb/s", &["Dock"]),
            ("480 Mb/s", &["2.5G LAN · USB 3 device on a USB 2.0 link"]),
        ])
    );
    // The dock's own adapter, wired to its USB 2 hub, is the dock's design.
    let wired = built_in(device("2.5G LAN", other(USB3), 480));
    assert_eq!(shown(&[&dock, &wired]), texts(&[("10 Gb/s", &["Dock"])]));
}

#[test]
fn a_stick_in_a_monitors_usb_2_hub_gets_a_card() {
    let hub = device("Monitor Hub", hub(USB2), 480);
    let stick = behind_hub(device("Backup Stick", storage(USB2), 480));
    assert_eq!(
        shown(&[&hub, &stick]),
        texts(&[
            ("480 Mb/s", &["Monitor Hub"]),
            ("480 Mb/s", &["Backup Stick · USB 2.0"]),
        ])
    );
}

/// A USB 3 hub is two devices, one per bus. With one half blocked, the
/// card is the working half's; with both, one card says it is blocked.
#[test]
fn a_usb_3_hub_with_a_blocked_half_is_one_card() {
    let usb3_half = device("Monitor Hub", hub(USB3), 10_000);
    let usb2_half = device("USB2.1 Hub", blocked(true, USB3), 480);
    assert_eq!(
        shown(&[&usb3_half, &usb2_half]),
        texts(&[("10 Gb/s", &["Monitor Hub"])])
    );
    // The working half, whichever bus it is on.
    let blocked_usb3_half = device("Monitor Hub", blocked(true, USB3), 10_000);
    let working_usb2_half = device("USB2.1 Hub", hub(USB3), 480);
    assert_eq!(
        shown(&[&blocked_usb3_half, &working_usb2_half]),
        texts(&[("480 Mb/s", &["USB2.1 Hub · USB 3 hub on a USB 2.0 link"])])
    );
    let both_blocked = device("Monitor Hub", blocked(true, USB3), 10_000);
    assert_eq!(
        shown(&[&both_blocked, &usb2_half]),
        texts(&[("10 Gb/s", &["Monitor Hub · blocked (not authorized)"])])
    );
}

#[test]
fn a_blocked_device_behind_a_hub_gets_a_card() {
    let hub = device("Monitor Hub", hub(USB2), 480);
    let stick = behind_hub(device("Backup Stick", blocked(false, USB2), 480));
    assert_eq!(
        shown(&[&hub, &stick]),
        texts(&[
            ("480 Mb/s", &["Monitor Hub"]),
            ("480 Mb/s", &["Backup Stick · blocked (not authorized)"]),
        ])
    );
}

/// A part built into a dock or monitor that the system keeps blocked, such
/// as a monitor's Ethernet adapter under usbguard, isn't something the user
/// plugged in: no card, on every plug of the monitor.
#[test]
fn a_blocked_part_built_into_a_dock_gets_no_card() {
    let hub = device("Monitor Hub", hub(USB3), 10_000);
    let lan = built_in(device("2.5G LAN", blocked(false, USB3), 5_000));
    assert_eq!(
        shown(&[&hub, &lan]),
        texts(&[("10 Gb/s", &["Monitor Hub"])])
    );
}

#[test]
fn a_built_in_card_reader_with_a_card_in_it_gets_a_card() {
    let dock = device("Dock", hub(USB3), 10_000);
    let reader = built_in(device("SD Reader", storage(USB2), 480));
    assert_eq!(
        shown(&[&dock, &reader]),
        texts(&[
            ("10 Gb/s", &["Dock"]),
            ("480 Mb/s", &["SD Reader · USB 2.0"]),
        ])
    );
}

#[test]
fn a_device_behind_a_hub_gets_a_card_when_it_has_a_medium_or_is_held_back() {
    let cases = [
        (device("Backup Stick", storage(USB2), 480), true),
        (device("Pocket SSD", storage(USB3), 5_000), true),
        (
            device(
                "SD Reader",
                usb(UsbClass::Storage(Medium::Empty), USB2),
                480,
            ),
            false,
        ),
        (
            device(
                "SD Reader",
                usb(UsbClass::Storage(Medium::Empty), USB3),
                480,
            ),
            true,
        ),
        (device("2.5G LAN", other(USB3), 480), true),
        (device("2.5G LAN", other(USB3), 5_000), false),
        (device("Keyboard", other(USB2), 12), false),
        (device("Webcam", other(USB2), 480), false),
        (device("Hub", hub(USB3), 480), false),
        (device("Hub", hub(USB2), 480), false),
    ];
    let dock = device("Dock", hub(USB3), 10_000);
    for (d, expected) in cases {
        let d = behind_hub(d);
        let shown = cards(&[&dock, &d], PowerReport::Missing);
        // The dock's card, and the device's when it gets one.
        assert_eq!(shown.len(), if expected { 2 } else { 1 }, "{d:?}");
    }
}

#[test]
fn a_device_card_shows_its_own_link_and_never_the_ports_power() {
    let stick = behind_hub(device("Backup Stick", storage(USB2), 480));
    let report = contract(PowerRole::Sink, 20_000, 4_500);
    let monitor = device("Monitor Hub", hub(USB3), 10_000);
    let shown = cards(&[&monitor, &stick], PowerReport::Known(&report));
    let shown: Vec<_> = shown.iter().map(|c| (text(c), c.tone)).collect();
    assert_eq!(
        shown,
        [
            (
                ("10 Gb/s", vec!["Monitor Hub", "Charging at 90 W"]),
                Tone::Good
            ),
            (("480 Mb/s", vec!["Backup Stick · USB 2.0"]), Tone::Warning),
        ]
    );
}

#[test]
fn a_hub_held_back_at_the_port_says_so() {
    let dock = device("Dock", hub(USB3), 480);
    let c = port_card(&[&dock], PowerReport::Missing, UsbPdPhase::UsbPdOver);
    assert_eq!(
        (text(&c), c.tone),
        (
            ("480 Mb/s", vec!["Dock · USB 3 hub on a USB 2.0 link"]),
            Tone::Warning
        )
    );
}

#[test]
fn usb4_link_beats_the_usb_devices_tunnelled_through_it() {
    let display = device("Display 27", usb4(Some(Usb4Protocol::Usb4), 2), 40_000);
    let hub = device("Display Hub", hub(USB3), 10_000);
    assert_eq!(
        port_card(
            &[&hub, &display],
            PowerReport::Missing,
            UsbPdPhase::UsbPdOver
        )
        .headline,
        "40 Gb/s"
    );
}

#[test]
fn fastest_root_port_device_is_the_headline() {
    let mouse = device("Mouse", other(USB2), 12);
    let lan = device("2.5G LAN", other(USB3), 5_000);
    let c = port_card(&[&mouse, &lan], PowerReport::Missing, UsbPdPhase::UsbPdOver);
    assert_eq!(text(&c), ("5 Gb/s", vec!["2.5G LAN"]));
}

#[test]
fn low_speed_device_shows_its_fraction() {
    let keyboard = Device {
        name: "Keyboard".into(),
        kind: DeviceKind::Usb {
            access: UsbAccess::Authorized(UsbClass::Other),
            capability: USB2,
            link_kbps: 1_500,
        },
        attachment: at_root_hub_port(),
    };
    assert_eq!(
        port_card(&[&keyboard], PowerReport::Missing, UsbPdPhase::UsbPdOver).headline,
        "1.5 Mb/s"
    );
}

#[test]
fn charger_that_offers_more_than_the_contract_says_so() {
    let pdos = vec![fixed(5_000, 3_000), fixed(20_000, 5_000)];
    let report = contract_from(PowerRole::Sink, 20_000, 3_000, pdos);
    let c = port_card(&[], PowerReport::Known(&report), UsbPdPhase::UsbPdOver);
    assert_eq!(text(&c), ("60 W", vec!["USB-PD charger, up to 100 W"]));
    let dock = device("Dock", other(USB3), 10_000);
    let c = port_card(&[&dock], PowerReport::Known(&report), UsbPdPhase::UsbPdOver);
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
    let c = port_card(&[], PowerReport::Known(&report), UsbPdPhase::UsbPdOver);
    assert_eq!(text(&c), ("90 W", vec!["USB-PD charger"]));
}

#[test]
fn pd_contract_is_believed_while_negotiating() {
    let c = port_card(
        &[],
        PowerReport::Known(&contract(PowerRole::Sink, 20_000, 3_250)),
        negotiating(),
    );
    assert_eq!(text(&c), ("65 W", vec!["USB-PD charger"]));
}

#[test]
fn powering_a_phone_over_pd_shows_no_headroom_of_our_own() {
    let pdos = vec![fixed(5_000, 3_000), fixed(20_000, 3_250)];
    let report = contract_from(PowerRole::Source, 5_000, 1_500, pdos);
    let c = port_card(&[], PowerReport::Known(&report), UsbPdPhase::UsbPdOver);
    assert_eq!(text(&c), ("7.5 W", vec!["Powering the device"]));
}

#[test]
fn five_volt_level_waits_until_settled() {
    let report = no_pd(PowerRole::Sink, NonPdMode::TypeC3_0A);
    assert_eq!(
        try_port_card(&[], PowerReport::Known(&report), negotiating()),
        None
    );
    let settled = port_card(&[], PowerReport::Known(&report), UsbPdPhase::UsbPdOver);
    assert_eq!(text(&settled), ("15 W", vec!["Slow charger, no USB-PD"]));
    assert_eq!(settled.tone, Tone::Warning);
}

#[test]
fn default_usb_power_has_no_wattage() {
    let c = port_card(
        &[],
        PowerReport::Known(&no_pd(PowerRole::Sink, NonPdMode::Default)),
        UsbPdPhase::UsbPdOver,
    );
    assert_eq!(c.headline, "5 V");
}

#[test]
fn nothing_known_says_no_data() {
    for phase in [negotiating(), UsbPdPhase::UsbPdOver] {
        let c = port_card(&[], PowerReport::Missing, phase);
        assert_eq!(text(&c), ("No data", vec!["No data device detected"]));
    }
}

#[test]
fn missing_helper_is_named_at_once() {
    for phase in [negotiating(), UsbPdPhase::UsbPdOver] {
        let c = port_card(&[], PowerReport::HelperNotRunning, phase);
        assert_eq!(
            text(&c),
            ("No data", vec!["Power data needs cablegram-powerd"])
        );
    }
}

#[test]
fn a_data_device_waits_for_usb_pd_only_when_this_machine_draws_power() {
    let drive = device("SSD", storage(USB3), 10_000);
    // This machine powers the drive: its card shows no power, USB-PD or not.
    let powered = no_pd(PowerRole::Source, NonPdMode::Default);
    let c = port_card(&[&drive], PowerReport::Known(&powered), negotiating());
    assert_eq!(text(&c), ("10 Gb/s", vec!["SSD"]));
    // This machine draws 5 V from it at a known level, which USB-PD may
    // still raise.
    let charging = no_pd(PowerRole::Sink, NonPdMode::TypeC3_0A);
    let power = PowerReport::Known(&charging);
    assert_eq!(try_port_card(&[&drive], power, negotiating()), None);
    // At USB's default level too, though the card would draw no power line
    // for it: USB-PD may still add one.
    let default = no_pd(PowerRole::Sink, NonPdMode::Default);
    let power = PowerReport::Known(&default);
    assert_eq!(try_port_card(&[&drive], power, negotiating()), None);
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
            port_card(&[], PowerReport::Known(&power), UsbPdPhase::UsbPdOver).headline,
            "No data"
        );
    }
}

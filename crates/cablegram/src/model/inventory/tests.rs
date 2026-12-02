use super::*;
use crate::model::fixtures::*;

/// Where each device is placed, as "port0 2-3.1".
fn placed(inventory: &Inventory) -> Vec<String> {
    inventory
        .devices_by_receptacle()
        .into_iter()
        .flat_map(|(receptacle, devices)| {
            devices
                .into_iter()
                .map(move |(id, _)| format!("{receptacle} {id}"))
        })
        .collect()
}

/// Every plugged receptacle, by name.
fn plugged(inventory: &Inventory) -> Vec<String> {
    inventory.plugs().map(|(r, _)| r.to_string()).collect()
}

/// `obs` with the root device `bus_port` on the socket `name`.
fn on_socket(mut obs: Observation, bus_port: &str, name: &str) -> Observation {
    obs.devices
        .get_mut(&usb(bus_port))
        .expect("the root device")
        .attachment = Attachment::Root(crate::model::observation::RootPort::RootHub {
        linked_port: None,
        socket: UsbSocket(name.into()),
    });
    obs
}

#[test]
fn a_device_present_long_before_the_plug_stays_on_its_socket() {
    let t0 = Instant::now();
    let mut inventory = Inventory::new(reading(&[], &[]), t0);
    inventory.update(reading(&[], &[DRIVE]), t0);
    inventory.update(reading(&["port0"], &[DRIVE]), t0 + PLUG_LOOKBACK + ms(1));
    assert_eq!(placed(&inventory), ["usb2-port1 2-1"]);
}

#[test]
fn a_socket_is_plugged_while_it_holds_a_device_of_its_own() {
    let t0 = Instant::now();
    let mut inventory = Inventory::new(reading(&[], &[]), t0);
    assert!(inventory.update(reading(&[], &[HUB]), t0).is_empty());
    assert_eq!(plugged(&inventory), ["usb2-port3"]);
    let plug = inventory.plugs().next().map(|(_, p)| *p);
    assert_eq!(plug.and_then(|p| p.since()), Some(t0));
    // A stick into the hub is no new plug.
    inventory.update(reading(&[], &[HUB, STICK]), t0 + ms(60_000));
    assert_eq!(placed(&inventory), ["usb2-port3 2-3", "usb2-port3 2-3.1"]);
    let changes = inventory.update(reading(&[], &[]), t0 + ms(61_000));
    assert_eq!(changes, [Change::Unplugged(socket("2-3"))]);
    assert!(plugged(&inventory).is_empty());
}

#[test]
fn both_halves_of_a_usb_3_hub_are_one_socket() {
    // A USB 3 hub enumerates on the USB 2 bus (3-1) and on the USB 3
    // bus (2-1); the kernel pairs the two root-hub ports as peers.
    let half = |bus_port: &str| {
        let (_, kind) = HUB;
        (bus_port.to_string(), kind)
    };
    let (usb2, usb3) = (half("3-1"), half("2-1"));
    let hub = |devices: &[(String, DeviceKind)]| {
        let devices: Vec<(&str, DeviceKind)> =
            devices.iter().map(|(id, k)| (id.as_str(), *k)).collect();
        let obs = reading(&[], &devices);
        devices
            .iter()
            .fold(obs, |obs, (id, _)| on_socket(obs, id, "usb3-port1"))
    };
    let t0 = Instant::now();
    let mut inventory = Inventory::new(reading(&[], &[]), t0);
    inventory.update(hub(std::slice::from_ref(&usb2)), t0);
    inventory.update(hub(&[usb2, usb3]), t0 + ms(200));
    assert_eq!(plugged(&inventory), ["usb3-port1"]);
    assert_eq!(placed(&inventory), ["usb3-port1 2-1", "usb3-port1 3-1"]);
}

#[test]
fn a_type_c_plug_takes_a_device_read_just_before_it_from_its_socket() {
    let t0 = Instant::now();
    let mut inventory = Inventory::new(reading(&[], &[]), t0);
    inventory.update(reading(&[], &[DRIVE]), t0);
    assert_eq!(plugged(&inventory), ["usb2-port1"]);
    let changes = inventory.update(reading(&["port0"], &[DRIVE]), t0 + ms(300));
    assert_eq!(changes, [Change::Unplugged(socket("2-1"))]);
    assert_eq!(plugged(&inventory), ["port0"]);
    assert_eq!(placed(&inventory), ["port0 2-1"]);
}

#[test]
fn a_device_read_just_before_the_partner_belongs_to_the_plug() {
    let t0 = Instant::now();
    let mut inventory = Inventory::new(reading(&[], &[]), t0);
    inventory.update(reading(&[], &[DRIVE]), t0);
    inventory.update(reading(&["port0"], &[DRIVE]), t0 + ms(300));
    assert_eq!(placed(&inventory), ["port0 2-1"]);
}

#[test]
fn a_new_root_device_goes_to_the_latest_plug_covering_it() {
    let t0 = Instant::now();
    let mut inventory = Inventory::new(reading(&[], &[]), t0);
    inventory.update(reading(&["port0"], &[]), t0);
    inventory.update(reading(&["port0"], &[DRIVE]), t0 + ms(3000));
    assert_eq!(placed(&inventory), ["port0 2-1"]);
    // port1's partner registers 300 ms after the drive was read.
    inventory.update(reading(&["port0", "port1"], &[DRIVE]), t0 + ms(3300));
    assert_eq!(placed(&inventory), ["port1 2-1"]);
}

#[test]
fn a_root_device_after_the_window_goes_to_its_socket() {
    let t0 = Instant::now();
    let mut inventory = Inventory::new(reading(&[], &[]), t0);
    inventory.update(reading(&["port0"], &[]), t0);
    inventory.update(reading(&["port0"], &[DRIVE]), t0 + UPDATE_WINDOW + ms(1));
    assert_eq!(placed(&inventory), ["usb2-port1 2-1"]);
}

#[test]
fn the_kernel_link_places_a_device_when_two_ports_plug_at_once() {
    let t0 = Instant::now();
    let mut inventory = Inventory::new(reading(&[], &[]), t0);
    let both = &["port0", "port1"];
    inventory.update(linked(reading(both, &[DRIVE]), "2-1", "port0"), t0);
    assert_eq!(placed(&inventory), ["port0 2-1"]);
}

#[test]
fn a_device_behind_a_hub_follows_the_hub_not_the_latest_plug() {
    let t0 = Instant::now();
    let mut inventory = Inventory::new(reading(&[], &[]), t0);
    inventory.update(reading(&["port0"], &[HUB]), t0);
    let both = &["port0", "port1"];
    inventory.update(reading(both, &[HUB]), t0 + ms(2000));
    inventory.update(reading(both, &[HUB, STICK]), t0 + ms(2500));
    assert_eq!(placed(&inventory), ["port0 2-3", "port0 2-3.1"]);
    // Long after any window, too.
    inventory.update(reading(both, &[HUB, STICK, KEYBOARD]), t0 + ms(60_000));
    assert_eq!(
        placed(&inventory),
        ["port0 2-3", "port0 2-3.1", "port0 2-3.3"]
    );
}

#[test]
fn devices_present_at_startup_without_a_kernel_link_are_placed_on_their_socket() {
    let t0 = Instant::now();
    let mut inventory = Inventory::new(reading(&["port1"], &[HUB, STICK]), t0);
    assert_eq!(placed(&inventory), ["usb2-port3 2-3", "usb2-port3 2-3.1"]);
    assert_eq!(plugged(&inventory), ["port1", "usb2-port3"]);
    // And so is what is plugged into them later.
    inventory.update(reading(&["port1"], &[HUB, STICK, STICK_2]), t0 + ms(60_000));
    assert_eq!(
        placed(&inventory),
        ["usb2-port3 2-3", "usb2-port3 2-3.1", "usb2-port3 2-3.2"]
    );
}

#[test]
fn devices_present_at_startup_are_placed_through_the_kernel_link() {
    let t0 = Instant::now();
    let both = &["port0", "port1"];
    let obs = linked(reading(both, &[HUB, STICK]), "2-3", "port1");
    let mut inventory = Inventory::new(obs, t0);
    assert_eq!(placed(&inventory), ["port1 2-3", "port1 2-3.1"]);
    let later = linked(reading(both, &[HUB, STICK, STICK_2]), "2-3", "port1");
    inventory.update(later, t0 + ms(60_000));
    assert_eq!(
        placed(&inventory),
        ["port1 2-3", "port1 2-3.1", "port1 2-3.2"]
    );
}

/// A drive usbguard blocked until the user allowed it, after its plug's
/// window: its medium going in is news whether the reading in between saw
/// it empty or went straight from blocked to a medium.
#[test]
fn a_blocked_drive_allowed_later_reports_its_medium() {
    let t0 = Instant::now();
    let (id, kind) = reader(Medium::Inserted);
    let DeviceKind::Usb {
        capability,
        link_kbps,
        ..
    } = kind
    else {
        unreachable!("a reader is a USB device")
    };
    let blocked = DeviceKind::Usb {
        access: UsbAccess::Blocked { hub: false },
        capability,
        link_kbps,
    };
    let mut inventory = Inventory::new(reading(&[], &[(id, blocked)]), t0);
    assert_eq!(
        inventory.update(reading(&[], &[(id, kind)]), t0 + ms(60_000)),
        [Change::MediumIn(usb(id))]
    );
}

#[test]
fn update_reports_unplugs_and_media_going_in() {
    let t0 = Instant::now();
    let mut inventory = Inventory::new(reading(&["port0"], &[reader(Medium::Empty)]), t0);
    let inserted = reading(&["port0"], &[reader(Medium::Inserted)]);
    assert_eq!(
        inventory.update(inserted.clone(), t0 + ms(1000)),
        [Change::MediumIn(usb("2-1"))]
    );
    assert!(inventory.update(inserted, t0 + ms(2000)).is_empty());
    assert_eq!(
        inventory.update(reading(&[], &[]), t0 + ms(3000)),
        // The reader was there at startup without a kernel link, so it
        // was on its socket.
        [
            Change::Unplugged(typec("port0")),
            Change::Unplugged(socket("2-1"))
        ]
    );
}

#[test]
fn a_report_from_before_the_plug_is_missing_and_a_fresh_one_known() {
    let t0 = Instant::now();
    // The previous charger's report, still on disk when the new one
    // plugs in.
    let stale = |obs| with_power(obs, "port1", 4_500, t0);
    let mut inventory = Inventory::new(stale(reading(&[], &[])), t0 + ms(50));
    inventory.update(stale(reading(&["port1"], &[])), t0 + ms(100));
    assert_eq!(inventory.power(&port("port1")), PowerReport::Missing);
    // The helper can write before the popup's reading (at most `READ_AFTER` after a change): after
    // the last reading that showed the port unplugged is enough.
    let fresh = with_power(reading(&["port1"], &[]), "port1", 1_500, t0 + ms(60));
    inventory.update(fresh, t0 + ms(700));
    assert!(matches!(
        inventory.power(&port("port1")),
        PowerReport::Known(_)
    ));
}

#[test]
fn a_plug_from_startup_takes_any_report() {
    let t0 = Instant::now();
    let obs = with_power(reading(&["port1"], &[]), "port1", 4_500, t0);
    let inventory = Inventory::new(obs, t0 + ms(50));
    assert!(matches!(
        inventory.power(&port("port1")),
        PowerReport::Known(_)
    ));
}

#[test]
fn a_device_claimed_by_a_plug_that_ends_at_once_goes_nowhere() {
    // The partner drops while the claim could still be worked out again:
    // the drive stays the plug's, which is gone, and not its socket's.
    let t0 = Instant::now();
    let mut inventory = Inventory::new(reading(&[], &[]), t0);
    inventory.update(reading(&["port0"], &[]), t0);
    inventory.update(reading(&["port0"], &[DRIVE]), t0 + ms(200));
    assert_eq!(placed(&inventory), ["port0 2-1"]);
    inventory.update(reading(&[], &[DRIVE]), t0 + ms(500));
    assert!(placed(&inventory).is_empty());
    assert!(plugged(&inventory).is_empty());
}

#[test]
fn a_claim_never_moves_to_an_older_plug() {
    // port1's plug claims the drive; when it ends while the claim is still
    // worked out, port0's older plug, which also covers the drive, doesn't
    // take it over.
    let t0 = Instant::now();
    let mut inventory = Inventory::new(reading(&[], &[]), t0);
    inventory.update(reading(&["port0"], &[]), t0);
    inventory.update(reading(&["port0", "port1"], &[]), t0 + ms(500));
    inventory.update(reading(&["port0", "port1"], &[DRIVE]), t0 + ms(600));
    assert_eq!(placed(&inventory), ["port1 2-1"]);
    inventory.update(reading(&["port0"], &[DRIVE]), t0 + ms(1000));
    assert!(placed(&inventory).is_empty());
}

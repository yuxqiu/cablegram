use super::*;
use crate::model::card::Tone;
use crate::model::fixtures::*;
use crate::model::observation::{DeviceKind, Medium, UsbAccess, UsbCapability, UsbClass};
use cablegram_report::PortPower;
use ucsi::{NonPdMode, PowerRole};

/// Each card shown, as "port0 2-3.1: 480 Mb/s" (its id and headline).
fn shown(effects: &[Effect]) -> Vec<String> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::Show { id, card } => Some(format!("{id}: {}", card.headline)),
            Effect::Hide { .. } => None,
        })
        .collect()
}

/// Each card hidden, by id.
fn hidden(effects: &[Effect]) -> Vec<String> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::Hide { id } => Some(id.to_string()),
            Effect::Show { .. } => None,
        })
        .collect()
}

#[test]
fn ports_in_use_at_startup_get_no_card() {
    let t0 = Instant::now();
    let drive = || linked(reading(&["port1"], &[DRIVE]), "2-1", "port1");
    let mut tracker = Tracker::new(drive(), t0);
    assert!(tracker.observe(drive(), t0).is_empty());
    assert_eq!(tracker.next_deadline(t0), None);
}

#[test]
fn plug_shows_nothing_then_the_speed_once_quiet() {
    let t0 = Instant::now();
    let mut tracker = Tracker::new(reading(&[], &[]), t0);
    let at_plug = tracker.observe(reading(&["port0"], &[]), t0);
    assert!(at_plug.is_empty(), "{at_plug:?}");
    let enumerated = tracker.observe(reading(&["port0"], &[DRIVE]), t0 + ms(400));
    assert!(enumerated.is_empty(), "{enumerated:?}");
    let quiet = t0 + ms(400) + QUIET;
    assert_eq!(tracker.next_deadline(t0 + ms(400)), Some(quiet));
    assert_eq!(shown(&tracker.tick(quiet)), vec!["port0: 10 Gb/s"]);
}

/// The plug of a USB4 monitor that charges this machine, as the journal
/// showed it (docs/hardware-findings.md): this machine first powers the
/// monitor over USB-PD, the monitor's hub enumerates, and a power-role
/// swap then brings a 90 W contract that charges this machine.
#[test]
fn a_power_role_swap_during_the_plug_shows_only_its_outcome() {
    let t0 = Instant::now();
    let mut tracker = Tracker::new(reading(&[], &[]), t0);
    let powering = pd_contract(PowerRole::Source, 5_000, 900);
    let charging = pd_contract(PowerRole::Sink, 20_000, 4_500);
    let steps = [
        (ms(0), reading(&["port0"], &[])),
        (
            ms(410),
            with_report(
                reading(&["port0"], &[]),
                "port0",
                powering.clone(),
                t0 + ms(410),
            ),
        ),
        (
            ms(1890),
            with_report(reading(&["port0"], &[HUB]), "port0", powering, t0 + ms(410)),
        ),
        (
            ms(2600),
            with_report(
                reading(&["port0"], &[HUB]),
                "port0",
                charging,
                t0 + ms(2600),
            ),
        ),
    ];
    let mut effects = Vec::new();
    for (at, step) in steps {
        effects.extend(tracker.observe(step, t0 + at));
    }
    let settles = t0 + ms(2600) + QUIET;
    assert_eq!(tracker.next_deadline(t0 + ms(2600)), Some(settles));
    effects.extend(tracker.tick(settles));
    let shown: Vec<String> = effects
        .iter()
        .filter_map(|e| match e {
            Effect::Show { card, .. } => Some(card.to_string()),
            Effect::Hide { .. } => None,
        })
        .collect();
    assert_eq!(shown, ["5 Gb/s | 2-3 | Charging at 90 W"]);
}

#[test]
fn a_reading_that_keeps_changing_shows_at_the_negotiation_limit() {
    let t0 = Instant::now();
    let mut tracker = Tracker::new(reading(&[], &[]), t0);
    tracker.observe(reading(&["port0"], &[]), t0);
    // A device that comes and goes every second never lets it go quiet.
    for second in 1..=5 {
        let devices: &[_] = if second % 2 == 1 { &[DRIVE] } else { &[] };
        let effects = tracker.observe(reading(&["port0"], devices), t0 + ms(second * 1000));
        assert!(effects.is_empty(), "{effects:?}");
    }
    assert_eq!(
        tracker.next_deadline(t0 + ms(5000)),
        Some(t0 + NEGOTIATION_LIMIT)
    );
    assert_eq!(
        shown(&tracker.tick(t0 + NEGOTIATION_LIMIT)),
        ["port0: 10 Gb/s"]
    );
}

#[test]
fn a_charger_without_usb_pd_shows_at_the_negotiation_limit() {
    let t0 = Instant::now();
    let mut tracker = Tracker::new(reading(&[], &[]), t0);
    let type_c = PortPower::NoPowerDelivery {
        role: PowerRole::Sink,
        mode: NonPdMode::TypeC3_0A,
    };
    tracker.observe(reading(&["port0"], &[]), t0);
    let reported = tracker.observe(
        with_report(reading(&["port0"], &[]), "port0", type_c, t0 + ms(200)),
        t0 + ms(200),
    );
    assert!(reported.is_empty(), "{reported:?}");
    // Quiet, but USB-PD may still start.
    assert!(tracker.tick(t0 + ms(200) + QUIET).is_empty());
    assert_eq!(
        shown(&tracker.tick(t0 + NEGOTIATION_LIMIT)),
        ["port0: 15 W"]
    );
}

#[test]
fn a_charger_whose_usb_pd_starts_late_never_shows_as_slow() {
    let t0 = Instant::now();
    let mut tracker = Tracker::new(reading(&[], &[]), t0);
    let type_c = PortPower::NoPowerDelivery {
        role: PowerRole::Sink,
        mode: NonPdMode::TypeC3_0A,
    };
    tracker.observe(reading(&["port0"], &[]), t0);
    tracker.observe(
        with_report(reading(&["port0"], &[]), "port0", type_c, t0 + ms(200)),
        t0 + ms(200),
    );
    let late_pd = t0 + ms(4500);
    let pd = with_power(reading(&["port0"], &[]), "port0", 3_000, late_pd);
    assert!(tracker.observe(pd, late_pd).is_empty());
    assert_eq!(
        shown(&tracker.tick(t0 + NEGOTIATION_LIMIT)),
        ["port0: 60 W"]
    );
}

#[test]
fn a_powered_device_does_not_wait_for_usb_pd() {
    // This machine powers a drive without USB-PD: its card shows no
    // power, so it shows once the reading is quiet.
    let t0 = Instant::now();
    let mut tracker = Tracker::new(reading(&[], &[]), t0);
    let powered = PortPower::NoPowerDelivery {
        role: PowerRole::Source,
        mode: NonPdMode::Default,
    };
    let drive = with_report(reading(&["port0"], &[DRIVE]), "port0", powered, t0);
    tracker.observe(drive, t0);
    assert_eq!(shown(&tracker.tick(t0 + QUIET)), ["port0: 10 Gb/s"]);
}

#[test]
fn unchanged_reading_changes_nothing() {
    let t0 = Instant::now();
    let mut tracker = Tracker::new(reading(&[], &[]), t0);
    tracker.observe(reading(&["port0"], &[DRIVE]), t0);
    assert!(
        tracker
            .observe(reading(&["port0"], &[DRIVE]), t0 + ms(200))
            .is_empty()
    );
}

#[test]
fn card_hides_four_seconds_after_its_last_change() {
    let t0 = Instant::now();
    let mut tracker = Tracker::new(reading(&[], &[]), t0);
    tracker.observe(reading(&["port0"], &[DRIVE]), t0);
    assert_eq!(tracker.next_deadline(t0), Some(t0 + QUIET));
    assert_eq!(shown(&tracker.tick(t0 + QUIET)), ["port0: 10 Gb/s"]);
    // The end of negotiation doesn't change a card that shows no power.
    let limit = t0 + NEGOTIATION_LIMIT;
    assert_eq!(tracker.next_deadline(t0 + QUIET), Some(limit));
    assert!(tracker.tick(limit).is_empty());
    let hide_at = t0 + QUIET + VISIBLE_FOR;
    assert_eq!(tracker.next_deadline(limit), Some(hide_at));
    assert_eq!(hidden(&tracker.tick(hide_at)), vec!["port0"]);
    assert_eq!(tracker.next_deadline(hide_at), None);
}

#[test]
fn nothing_found_turns_into_no_data_once_quiet() {
    let t0 = Instant::now();
    let mut tracker = Tracker::new(reading(&[], &[]), t0);
    tracker.observe(reading(&["port0"], &[]), t0);
    let quiet = t0 + QUIET;
    assert_eq!(tracker.next_deadline(t0), Some(quiet));
    let settled = tracker.tick(quiet);
    let [Effect::Show { card, .. }] = settled.as_slice() else {
        panic!("expected one card, got {settled:?}");
    };
    assert_eq!(
        (card.headline.as_str(), card.tone),
        ("No data", Tone::Neutral)
    );
    // The change restarts the four seconds (after the limit, which
    // changes nothing here).
    assert!(tracker.tick(t0 + NEGOTIATION_LIMIT).is_empty());
    assert_eq!(
        tracker.next_deadline(t0 + NEGOTIATION_LIMIT),
        Some(quiet + VISIBLE_FOR)
    );
}

#[test]
fn unplug_hides_the_card() {
    let t0 = Instant::now();
    let mut tracker = Tracker::new(reading(&[], &[]), t0);
    tracker.observe(reading(&["port0"], &[DRIVE]), t0);
    tracker.tick(t0 + QUIET);
    let unplugged = tracker.observe(reading(&[], &[]), t0 + ms(3000));
    assert_eq!(hidden(&unplugged), vec!["port0"]);
    assert_eq!(tracker.next_deadline(t0 + ms(3000)), None);
}

#[test]
fn a_plug_pulled_before_it_settles_shows_nothing() {
    let t0 = Instant::now();
    let mut tracker = Tracker::new(reading(&[], &[]), t0);
    assert!(
        tracker
            .observe(reading(&["port0"], &[DRIVE]), t0)
            .is_empty()
    );
    let unplugged = tracker.observe(reading(&[], &[]), t0 + ms(1000));
    assert!(unplugged.is_empty(), "{unplugged:?}");
    assert_eq!(tracker.next_deadline(t0 + ms(1000)), None);
}

#[test]
fn replug_shows_a_new_card() {
    let t0 = Instant::now();
    let mut tracker = Tracker::new(reading(&["port0"], &[DRIVE]), t0);
    tracker.observe(reading(&[], &[]), t0);
    let replugged = tracker.observe(reading(&["port0"], &[DRIVE]), t0 + ms(1000));
    assert!(replugged.is_empty(), "{replugged:?}");
    let settled = tracker.tick(t0 + ms(1000) + QUIET);
    assert_eq!(shown(&settled), vec!["port0: 10 Gb/s"]);
}

#[test]
fn card_freezes_after_the_update_window() {
    let t0 = Instant::now();
    let mut tracker = Tracker::new(reading(&[], &[]), t0);
    tracker.observe(reading(&["port0"], &[]), t0);
    tracker.tick(t0 + QUIET);
    // A drive the kernel links to port0, read after the window.
    let late = t0 + UPDATE_WINDOW + ms(1000);
    let drive = linked(reading(&["port0"], &[DRIVE]), "2-1", "port0");
    assert!(shown(&tracker.observe(drive, late)).is_empty());
}

#[test]
fn a_socket_that_settles_after_the_window_still_shows_its_card() {
    // A hub in a socket whose drive reports its medium late: the reading
    // settles after the plug's window.
    let empty = ("2-3.1", reader(Medium::Empty).1);
    let inserted = ("2-3.1", reader(Medium::Inserted).1);
    let t0 = Instant::now();
    let mut tracker = Tracker::new(reading(&[], &[]), t0);
    tracker.observe(reading(&[], &[HUB, empty]), t0);
    let late = t0 + ms(6500);
    tracker.observe(reading(&[], &[HUB, inserted]), late);
    assert_eq!(
        shown(&tracker.tick(late + QUIET)),
        ["usb2-port3: 5 Gb/s", "usb2-port3 2-3.1: 480 Mb/s"]
    );
}

#[test]
fn device_that_disappears_after_settling_leaves_the_card() {
    let t0 = Instant::now();
    let mut tracker = Tracker::new(reading(&[], &[]), t0);
    tracker.observe(reading(&["port0"], &[DRIVE]), t0);
    tracker.tick(t0 + QUIET);
    // Once settled, the card follows the reading at once.
    let effects = tracker.observe(reading(&["port0"], &[]), t0 + ms(3000));
    assert_eq!(shown(&effects), vec!["port0: No data"]);
}

#[test]
fn a_stick_in_the_hub_gets_its_own_card_and_a_keyboard_none() {
    let t0 = Instant::now();
    let mut tracker = Tracker::new(reading(&[], &[]), t0);
    let effects = tracker.observe(reading(&["port0"], &[HUB, STICK, KEYBOARD]), t0);
    // The port's other cards wait with its card.
    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(
        shown(&tracker.tick(t0 + QUIET)),
        ["port0: 5 Gb/s", "port0 2-3.1: 480 Mb/s"]
    );
}

#[test]
fn a_device_plugged_into_the_hub_after_the_update_window_gets_a_card_once_quiet() {
    let t0 = Instant::now();
    let mut tracker = Tracker::new(reading(&[], &[]), t0);
    tracker.observe(reading(&["port0"], &[HUB]), t0);
    tracker.tick(t0 + QUIET);
    let late = t0 + UPDATE_WINDOW + ms(10_000);
    let keyboard = tracker.observe(reading(&["port0"], &[HUB, KEYBOARD]), late);
    // The port's card has gone by now; the keyboard brings no card.
    assert_eq!(hidden(&keyboard), ["port0"]);
    assert!(shown(&keyboard).is_empty());
    let stick = tracker.observe(reading(&["port0"], &[HUB, KEYBOARD, STICK]), late);
    assert!(stick.is_empty(), "{stick:?}");
    assert_eq!(tracker.next_deadline(late), Some(late + QUIET));
    assert_eq!(
        shown(&tracker.tick(late + QUIET)),
        ["port0 2-3.1: 480 Mb/s"]
    );
}

/// usbguard blocks every new device for a moment before it allows it: a
/// device behind a settled hub shows only what it settles on.
#[test]
fn a_device_blocked_for_a_moment_shows_no_blocked_card() {
    let blocked_stick = (
        STICK.0,
        DeviceKind::Usb {
            access: UsbAccess::Blocked { hub: false },
            capability: UsbCapability::Usb2,
            link_kbps: 480_000,
        },
    );
    let t0 = Instant::now();
    let mut tracker = Tracker::new(reading(&[], &[]), t0);
    tracker.observe(reading(&["port0"], &[HUB]), t0);
    tracker.tick(t0 + QUIET);
    let late = t0 + UPDATE_WINDOW + ms(10_000);
    // The port's card hides by now; the blocked stick shows nothing.
    let plugged = tracker.observe(reading(&["port0"], &[HUB, blocked_stick]), late);
    assert_eq!(hidden(&plugged), ["port0"]);
    assert!(shown(&plugged).is_empty());
    let allowed = late + ms(300);
    assert!(
        tracker
            .observe(reading(&["port0"], &[HUB, STICK]), allowed)
            .is_empty()
    );
    assert!(tracker.tick(late + QUIET).is_empty());
    assert_eq!(
        shown(&tracker.tick(allowed + QUIET)),
        ["port0 2-3.1: 480 Mb/s"]
    );
}

#[test]
fn each_device_card_has_its_own_timer() {
    let t0 = Instant::now();
    let mut tracker = Tracker::new(reading(&[], &[]), t0);
    tracker.observe(reading(&["port0"], &[HUB, STICK]), t0);
    tracker.tick(t0 + QUIET);
    let plugged = t0 + ms(3000);
    tracker.observe(reading(&["port0"], &[HUB, STICK, STICK_2]), plugged);
    let second_shown = plugged + QUIET;
    assert_eq!(
        shown(&tracker.tick(second_shown)),
        ["port0 2-3.2: 480 Mb/s"]
    );
    let first_gone = t0 + QUIET + VISIBLE_FOR;
    assert_eq!(hidden(&tracker.tick(first_gone)), ["port0", "port0 2-3.1"]);
    assert_eq!(
        tracker.next_deadline(first_gone),
        Some(second_shown + VISIBLE_FOR)
    );
    assert_eq!(
        hidden(&tracker.tick(second_shown + VISIBLE_FOR)),
        ["port0 2-3.2"]
    );
}

#[test]
fn a_device_taken_out_of_the_hub_loses_its_card_at_once() {
    let t0 = Instant::now();
    let mut tracker = Tracker::new(reading(&[], &[]), t0);
    tracker.observe(reading(&["port0"], &[HUB, STICK]), t0);
    tracker.tick(t0 + QUIET);
    let effects = tracker.observe(reading(&["port0"], &[HUB]), t0 + ms(3000));
    assert_eq!(hidden(&effects), ["port0 2-3.1"]);
    assert!(shown(&effects).is_empty());
}

#[test]
fn unplugging_the_port_hides_every_card_of_it_still_showing() {
    let t0 = Instant::now();
    let mut tracker = Tracker::new(reading(&[], &[]), t0);
    tracker.observe(reading(&["port0"], &[HUB, STICK, STICK_2]), t0);
    tracker.tick(t0 + QUIET);
    let effects = tracker.observe(reading(&[], &[]), t0 + ms(3000));
    assert_eq!(hidden(&effects), ["port0", "port0 2-3.1", "port0 2-3.2"]);

    // Plugged again: by the time it is unplugged, only the second
    // stick's card, plugged in later, is still showing.
    let t0 = t0 + ms(4000);
    tracker.observe(reading(&["port0"], &[HUB, STICK]), t0);
    tracker.tick(t0 + QUIET);
    let late = t0 + UPDATE_WINDOW + ms(1000);
    // The port's card and the first stick's have gone by now.
    tracker.observe(reading(&["port0"], &[HUB, STICK, STICK_2]), late);
    tracker.tick(late + QUIET);
    let effects = tracker.observe(reading(&[], &[]), late + QUIET + ms(1000));
    assert_eq!(hidden(&effects), ["port0 2-3.2"]);
    assert_eq!(tracker.next_deadline(late + QUIET + ms(1000)), None);
}

#[test]
fn a_card_reader_gets_a_card_each_time_a_medium_goes_in() {
    let reader = |medium| {
        (
            "2-3.4",
            DeviceKind::Usb {
                access: UsbAccess::Authorized(UsbClass::Storage(medium)),
                capability: UsbCapability::Usb2,
                link_kbps: 480_000,
            },
        )
    };
    let t0 = Instant::now();
    let mut tracker = Tracker::new(reading(&[], &[]), t0);
    tracker.observe(reading(&["port0"], &[HUB, reader(Medium::Empty)]), t0);
    assert_eq!(shown(&tracker.tick(t0 + QUIET)), ["port0: 5 Gb/s"]);
    let late = t0 + UPDATE_WINDOW + ms(10_000);
    tracker.observe(reading(&["port0"], &[HUB, reader(Medium::Inserted)]), late);
    assert_eq!(
        shown(&tracker.tick(late + QUIET)),
        ["port0 2-3.4: 480 Mb/s"]
    );
    // Taking the medium out takes the card away at once, and the next
    // medium brings it back once quiet.
    let out = late + QUIET + ms(1000);
    let taken_out = tracker.observe(reading(&["port0"], &[HUB, reader(Medium::Empty)]), out);
    assert_eq!(hidden(&taken_out), ["port0 2-3.4"]);
    let again = out + ms(1000);
    tracker.observe(reading(&["port0"], &[HUB, reader(Medium::Inserted)]), again);
    assert_eq!(
        shown(&tracker.tick(again + QUIET)),
        ["port0 2-3.4: 480 Mb/s"]
    );
}

#[test]
fn a_linked_dock_plugged_in_at_startup_shows_what_is_plugged_into_it_later() {
    let t0 = Instant::now();
    let dock = |devices| linked(reading(&["port0"], devices), "2-3", "port0");
    // The dock and a stick in it were there at startup: no cards.
    let mut tracker = Tracker::new(dock(&[HUB, STICK]), t0);
    let at_start = tracker.observe(dock(&[HUB, STICK]), t0 + ms(100));
    assert!(at_start.is_empty(), "{at_start:?}");
    let later = t0 + ms(60_000);
    let keyboard = tracker.observe(dock(&[HUB, STICK, KEYBOARD]), later);
    assert!(keyboard.is_empty(), "{keyboard:?}");
    let plugged = later + ms(1000);
    let stick = tracker.observe(dock(&[HUB, STICK, KEYBOARD, STICK_2]), plugged);
    assert!(stick.is_empty(), "{stick:?}");
    assert_eq!(
        shown(&tracker.tick(plugged + QUIET)),
        ["port0 2-3.2: 480 Mb/s"]
    );
    let unplugged = tracker.observe(reading(&[], &[]), plugged + QUIET + ms(1000));
    assert_eq!(hidden(&unplugged), ["port0 2-3.2"]);
}

#[test]
fn an_unlinked_dock_plugged_in_at_startup_shows_what_is_plugged_into_it_later() {
    // Without a kernel link the dock is placed on its USB socket.
    let t0 = Instant::now();
    let mut tracker = Tracker::new(reading(&["port0"], &[HUB, STICK]), t0);
    let later = t0 + ms(60_000);
    tracker.observe(reading(&["port0"], &[HUB, STICK, STICK_2]), later);
    assert_eq!(
        shown(&tracker.tick(later + QUIET)),
        ["usb2-port3 2-3.2: 480 Mb/s"]
    );
}

#[test]
fn a_hub_in_a_usb_socket_shows_its_card_then_a_stick_plugged_in_later() {
    let t0 = Instant::now();
    let mut tracker = Tracker::new(reading(&[], &[]), t0);
    assert!(tracker.observe(reading(&[], &[HUB]), t0).is_empty());
    assert_eq!(shown(&tracker.tick(t0 + QUIET)), ["usb2-port3: 5 Gb/s"]);
    let later = t0 + ms(60_000);
    assert!(shown(&tracker.observe(reading(&[], &[HUB, STICK]), later)).is_empty());
    let quiet = tracker.tick(later + QUIET);
    assert_eq!(shown(&quiet), ["usb2-port3 2-3.1: 480 Mb/s"]);
    let unplugged = tracker.observe(reading(&[], &[]), later + QUIET + ms(1000));
    assert_eq!(hidden(&unplugged), ["usb2-port3 2-3.1"]);
}

#[test]
fn a_device_that_reenumerates_in_a_usb_socket_shows_only_its_last_link() {
    // A USB 3 drive first comes up at USB 2, then again at 10 Gb/s.
    let usb2 = (
        DRIVE.0,
        DeviceKind::Usb {
            access: UsbAccess::Authorized(UsbClass::Storage(Medium::Inserted)),
            capability: UsbCapability::SuperSpeed,
            link_kbps: 480_000,
        },
    );
    let t0 = Instant::now();
    let mut tracker = Tracker::new(reading(&[], &[]), t0);
    tracker.observe(reading(&[], &[usb2]), t0);
    tracker.observe(reading(&[], &[]), t0 + ms(800));
    let again = tracker.observe(reading(&[], &[DRIVE]), t0 + ms(1200));
    assert!(again.is_empty(), "{again:?}");
    assert_eq!(
        shown(&tracker.tick(t0 + ms(1200) + QUIET)),
        ["usb2-port1: 10 Gb/s"]
    );
}

#[test]
fn a_medium_shows_the_ports_card_again_in_the_window_after_it_went() {
    let t0 = Instant::now();
    let mut tracker = Tracker::new(reading(&[], &[]), t0);
    tracker.observe(reading(&["port0"], &[reader(Medium::Empty)]), t0);
    tracker.tick(t0 + QUIET);
    tracker.tick(t0 + NEGOTIATION_LIMIT);
    assert_eq!(hidden(&tracker.tick(t0 + QUIET + VISIBLE_FOR)), ["port0"]);
    let inserted = tracker.observe(
        reading(&["port0"], &[reader(Medium::Inserted)]),
        t0 + ms(7000),
    );
    assert_eq!(shown(&inserted), ["port0: 480 Mb/s"]);
}

#[test]
fn unplugging_one_of_two_ports_in_use_at_startup_shows_nothing_for_the_other() {
    let t0 = Instant::now();
    let both = &["port0", "port1"];
    let dock = |ports| linked(reading(ports, &[HUB, STICK]), "2-3", "port1");
    let mut tracker = Tracker::new(dock(both), t0);
    let effects = tracker.observe(dock(&["port1"]), t0 + ms(60_000));
    assert!(effects.is_empty(), "{effects:?}");
}

#[test]
fn a_medium_shows_a_held_back_readers_card_again_after_it_went() {
    // A USB 3 reader held to USB 2 behind a USB 3 hub keeps a card,
    // empty or not.
    let reader = |medium| {
        (
            "2-3.4",
            DeviceKind::Usb {
                access: UsbAccess::Authorized(UsbClass::Storage(medium)),
                capability: UsbCapability::SuperSpeed,
                link_kbps: 480_000,
            },
        )
    };
    let dock = |medium| linked(reading(&["port0"], &[HUB, reader(medium)]), "2-3", "port0");
    let t0 = Instant::now();
    let mut tracker = Tracker::new(dock(Medium::Empty), t0);
    let inserted = t0 + ms(60_000);
    tracker.observe(dock(Medium::Inserted), inserted);
    assert_eq!(
        shown(&tracker.tick(inserted + QUIET)),
        ["port0 2-3.4: 480 Mb/s"]
    );
}

#[test]
fn a_reader_at_the_port_shows_the_ports_card_again_when_a_medium_goes_in() {
    let t0 = Instant::now();
    let mut tracker = Tracker::new(reading(&[], &[]), t0);
    tracker.observe(reading(&["port0"], &[reader(Medium::Empty)]), t0);
    assert_eq!(shown(&tracker.tick(t0 + QUIET)), ["port0: 480 Mb/s"]);
    let late = t0 + UPDATE_WINDOW + ms(10_000);
    let inserted = tracker.observe(reading(&["port0"], &[reader(Medium::Inserted)]), late);
    assert_eq!(shown(&inserted), ["port0: 480 Mb/s"]);

    // The same for a reader that was there at startup, linked to its
    // port by the kernel.
    let at_port1 = |medium| linked(reading(&["port1"], &[reader(medium)]), "2-1", "port1");
    let mut tracker = Tracker::new(at_port1(Medium::Empty), t0);
    let inserted = tracker.observe(at_port1(Medium::Inserted), late);
    assert_eq!(shown(&inserted), ["port1: 480 Mb/s"]);
}

#[test]
fn whatever_is_plugged_straight_into_a_usb_socket_gets_a_card() {
    let in_socket = |kind| ("2-1", kind);
    let mouse = in_socket(DeviceKind::Usb {
        access: UsbAccess::Authorized(UsbClass::Other),
        capability: UsbCapability::Usb2,
        link_kbps: 12_000,
    });
    let held_back = in_socket(DeviceKind::Usb {
        access: UsbAccess::Authorized(UsbClass::Other),
        capability: UsbCapability::SuperSpeed,
        link_kbps: 480_000,
    });
    let empty_reader = reader(Medium::Empty);
    let cases = [
        (mouse, vec!["usb2-port1: 12 Mb/s"]),
        (empty_reader, vec!["usb2-port1: 480 Mb/s"]),
        (held_back, vec!["usb2-port1: 480 Mb/s"]),
        (DRIVE, vec!["usb2-port1: 10 Gb/s"]),
    ];
    for (device, expected) in cases {
        let t0 = Instant::now();
        let mut tracker = Tracker::new(reading(&[], &[]), t0);
        tracker.observe(reading(&[], &[device]), t0);
        assert_eq!(shown(&tracker.tick(t0 + QUIET)), expected, "{device:?}");
    }
}

#[test]
fn unplugging_a_charger_does_not_replug_a_device_it_claimed() {
    // A drive goes into a USB-A socket within a charger's window, so it
    // belongs to the charger's plug; pulling the charger later leaves the
    // drive where it is, with no new card.
    let t0 = Instant::now();
    let mut tracker = Tracker::new(reading(&[], &[]), t0);
    tracker.observe(reading(&["port0"], &[]), t0);
    tracker.observe(reading(&["port0"], &[DRIVE]), t0 + ms(3000));
    tracker.tick(t0 + ms(3000) + QUIET);
    let pulled = t0 + ms(60_000);
    let effects = tracker.observe(reading(&[], &[DRIVE]), pulled);
    assert!(shown(&effects).is_empty(), "{effects:?}");
    assert!(shown(&tracker.tick(pulled + QUIET)).is_empty());
    assert_eq!(tracker.next_deadline(pulled + QUIET), None);
}

#[test]
fn a_partner_that_drops_for_a_moment_leaves_its_dock_to_that_plug() {
    // An unlinked dock placed on port0 by timing belongs to that plug. The
    // Type-C partner drops out for one reading while the dock's USB stays
    // up: the next plug shows only its own power, not the dock, nor a
    // socket card for it.
    let t0 = Instant::now();
    let mut tracker = Tracker::new(reading(&[], &[]), t0);
    tracker.observe(reading(&["port0"], &[HUB, STICK]), t0);
    tracker.tick(t0 + QUIET);
    let blip = t0 + ms(60_000);
    let gone = tracker.observe(reading(&[], &[HUB, STICK]), blip);
    assert!(shown(&gone).is_empty(), "{gone:?}");
    let back = tracker.observe(reading(&["port0"], &[HUB, STICK]), blip + ms(200));
    assert!(back.is_empty(), "{back:?}");
    assert_eq!(
        shown(&tracker.tick(blip + ms(200) + QUIET)),
        ["port0: No data"]
    );
}

#[test]
fn a_later_plug_of_the_port_does_not_show_a_device_an_earlier_plug_claimed() {
    // A stick goes into a USB-A socket within a charger's window, so it
    // belongs to the charger's plug. Once that plug ends, a new charger in
    // the same port shows its own power, not the stick.
    let t0 = Instant::now();
    let mut tracker = Tracker::new(reading(&[], &[]), t0);
    let charger = |devices: &[_], at| with_power(reading(&["port0"], devices), "port0", 3_000, at);
    tracker.observe(charger(&[], t0), t0);
    tracker.observe(charger(&[DRIVE], t0), t0 + ms(3000));
    tracker.tick(t0 + ms(3000) + QUIET);
    tracker.observe(reading(&[], &[DRIVE]), t0 + ms(30_000));
    let again = t0 + ms(90_000);
    tracker.observe(charger(&[DRIVE], again), again);
    assert_eq!(shown(&tracker.tick(again + QUIET)), ["port0: 60 W"]);
}

#[test]
fn a_dock_charging_this_machine_at_default_current_waits_for_usb_pd() {
    // Default Type-C current gives the card no power line, but USB-PD may
    // still start and add one: the card waits, and shows once.
    let t0 = Instant::now();
    let mut tracker = Tracker::new(reading(&[], &[]), t0);
    let default = PortPower::NoPowerDelivery {
        role: PowerRole::Sink,
        mode: NonPdMode::Default,
    };
    tracker.observe(
        with_report(reading(&["port0"], &[HUB]), "port0", default, t0),
        t0,
    );
    assert!(tracker.tick(t0 + QUIET).is_empty());
    let pd = with_power(reading(&["port0"], &[HUB]), "port0", 3_000, t0 + ms(3000));
    tracker.observe(pd, t0 + ms(3000));
    let effects = tracker.tick(t0 + ms(3000) + QUIET);
    let shown: Vec<String> = effects
        .iter()
        .filter_map(|e| match e {
            Effect::Show { card, .. } => Some(card.to_string()),
            Effect::Hide { .. } => None,
        })
        .collect();
    assert_eq!(
        shown,
        ["5 Gb/s | 2-3 | Charging at 60 W, charger up to 90 W"]
    );
}

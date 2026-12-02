//! The whole pure pipeline (source → tracker → card) on a hand-built sysfs
//! tree and report directory (`common::Machine`).

mod common;

use std::time::Instant;

use cablegram::model::card::Tone;
use cablegram::model::tracker::{CardAbout, Effect, QUIET, Tracker, VISIBLE_FOR};

use common::*;

#[test]
fn dock_shows_its_own_card_and_one_for_its_stick_but_none_for_the_rest() {
    let m = Machine::new();
    let source = m.source();
    let mut tracker = Tracker::new(source.observe(), Instant::now());
    m.plug("port0");
    // The dock's hub has a USB 3 half (2-3) and a USB 2 half (3-1).
    m.usb_device("2-3", "Dock", "09", "09", "10000", true);
    m.usb_device("2-3.4", "SD Reader", "00", "08", "480", false);
    m.disk("2-3.4", "0");
    m.usb_device("3-1", "Dock", "09", "09", "480", false);
    m.usb_device("3-1.1", "Dock Audio", "00", "01", "12", false);
    m.usb_device("3-1.2", "Backup Stick", "00", "08", "480", false);
    m.disk("3-1.2", "31277232");
    let t0 = Instant::now();
    tracker.observe(source.observe(), t0);
    let effects = tracker.tick(t0 + QUIET);
    let shown: Vec<_> = effects
        .iter()
        .map(|effect| match effect {
            Effect::Show { id, card } => (
                id.about.clone(),
                card.headline.clone(),
                card.lines.clone(),
                card.tone,
            ),
            Effect::Hide { .. } => panic!("nothing to hide: {effects:?}"),
        })
        .collect();
    assert_eq!(
        shown,
        [
            (
                CardAbout::Receptacle,
                "10 Gb/s".into(),
                vec!["Dock".into()],
                Tone::Good
            ),
            (
                CardAbout::Device(usb("3-1.2")),
                "480 Mb/s".into(),
                vec!["Backup Stick · USB 2.0".into()],
                Tone::Warning
            ),
        ]
    );
}

/// The seam between the modules for a USB-A socket: a drive in it, with no
/// Type-C plug, shows its card under the socket once quiet.
#[test]
fn a_drive_in_a_usb_socket_shows_its_card() {
    let m = Machine::new();
    let source = m.source();
    let mut tracker = Tracker::new(source.observe(), Instant::now());
    m.usb_device("3-2", "Backup Stick", "00", "08", "480", false);
    m.disk("3-2", "31277232");
    let t0 = Instant::now();
    assert!(tracker.observe(source.observe(), t0).is_empty());
    let effects = tracker.tick(t0 + QUIET);
    let [Effect::Show { id, card }] = effects.as_slice() else {
        panic!("expected one card, got {effects:?}");
    };
    assert_eq!(id.to_string(), "usb3-port2");
    assert_eq!(card.to_string(), "480 Mb/s | Backup Stick · USB 2.0");
}

/// Every device is read the same way, whatever sits above it: a root
/// device that can't be read is left out, and what is behind it is read,
/// but has no card, since a device is placed through its root device.
#[test]
fn what_is_behind_an_unreadable_hub_is_read_but_gets_no_card() {
    let m = Machine::new();
    let source = m.source();
    let mut tracker = Tracker::new(source.observe(), Instant::now());
    // A speed the kernel never prints for a configured device.
    m.usb_device("2-3", "Dock", "09", "09", "unknown", true);
    m.usb_device("2-3.1", "Backup Stick", "00", "08", "480", false);
    m.disk("2-3.1", "31277232");
    let obs = source.observe();
    let read: Vec<_> = obs.devices.keys().map(ToString::to_string).collect();
    assert_eq!(read, ["2-3.1"]);
    let t0 = Instant::now();
    assert!(tracker.observe(obs, t0).is_empty());
    assert!(tracker.tick(t0 + QUIET).is_empty());
}

/// The whole pipeline: a reading before the plug, the plug, and the card.
#[test]
fn plugging_a_usb4_display_shows_its_card() {
    let m = Machine::new();
    let source = m.source();
    let read_at = Instant::now();
    let mut tracker = Tracker::new(source.observe(), read_at);
    let t0 = Instant::now();

    plug_in_usb4_display(&m);
    tracker.observe(source.observe(), t0);
    let effects = tracker.tick(t0 + QUIET);

    let [Effect::Show { id, card }] = effects.as_slice() else {
        panic!("expected one card, got {effects:?}");
    };
    assert_eq!(
        (id.receptacle.to_string().as_str(), &id.about),
        ("port1", &CardAbout::Receptacle)
    );
    assert_eq!(card.headline, "40 Gb/s");
    assert_eq!(card.lines, ["Display 27 · 2 × 20 Gb/s", "Charging at 90 W"]);
    assert_eq!(card.tone, Tone::Good);

    let effects = tracker.tick(t0 + QUIET + VISIBLE_FOR);
    assert_eq!(effects, vec![Effect::Hide { id: id.clone() }]);
}

#[test]
fn slow_drive_plugged_into_port0_warns() {
    let m = Machine::new();
    let source = m.source();
    let read_at = Instant::now();
    let mut tracker = Tracker::new(source.observe(), read_at);
    let t0 = Instant::now();

    m.plug("port0");
    m.usb_device("3-1", "Backup Stick", "00", "08", "480", false);
    tracker.observe(source.observe(), t0);
    let effects = tracker.tick(t0 + QUIET);
    let [Effect::Show { card, .. }] = effects.as_slice() else {
        panic!("expected one card, got {effects:?}");
    };
    assert_eq!(card.headline, "480 Mb/s");
    assert_eq!(card.lines, ["Backup Stick · USB 2.0"]);
    assert_eq!(card.tone, Tone::Warning);
}

/// The seam between the two modules: two ports plugged in the same reading,
/// and the kernel link decides which card shows the drive.
#[test]
fn linked_drive_lands_on_its_port_when_two_plug_at_once() {
    let m = Machine::new();
    let source = m.source();
    let read_at = Instant::now();
    let mut tracker = Tracker::new(source.observe(), read_at);

    m.plug("port0");
    m.plug("port1");
    m.root_port("2-1", "hotplug", Some("port0"));
    m.usb_device("2-1", "Pocket SSD", "00", "08", "10000", true);
    let t0 = Instant::now();
    tracker.observe(source.observe(), t0);
    let effects = tracker.tick(t0 + QUIET);

    let headline = |name: &str| {
        effects.iter().find_map(|e| match e {
            Effect::Show { id, card } if id.receptacle.to_string() == name => {
                Some(card.headline.clone())
            }
            _ => None,
        })
    };
    assert_eq!(headline("port0").as_deref(), Some("10 Gb/s"));
    assert_eq!(headline("port1").as_deref(), Some("No data"));
}

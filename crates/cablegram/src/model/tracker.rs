//! Decides when each card appears, changes and disappears, from what the
//! `Inventory` says is plugged in and what changed: the port's card of each
//! plug, and the cards of the devices on its port. Time is passed in, so
//! the rules run without a clock.
//!
//! The timing follows CablePeek (`App.swift`, `refresh()` and
//! `Overlay.show`): a card appears on plug, updates while data arrives
//! during the first seconds, and goes away a few seconds after it last
//! changed.

use std::collections::BTreeMap;
use std::fmt;
use std::time::{Duration, Instant};

use crate::model::card::{self, Card, Phase};
use crate::model::inventory::{Change, Inventory, Plug, UPDATE_WINDOW};
use crate::model::observation::{Device, DeviceId, Observation, PortName};

/// After this long the card stops saying "Detecting …" (CablePeek: `age > 3`).
pub const SETTLE: Duration = Duration::from_secs(3);
/// A card stays this long after its last change (CablePeek: `seconds = 4`,
/// and CablePeek's README: "It stays for four seconds").
pub const VISIBLE_FOR: Duration = Duration::from_secs(4);

/// Which card: a port's own card, or the card of a device on that port.
/// Ordered by port, then the port's card before its devices' cards.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct CardId {
    pub port: PortName,
    pub about: CardAbout,
}

/// What a card on a port is about.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum CardAbout {
    /// The device at the port and the port's power (`card::port_card`).
    Port,
    /// Another device on the port (`card::device_cards`).
    Device(DeviceId),
}

impl CardId {
    fn new(port: &PortName, about: &CardAbout) -> Self {
        CardId {
            port: port.clone(),
            about: about.clone(),
        }
    }
}

/// "port0" for a port's card, "port0 2-3.1" for a device's: what the
/// journal line of a card starts with.
impl fmt::Display for CardId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.about {
            CardAbout::Port => write!(f, "{}", self.port),
            CardAbout::Device(device) => write!(f, "{} {device}", self.port),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Show the card, or replace the one already shown with this id.
    Show { id: CardId, card: Card },
    /// Take this card away (it slides out).
    Hide { id: CardId },
}

pub struct Tracker {
    inventory: Inventory,
    /// The cards of each plugged port. Unplugging the port takes them all
    /// away.
    cards: BTreeMap<PortName, PortCards>,
}

/// A port's cards, each with its own timer.
#[derive(Default)]
struct PortCards {
    port: CardState,
    /// A card for each other device on the port for as long as the device
    /// has one (`card::device_cards`).
    devices: BTreeMap<DeviceId, CardState>,
}

/// What the user sees of one card.
#[derive(Default)]
enum CardState {
    /// Nothing shown yet.
    #[default]
    NotShown,
    Visible {
        card: Card,
        hide_at: Instant,
    },
    /// Taken away, or present at startup and never shown. The card is kept
    /// so that rendering the same card again doesn't bring it back.
    Hidden {
        card: Card,
    },
}

impl Tracker {
    /// Starts from the reading taken at launch, read from `read_at` on.
    /// What is already plugged in gets no card, but is known: what happens
    /// to it later does, when the kernel links it to its port
    /// (`Inventory::devices_by_port`).
    pub fn new(initial: Observation, read_at: Instant) -> Self {
        let inventory = Inventory::new(initial, read_at);
        let cards = {
            let devices = inventory.devices_by_port();
            inventory
                .plugs()
                .map(|(port, _)| {
                    let on_port = devices.get(port).map_or(&[][..], Vec::as_slice);
                    let seen = card::device_cards(on_port)
                        .into_iter()
                        .map(|(id, card)| (id, CardState::Hidden { card }))
                        .collect();
                    // The port's card of a startup plug shows only when
                    // a medium goes into the device at the port.
                    let cards = PortCards {
                        port: CardState::NotShown,
                        devices: seen,
                    };
                    (port.clone(), cards)
                })
                .collect()
        };
        Tracker { inventory, cards }
    }

    /// Takes a new reading of the hardware, started at `now`.
    pub fn observe(&mut self, reading: Observation, now: Instant) -> Vec<Effect> {
        let mut effects = Vec::new();
        let mut media_in = Vec::new();
        for change in self.inventory.update(reading, now) {
            match change {
                Change::Unplugged(port) => {
                    let gone = self.cards.remove(&port).unwrap_or_default();
                    effects.extend(gone.visible().map(|about| Effect::Hide {
                        id: CardId::new(&port, &about),
                    }));
                }
                Change::MediumIn(device) => media_in.push(device),
            }
        }
        effects.extend(self.advance(&media_in, now));
        effects
    }

    /// Re-evaluates timing without new data: settling and hiding.
    pub fn tick(&mut self, now: Instant) -> Vec<Effect> {
        self.advance(&[], now)
    }

    /// When `tick` next has something to do, if ever: a card to hide, or a
    /// port's card to re-render because its port settles.
    pub fn next_deadline(&self, now: Instant) -> Option<Instant> {
        let settles = self
            .inventory
            .plugs()
            .filter_map(|(_, plug)| Some(plug.since()? + SETTLE).filter(|t| *t > now));
        let hides = self.cards.values().flat_map(|cards| {
            std::iter::once(&cards.port)
                .chain(cards.devices.values())
                .filter_map(CardState::hide_at)
        });
        hides.chain(settles).min()
    }

    /// Brings every port's cards up to date with the inventory. The port's
    /// card follows new data during its plug's update window
    /// (`card::port_card`). Another device's card shows whenever the device
    /// has one, and goes as soon as it no longer has one or is gone from
    /// the port; its next one shows it again (`card::device_cards`). A
    /// medium going into a device (`media_in`) shows the card about it
    /// again, the port's card for the device at the port, even after the
    /// port's window and even unchanged: the user just put something in.
    fn advance(&mut self, media_in: &[DeviceId], now: Instant) -> Vec<Effect> {
        let devices = self.inventory.devices_by_port();
        let mut effects = Vec::new();
        for (port, plug) in self.inventory.plugs() {
            let on_port: &[(&DeviceId, &Device)] = devices.get(port).map_or(&[], Vec::as_slice);
            let power = self.inventory.power(port);
            let cards = self.cards.entry(port.clone()).or_default();

            let port_id = CardId::new(port, &CardAbout::Port);
            let medium_at_port =
                card::device_at_port(on_port).is_some_and(|(id, _)| media_in.contains(id));
            // After its window, a medium renders the card settled.
            let phase = following(plug, now).or(medium_at_port.then_some(Phase::Settled));
            let rendered = phase.map(|phase| card::port_card(on_port, power, phase));
            effects.extend(cards.port.advance(port_id, rendered, medium_at_port, now));

            let wanted = card::device_cards(on_port);
            let device_id = |id: &DeviceId| CardId::new(port, &CardAbout::Device(id.clone()));
            cards.devices.retain(|id, state| {
                let present = wanted.contains_key(id);
                if !present && state.is_visible() {
                    effects.push(Effect::Hide { id: device_id(id) });
                }
                present
            });
            for (id, card) in wanted {
                let state = cards.devices.entry(id.clone()).or_default();
                let medium_in = media_in.contains(&id);
                effects.extend(state.advance(device_id(&id), Some(card), medium_in, now));
            }
        }
        effects
    }
}

impl PortCards {
    /// What its cards on screen are about.
    fn visible(&self) -> impl Iterator<Item = CardAbout> + '_ {
        let port = self.port.is_visible().then_some(CardAbout::Port);
        let devices = self
            .devices
            .iter()
            .filter(|(_, state)| state.is_visible())
            .map(|(id, _)| CardAbout::Device(id.clone()));
        port.into_iter().chain(devices)
    }
}

/// The port's card's phase while it follows new data: during the update
/// window of a plug made after startup. A plug from startup never shows its
/// card by itself.
fn following(plug: &Plug, now: Instant) -> Option<Phase> {
    let age = now.duration_since(plug.since()?);
    (age <= UPDATE_WINDOW).then_some(if age < SETTLE {
        Phase::Detecting
    } else {
        Phase::Settled
    })
}

impl CardState {
    /// Shows `rendered` if it differs from the card last shown, or in any
    /// case when `medium_in` (a medium just went into its device), else
    /// hides a visible card whose time is up. A shown card stays
    /// `VISIBLE_FOR` from now, so one call never does both.
    fn advance(
        &mut self,
        id: CardId,
        rendered: Option<Card>,
        medium_in: bool,
        now: Instant,
    ) -> Option<Effect> {
        if let Some(card) = rendered
            && (medium_in || self.last_card() != Some(&card))
        {
            return Some(self.show(id, card, now));
        }
        if let CardState::Visible { card, hide_at } = self
            && *hide_at <= now
        {
            *self = CardState::Hidden { card: card.clone() };
            return Some(Effect::Hide { id });
        }
        None
    }

    /// Shows `card` for `VISIBLE_FOR` from now, whatever was shown before.
    fn show(&mut self, id: CardId, card: Card, now: Instant) -> Effect {
        *self = CardState::Visible {
            card: card.clone(),
            hide_at: now + VISIBLE_FOR,
        };
        Effect::Show { id, card }
    }

    fn last_card(&self) -> Option<&Card> {
        match self {
            CardState::NotShown => None,
            CardState::Visible { card, .. } | CardState::Hidden { card } => Some(card),
        }
    }

    fn hide_at(&self) -> Option<Instant> {
        match self {
            CardState::Visible { hide_at, .. } => Some(*hide_at),
            CardState::NotShown | CardState::Hidden { .. } => None,
        }
    }

    fn is_visible(&self) -> bool {
        matches!(self, CardState::Visible { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::card::Tone;
    use crate::model::fixtures::*;
    use crate::model::observation::{DeviceKind, Medium, UsbCapability, UsbClass};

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
    fn plug_shows_detecting_then_the_speed() {
        let t0 = Instant::now();
        let mut tracker = Tracker::new(reading(&[], &[]), t0);
        let at_plug = tracker.observe(reading(&["port0"], &[]), t0);
        assert_eq!(shown(&at_plug), vec!["port0: Detecting …"]);
        let enumerated = tracker.observe(reading(&["port0"], &[DRIVE]), t0 + ms(400));
        assert_eq!(shown(&enumerated), vec!["port0: 10 Gb/s"]);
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
        assert_eq!(tracker.next_deadline(t0), Some(t0 + SETTLE));
        // Settling doesn't change a card that already has a speed.
        assert!(tracker.tick(t0 + SETTLE).is_empty());
        assert_eq!(tracker.next_deadline(t0 + SETTLE), Some(t0 + VISIBLE_FOR));
        assert_eq!(hidden(&tracker.tick(t0 + VISIBLE_FOR)), vec!["port0"]);
        assert_eq!(tracker.next_deadline(t0 + VISIBLE_FOR), None);
    }

    #[test]
    fn nothing_found_turns_into_no_data_when_settled() {
        let t0 = Instant::now();
        let mut tracker = Tracker::new(reading(&[], &[]), t0);
        tracker.observe(reading(&["port0"], &[]), t0);
        let settled = tracker.tick(t0 + SETTLE);
        let [Effect::Show { card, .. }] = settled.as_slice() else {
            panic!("expected one card, got {settled:?}");
        };
        assert_eq!(
            (card.headline.as_str(), card.tone),
            ("No data", Tone::Neutral)
        );
        // The change restarts the four seconds.
        assert_eq!(
            tracker.next_deadline(t0 + SETTLE),
            Some(t0 + SETTLE + VISIBLE_FOR)
        );
    }

    #[test]
    fn unplug_hides_the_card() {
        let t0 = Instant::now();
        let mut tracker = Tracker::new(reading(&[], &[]), t0);
        tracker.observe(reading(&["port0"], &[DRIVE]), t0);
        let unplugged = tracker.observe(reading(&[], &[]), t0 + ms(1000));
        assert_eq!(hidden(&unplugged), vec!["port0"]);
        assert_eq!(tracker.next_deadline(t0 + ms(1000)), None);
    }

    #[test]
    fn replug_shows_a_new_card() {
        let t0 = Instant::now();
        let mut tracker = Tracker::new(reading(&["port0"], &[DRIVE]), t0);
        tracker.observe(reading(&[], &[]), t0);
        let replugged = tracker.observe(reading(&["port0"], &[DRIVE]), t0 + ms(1000));
        assert_eq!(shown(&replugged), vec!["port0: 10 Gb/s"]);
    }

    #[test]
    fn card_freezes_after_the_update_window() {
        let t0 = Instant::now();
        let mut tracker = Tracker::new(reading(&[], &[]), t0);
        tracker.observe(reading(&["port0"], &[]), t0);
        let late = t0 + UPDATE_WINDOW + ms(1000);
        assert!(shown(&tracker.observe(reading(&["port0"], &[DRIVE]), late)).is_empty());
    }

    #[test]
    fn device_that_disappears_leaves_the_card() {
        let t0 = Instant::now();
        let mut tracker = Tracker::new(reading(&[], &[]), t0);
        tracker.observe(reading(&["port0"], &[DRIVE]), t0);
        let effects = tracker.observe(reading(&["port0"], &[]), t0 + ms(1000));
        assert_eq!(shown(&effects), vec!["port0: Detecting …"]);
    }

    #[test]
    fn a_stick_in_the_hub_gets_its_own_card_and_a_keyboard_none() {
        let t0 = Instant::now();
        let mut tracker = Tracker::new(reading(&[], &[]), t0);
        let effects = tracker.observe(reading(&["port0"], &[HUB, STICK, KEYBOARD]), t0);
        assert_eq!(shown(&effects), ["port0: 5 Gb/s", "port0 2-3.1: 480 Mb/s"]);
    }

    #[test]
    fn a_device_plugged_into_the_hub_after_the_update_window_gets_a_card() {
        let t0 = Instant::now();
        let mut tracker = Tracker::new(reading(&[], &[]), t0);
        tracker.observe(reading(&["port0"], &[HUB]), t0);
        let late = t0 + UPDATE_WINDOW + ms(10_000);
        let keyboard = tracker.observe(reading(&["port0"], &[HUB, KEYBOARD]), late);
        // The port's card has gone by now; the keyboard brings no card.
        assert_eq!(hidden(&keyboard), ["port0"]);
        assert!(shown(&keyboard).is_empty());
        let stick = tracker.observe(reading(&["port0"], &[HUB, KEYBOARD, STICK]), late);
        assert_eq!(shown(&stick), ["port0 2-3.1: 480 Mb/s"]);
    }

    #[test]
    fn each_device_card_has_its_own_timer() {
        let t0 = Instant::now();
        let mut tracker = Tracker::new(reading(&[], &[]), t0);
        tracker.observe(reading(&["port0"], &[HUB, STICK]), t0);
        tracker.observe(reading(&["port0"], &[HUB, STICK, STICK_2]), t0 + ms(2000));
        assert_eq!(
            hidden(&tracker.tick(t0 + VISIBLE_FOR)),
            ["port0", "port0 2-3.1"]
        );
        assert_eq!(
            tracker.next_deadline(t0 + VISIBLE_FOR),
            Some(t0 + ms(2000) + VISIBLE_FOR)
        );
        assert_eq!(
            hidden(&tracker.tick(t0 + ms(2000) + VISIBLE_FOR)),
            ["port0 2-3.2"]
        );
    }

    #[test]
    fn a_device_taken_out_of_the_hub_loses_its_card_at_once() {
        let t0 = Instant::now();
        let mut tracker = Tracker::new(reading(&[], &[]), t0);
        tracker.observe(reading(&["port0"], &[HUB, STICK]), t0);
        let effects = tracker.observe(reading(&["port0"], &[HUB]), t0 + ms(1000));
        assert_eq!(hidden(&effects), ["port0 2-3.1"]);
        assert!(shown(&effects).is_empty());
    }

    #[test]
    fn unplugging_the_port_hides_every_card_of_it_still_showing() {
        let t0 = Instant::now();
        let mut tracker = Tracker::new(reading(&[], &[]), t0);
        tracker.observe(reading(&["port0"], &[HUB, STICK, STICK_2]), t0);
        let effects = tracker.observe(reading(&[], &[]), t0 + ms(1000));
        assert_eq!(hidden(&effects), ["port0", "port0 2-3.1", "port0 2-3.2"]);

        // Plugged again: by the time it is unplugged, only the second
        // stick's card, plugged in later, is still showing.
        let t0 = t0 + ms(2000);
        tracker.observe(reading(&["port0"], &[HUB, STICK]), t0);
        let late = t0 + UPDATE_WINDOW + ms(1000);
        // The port's card and the first stick's have gone by now.
        tracker.observe(reading(&["port0"], &[HUB, STICK, STICK_2]), late);
        let effects = tracker.observe(reading(&[], &[]), late + ms(1000));
        assert_eq!(hidden(&effects), ["port0 2-3.2"]);
        assert_eq!(tracker.next_deadline(late + ms(1000)), None);
    }

    #[test]
    fn a_card_reader_gets_a_card_each_time_a_medium_goes_in() {
        let reader = |medium| {
            (
                "2-3.4",
                DeviceKind::Usb {
                    class: UsbClass::Storage(medium),
                    capability: UsbCapability::Usb2,
                    link_kbps: 480_000,
                },
            )
        };
        let t0 = Instant::now();
        let mut tracker = Tracker::new(reading(&[], &[]), t0);
        let at_plug = tracker.observe(reading(&["port0"], &[HUB, reader(Medium::Empty)]), t0);
        assert_eq!(shown(&at_plug), ["port0: 5 Gb/s"]);
        let late = t0 + UPDATE_WINDOW + ms(10_000);
        let inserted = tracker.observe(reading(&["port0"], &[HUB, reader(Medium::Inserted)]), late);
        assert_eq!(shown(&inserted), ["port0 2-3.4: 480 Mb/s"]);
        // Taking the medium out takes the card away at once, and the next
        // medium brings it back.
        let taken_out = tracker.observe(
            reading(&["port0"], &[HUB, reader(Medium::Empty)]),
            late + ms(1000),
        );
        assert_eq!(hidden(&taken_out), ["port0 2-3.4"]);
        let again = tracker.observe(
            reading(&["port0"], &[HUB, reader(Medium::Inserted)]),
            late + ms(2000),
        );
        assert_eq!(shown(&again), ["port0 2-3.4: 480 Mb/s"]);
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
        let stick = tracker.observe(dock(&[HUB, STICK, KEYBOARD, STICK_2]), later + ms(1000));
        assert_eq!(shown(&stick), ["port0 2-3.2: 480 Mb/s"]);
        let unplugged = tracker.observe(reading(&[], &[]), later + ms(2000));
        assert_eq!(hidden(&unplugged), ["port0 2-3.2"]);
    }

    #[test]
    fn an_unlinked_dock_plugged_in_at_startup_shows_nothing_later() {
        let t0 = Instant::now();
        let mut tracker = Tracker::new(reading(&["port0"], &[HUB, STICK]), t0);
        let later = tracker.observe(reading(&["port0"], &[HUB, STICK, STICK_2]), t0 + ms(60_000));
        assert!(later.is_empty(), "{later:?}");
    }

    #[test]
    fn a_medium_shows_the_ports_card_again_in_the_window_after_it_went() {
        let t0 = Instant::now();
        let mut tracker = Tracker::new(reading(&[], &[]), t0);
        tracker.observe(reading(&["port0"], &[reader(Medium::Empty)]), t0);
        tracker.tick(t0 + SETTLE);
        assert_eq!(hidden(&tracker.tick(t0 + VISIBLE_FOR)), ["port0"]);
        let inserted = tracker.observe(
            reading(&["port0"], &[reader(Medium::Inserted)]),
            t0 + ms(6000),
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
                    class: UsbClass::Storage(medium),
                    capability: UsbCapability::SuperSpeed,
                    link_kbps: 480_000,
                },
            )
        };
        let dock = |medium| linked(reading(&["port0"], &[HUB, reader(medium)]), "2-3", "port0");
        let t0 = Instant::now();
        let mut tracker = Tracker::new(dock(Medium::Empty), t0);
        let inserted = tracker.observe(dock(Medium::Inserted), t0 + ms(60_000));
        assert_eq!(shown(&inserted), ["port0 2-3.4: 480 Mb/s"]);
    }

    #[test]
    fn a_reader_at_the_port_shows_the_ports_card_again_when_a_medium_goes_in() {
        let t0 = Instant::now();
        let mut tracker = Tracker::new(reading(&[], &[]), t0);
        let plugged = tracker.observe(reading(&["port0"], &[reader(Medium::Empty)]), t0);
        assert_eq!(shown(&plugged), ["port0: 480 Mb/s"]);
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
}

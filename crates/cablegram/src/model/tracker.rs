//! Decides when each card appears, changes and disappears, from what the
//! `Inventory` says is plugged in and what changed: each plugged
//! receptacle's own card, and the cards of the devices on it. Time is
//! passed in, so the rules run without a clock.
//!
//! A plug's facts arrive over the first seconds and some of them are
//! replaced on the way: a power-role swap after a first USB-PD contract, a
//! hub that enumerates at USB 2 before USB 3. So a plug shows no card until
//! the receptacle's reading has settled (`QUIET`, `NEGOTIATION_LIMIT`), and
//! then its cards show the settled reading. A device on the receptacle
//! goes through the same steps whenever it is plugged in, so its card also
//! shows only once it has been the same for `QUIET` (`DeviceCard`). A card
//! goes away a few seconds after it last changed (CablePeek, `App.swift`,
//! `Overlay.show`).

use std::collections::BTreeMap;
use std::fmt;
use std::time::{Duration, Instant};

use crate::model::card::{self, Card, OwnCard, UsbPdPhase};
use crate::model::inventory::{Change, Inventory, PLUG_LOOKBACK, Plug, UPDATE_WINDOW};
use crate::model::observation::{Device, DeviceId, Observation, Receptacle};

/// How long a plugged receptacle's reading must stay the same before its
/// cards show it, at most until a Type-C plug's `NEGOTIATION_LIMIT`. It is
/// longer than the longest gap between two steps of one plug seen on the
/// test machine: 1.48 s between a USB4 monitor's first USB-PD contract and
/// its hub enumerating
/// (docs/hardware-findings.md). The kernel's UCSI driver also defers its
/// checks of a new partner by 1 s (`ucsi_pwr_opmode_change`,
/// drivers/usb/typec/ucsi/ucsi.c, v6.18). No spec bounds it: when a
/// dual-role partner swaps power roles is up to its firmware. Being longer
/// than `inventory::PLUG_LOOKBACK` (1 s) also means a socket's cards can't
/// show before a Type-C plug takes its device.
pub const QUIET: Duration = Duration::from_secs(2);
const _: () = assert!(QUIET.as_millis() > PLUG_LOOKBACK.as_millis());

/// How long after the plug USB-PD may still start: the upper bound of
/// tNoResponse, how long a USB-PD source waits for an answer before it
/// gives up, 4.5 to 5.5 s (the range in the comment on `PD_T_NO_RESPONSE`,
/// include/linux/usb/pd.h, v6.18, whose own value is 5000 ms). Until then
/// power without a USB-PD contract isn't shown (`card::UsbPdPhase`), and a
/// Type-C plug's cards show its reading by then even if it never went
/// quiet. A USB socket has no USB-PD, so its cards wait for `QUIET` only.
pub const NEGOTIATION_LIMIT: Duration = Duration::from_millis(5500);
/// A card stays this long after its last change (CablePeek: `seconds = 4`,
/// and CablePeek's README: "It stays for four seconds").
pub const VISIBLE_FOR: Duration = Duration::from_secs(4);

/// Which card: a receptacle's own card, or the card of a device on it.
/// Ordered by receptacle, then its own card before its devices' cards.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct CardId {
    pub receptacle: Receptacle,
    pub about: CardAbout,
}

/// What a card on a receptacle is about.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum CardAbout {
    /// The device at the receptacle, and a Type-C port's power
    /// (`card::port_card`, `card::socket_card`).
    Receptacle,
    /// Another device on the receptacle (`card::device_cards`).
    Device(DeviceId),
}

impl CardId {
    fn new(receptacle: &Receptacle, about: &CardAbout) -> Self {
        CardId {
            receptacle: receptacle.clone(),
            about: about.clone(),
        }
    }
}

/// "port0" for a receptacle's own card, "port0 2-3.1" for a device's: what
/// the journal line of a card starts with.
impl fmt::Display for CardId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.about {
            CardAbout::Receptacle => write!(f, "{}", self.receptacle),
            CardAbout::Device(device) => write!(f, "{} {device}", self.receptacle),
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
    /// The cards of each plugged receptacle. Unplugging it takes them all
    /// away.
    cards: BTreeMap<Receptacle, ReceptacleCards>,
}

/// A receptacle's cards, each with its own timer.
struct ReceptacleCards {
    settling: Settling,
    own: CardState,
    /// A card for each other device on the receptacle for as long as the
    /// device has one (`card::device_cards`).
    devices: BTreeMap<DeviceId, DeviceCard>,
}

/// The card of a device on a receptacle: what the user sees of it, and a
/// version waiting until it has been the same for `QUIET`.
#[derive(Default)]
struct DeviceCard {
    state: CardState,
    pending: Option<PendingCard>,
}

/// A card to show once it has been the same since `since` for `QUIET`.
struct PendingCard {
    card: Card,
    since: Instant,
}

impl DeviceCard {
    /// Takes the device's card in the current reading: a card that is
    /// news (`CardState::is_news`) waits to show, from now unless it was
    /// already waiting.
    fn update(&mut self, card: Card, medium_in: bool, now: Instant) {
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.card == card)
        {
            return;
        }
        self.pending = self
            .state
            .is_news(&card, medium_in)
            .then_some(PendingCard { card, since: now });
    }

    /// When its pending card shows, if it has one.
    fn shows_at(&self) -> Option<Instant> {
        self.pending.as_ref().map(|pending| pending.since + QUIET)
    }

    /// Shows the pending card once it has been the same for `QUIET`, else
    /// hides a visible card whose time is up.
    fn advance(&mut self, id: CardId, now: Instant) -> Option<Effect> {
        if self.shows_at().is_some_and(|at| at <= now)
            && let Some(pending) = self.pending.take()
        {
            return Some(self.state.show(id, pending.card, now));
        }
        self.state.expire(id, now)
    }
}

/// What a receptacle's cards would show once settled.
#[derive(Clone, PartialEq)]
struct Reading {
    own: OwnCard,
    devices: BTreeMap<DeviceId, Card>,
}

/// Whether a receptacle's cards show its reading yet.
enum Settling {
    /// The cards wait. `changed_at` is when `reading` last changed.
    Waiting {
        reading: Reading,
        changed_at: Instant,
    },
    /// The cards show the reading and follow it; a startup plug starts
    /// here.
    Settled,
}

impl Settling {
    /// When the cards show the reading, while they wait: once it has been
    /// the same for `QUIET`, or when USB-PD can no longer start on the plug
    /// (`limit_at`, its `negotiation_ends`), whichever comes first. A
    /// reading that awaits USB-PD waits until then.
    fn settles_at(&self, limit_at: Option<Instant>) -> Option<Instant> {
        let Settling::Waiting {
            reading,
            changed_at,
        } = self
        else {
            return None;
        };
        let quiet_at = *changed_at + QUIET;
        Some(match reading.own {
            OwnCard::AwaitsUsbPd { until } => until,
            OwnCard::Shows(_) => limit_at.map_or(quiet_at, |limit_at| quiet_at.min(limit_at)),
        })
    }

    /// Takes the receptacle's current reading, and settles once its time
    /// has come. Whether it has settled.
    fn update(&mut self, current: &Reading, limit_at: Option<Instant>, now: Instant) -> bool {
        if let Settling::Waiting {
            reading,
            changed_at,
        } = self
            && reading != current
        {
            *reading = current.clone();
            *changed_at = now;
        }
        match self.settles_at(limit_at) {
            Some(at) if at > now => false,
            _ => {
                *self = Settling::Settled;
                true
            }
        }
    }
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
    /// to it later does (`Inventory::devices_by_receptacle`).
    pub fn new(initial: Observation, read_at: Instant) -> Self {
        let inventory = Inventory::new(initial, read_at);
        let cards = {
            let devices = inventory.devices_by_receptacle();
            inventory
                .plugs()
                .map(|(receptacle, _)| {
                    let on_it = devices.get(&receptacle).map_or(&[][..], Vec::as_slice);
                    let seen = card::device_cards(on_it)
                        .into_iter()
                        .map(|(id, card)| {
                            let state = CardState::Hidden { card };
                            (
                                id,
                                DeviceCard {
                                    state,
                                    ..Default::default()
                                },
                            )
                        })
                        .collect();
                    // The own card of a startup plug shows only when a
                    // medium goes into the device at the receptacle.
                    let cards = ReceptacleCards {
                        settling: Settling::Settled,
                        own: CardState::NotShown,
                        devices: seen,
                    };
                    (receptacle, cards)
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
                Change::Unplugged(receptacle) => {
                    if let Some(gone) = self.cards.remove(&receptacle) {
                        effects.extend(gone.visible().map(|about| Effect::Hide {
                            id: CardId::new(&receptacle, &about),
                        }));
                    }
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

    /// When `tick` next has something to do, if ever: a card to hide, a
    /// receptacle whose reading settles, a device card that has been the
    /// same for `QUIET`, or a Type-C port's card to re-render because
    /// USB-PD can no longer start (`negotiation_ends`).
    pub fn next_deadline(&self, now: Instant) -> Option<Instant> {
        let negotiations_end = self
            .inventory
            .plugs()
            .filter_map(|(receptacle, plug)| negotiation_ends(&receptacle, plug));
        let settles = self.inventory.plugs().filter_map(|(receptacle, plug)| {
            let cards = self.cards.get(&receptacle)?;
            cards
                .settling
                .settles_at(negotiation_ends(&receptacle, plug))
        });
        let device_cards_show = self
            .cards
            .values()
            .flat_map(|cards| cards.devices.values().filter_map(DeviceCard::shows_at));
        let hides = self.cards.values().flat_map(|cards| {
            std::iter::once(&cards.own)
                .chain(cards.devices.values().map(|device| &device.state))
                .filter_map(CardState::hide_at)
        });
        // A settle or a device card can be due while its receptacle waits
        // to settle, and a negotiation end stays past: only those still
        // ahead count. A due hide can't wait: only a settled receptacle has
        // a card on screen, and `advance` hides it when due.
        negotiations_end
            .chain(settles)
            .chain(device_cards_show)
            .filter(|t| *t > now)
            .chain(hides)
            .min()
    }

    /// Brings every plugged receptacle's cards up to date with the
    /// inventory: reads what each would show (`Reading`) and passes it to
    /// its cards (`ReceptacleCards::advance`).
    fn advance(&mut self, media_in: &[DeviceId], now: Instant) -> Vec<Effect> {
        let devices = self.inventory.devices_by_receptacle();
        let mut effects = Vec::new();
        for (receptacle, plug) in self.inventory.plugs() {
            let on_it: &[(&DeviceId, &Device)] =
                devices.get(&receptacle).map_or(&[], Vec::as_slice);
            let at_receptacle = card::device_at_receptacle(on_it);
            let own = match &receptacle {
                Receptacle::TypeC(port) => {
                    let phase = phase(&receptacle, plug, now);
                    card::port_card(on_it, self.inventory.power(port), phase)
                }
                Receptacle::Usb(_) => {
                    // A socket is plugged only while it holds a device on
                    // its root-hub port (`Inventory::devices_by_receptacle`).
                    let (_, device) = at_receptacle.expect("a plugged USB socket holds a device");
                    OwnCard::Shows(card::socket_card(device))
                }
            };
            let reading = Reading {
                own,
                devices: card::device_cards(on_it),
            };
            let at_receptacle = at_receptacle.map(|(id, _)| id);
            let cards = self.cards.entry(receptacle.clone()).or_insert_with(|| {
                assert!(
                    plug.since().is_some(),
                    "a receptacle without cards was plugged after startup: Tracker::new gives \
                     every startup plug its cards"
                );
                ReceptacleCards {
                    settling: Settling::Waiting {
                        reading: reading.clone(),
                        changed_at: now,
                    },
                    own: CardState::NotShown,
                    devices: BTreeMap::new(),
                }
            });
            effects.extend(cards.advance(&receptacle, plug, reading, at_receptacle, media_in, now));
        }
        effects
    }
}

impl ReceptacleCards {
    /// Brings the cards of `receptacle`, plugged as `plug`, up to date with
    /// its `reading`; `at_receptacle` is the device its own card is about.
    /// Until the reading settles (`Settling`) no card shows. Then the own
    /// card shows once, follows changes during the plug's window, and shows
    /// again when a medium goes into its device (`media_in`), even
    /// unchanged: the user just put something in. Another device's card
    /// shows once it has been the same for `QUIET` (`DeviceCard`), from
    /// the plug on, and goes as soon as the device no longer has one or is
    /// gone; its next one shows it again.
    fn advance(
        &mut self,
        receptacle: &Receptacle,
        plug: &Plug,
        reading: Reading,
        at_receptacle: Option<&DeviceId>,
        media_in: &[DeviceId],
        now: Instant,
    ) -> Vec<Effect> {
        let mut effects = Vec::new();
        let device_id = |id: &DeviceId| CardId::new(receptacle, &CardAbout::Device(id.clone()));
        self.devices.retain(|id, device| {
            let present = reading.devices.contains_key(id);
            if !present && device.state.is_visible() {
                effects.push(Effect::Hide { id: device_id(id) });
            }
            present
        });
        for (id, card) in &reading.devices {
            let device = self.devices.entry(id.clone()).or_default();
            device.update(card.clone(), media_in.contains(id), now);
        }
        let was_waiting = matches!(self.settling, Settling::Waiting { .. });
        if !self
            .settling
            .update(&reading, negotiation_ends(receptacle, plug), now)
        {
            return effects;
        }
        let medium_at_receptacle = at_receptacle.is_some_and(|id| media_in.contains(id));
        // The own card shows once its reading settles, even after the
        // window (a socket has no limit that keeps it inside).
        let shows = was_waiting || following(plug, now) || medium_at_receptacle;
        let rendered = match reading.own {
            OwnCard::Shows(card) if shows => Some(card),
            OwnCard::Shows(_) | OwnCard::AwaitsUsbPd { .. } => None,
        };
        let own_id = CardId::new(receptacle, &CardAbout::Receptacle);
        effects.extend(
            self.own
                .advance(own_id, rendered, medium_at_receptacle, now),
        );
        for (id, device) in &mut self.devices {
            effects.extend(device.advance(device_id(id), now));
        }
        effects
    }

    /// What its cards on screen are about.
    fn visible(&self) -> impl Iterator<Item = CardAbout> + '_ {
        let own = self.own.is_visible().then_some(CardAbout::Receptacle);
        let devices = self
            .devices
            .iter()
            .filter(|(_, device)| device.state.is_visible())
            .map(|(id, _)| CardAbout::Device(id.clone()));
        own.into_iter().chain(devices)
    }
}

/// Whether the receptacle's own card follows new data: during the update
/// window of a plug made after startup. A plug from startup never shows
/// its card by itself.
fn following(plug: &Plug, now: Instant) -> bool {
    plug.since()
        .is_some_and(|at| now.duration_since(at) <= UPDATE_WINDOW)
}

/// When USB-PD can no longer start on a plug of `receptacle`: its
/// `NEGOTIATION_LIMIT` after a Type-C plug made after startup. `None` for a
/// plug from startup, long past it, and for a USB socket, which has no
/// USB-PD.
fn negotiation_ends(receptacle: &Receptacle, plug: &Plug) -> Option<Instant> {
    match receptacle {
        Receptacle::TypeC(_) => plug.since().map(|at| at + NEGOTIATION_LIMIT),
        Receptacle::Usb(_) => None,
    }
}

/// Whether USB-PD may still start on the plug (`negotiation_ends`).
fn phase(receptacle: &Receptacle, plug: &Plug, now: Instant) -> UsbPdPhase {
    match negotiation_ends(receptacle, plug) {
        Some(until) if now < until => UsbPdPhase::Negotiating { until },
        _ => UsbPdPhase::UsbPdOver,
    }
}

impl CardState {
    /// Whether `card` is worth showing: it isn't the card last shown, or a
    /// medium just went into its device (`medium_in`), which shows even
    /// the same card: the user just put something in.
    fn is_news(&self, card: &Card, medium_in: bool) -> bool {
        medium_in || self.last_card() != Some(card)
    }

    /// Shows `rendered` if it is news (`is_news`), else hides a visible
    /// card whose time is up. A shown card stays `VISIBLE_FOR` from now,
    /// so one call never does both.
    fn advance(
        &mut self,
        id: CardId,
        rendered: Option<Card>,
        medium_in: bool,
        now: Instant,
    ) -> Option<Effect> {
        if let Some(card) = rendered
            && self.is_news(&card, medium_in)
        {
            return Some(self.show(id, card, now));
        }
        self.expire(id, now)
    }

    /// Hides a visible card whose time is up.
    fn expire(&mut self, id: CardId, now: Instant) -> Option<Effect> {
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
mod tests;

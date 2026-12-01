//! Decides when each port's card appears, changes and disappears, and which
//! devices it lists. Time is passed in, so the rules run without a clock.
//!
//! The timing follows CablePeek (`App.swift`, `refresh()` and
//! `Overlay.show`): a card appears on plug, updates while data arrives
//! during the first seconds, and fades out a few seconds after it last
//! changed.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use crate::model::card::{Card, Phase, PowerReport};
use crate::model::observation::{Device, DeviceId, Observation, PortName, Report};

/// After this long the card stops saying "Detecting …" (CablePeek: `age > 3`).
pub const SETTLE: Duration = Duration::from_secs(3);
/// The card follows new data for this long after the plug, then freezes
/// (CablePeek: `age > 8`).
pub const UPDATE_WINDOW: Duration = Duration::from_secs(8);
/// A card stays this long after its last change (CablePeek: `seconds = 4`,
/// and CablePeek's README: "It stays for four seconds").
pub const VISIBLE_FOR: Duration = Duration::from_secs(4);
/// A device that appears up to this long before a plug still belongs to it:
/// USB enumeration and Type-C partner registration are separate kernel
/// paths, so the device can be read first. A chosen bound, not a measured
/// one (docs/DECISIONS.md).
pub const PLUG_LOOKBACK: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Show the card, or replace the one already shown for this port.
    Show { port: PortName, card: Card },
    /// Fade out this port's card.
    Hide { port: PortName },
}

pub struct Tracker {
    /// The most recent reading.
    latest: Observation,
    /// When `latest` was taken.
    read_at: Instant,
    /// Every port with something plugged in; a missing port is unplugged.
    ports: BTreeMap<PortName, PortState>,
    arrivals: Arrivals,
}

enum PortState {
    /// Plugged in when the tracker started; gets no card.
    InUseAtStartup,
    Plugged(Plug),
}

/// One plug of a port, from the reading that first showed it plugged.
struct Plug {
    at: Instant,
    /// The last reading that still showed the port unplugged. Power reports
    /// written before it describe whatever was plugged in earlier.
    unplugged_at: Instant,
    card: CardState,
}

/// What the user sees of a plug's card.
enum CardState {
    /// Only between registering the plug and the tick that follows.
    NotShown,
    Visible {
        card: Card,
        hide_at: Instant,
    },
    /// Faded out. The card is kept so that rendering the same card again
    /// during the update window doesn't bring it back.
    Hidden {
        card: Card,
    },
}

/// When each present device was first read.
struct Arrivals(BTreeMap<DeviceId, Arrival>);

enum Arrival {
    /// Present when the tracker started: belongs to no plug.
    AtStartup,
    At(Instant),
}

impl Tracker {
    /// Starts from the reading taken at launch, read from `read_at` on:
    /// whatever is already plugged in gets no card.
    pub fn new(initial: Observation, read_at: Instant) -> Self {
        let ports = initial
            .ports
            .iter()
            .filter(|(_, port)| port.plugged)
            .map(|(name, _)| (name.clone(), PortState::InUseAtStartup))
            .collect();
        Tracker {
            arrivals: Arrivals::at_startup(&initial.devices),
            latest: initial,
            read_at,
            ports,
        }
    }

    /// Takes a new reading of the hardware, started at `now`.
    pub fn observe(&mut self, reading: Observation, now: Instant) -> Vec<Effect> {
        let previous_read_at = std::mem::replace(&mut self.read_at, now);
        let mut effects = self.forget_unplugged(&reading);
        self.register_plugs(&reading, previous_read_at, now);
        self.arrivals.update(&reading.devices, now);
        self.latest = reading;
        effects.extend(self.tick(now));
        effects
    }

    /// Re-evaluates timing without new data: settling and hiding.
    pub fn tick(&mut self, now: Instant) -> Vec<Effect> {
        let mut devices = devices_by_port(&self.latest.devices, &self.arrivals, &self.ports);
        let mut effects = Vec::new();
        for (name, state) in &mut self.ports {
            let PortState::Plugged(plug) = state else {
                continue;
            };
            let rendered = plug.is_updating(now).then(|| {
                let devices = devices.remove(name).unwrap_or_default();
                let power = plug.power(self.latest.reports.as_ref(), name);
                Card::new(&devices, power, plug.phase(now))
            });
            effects.extend(plug.advance(name, rendered, now));
        }
        effects
    }

    /// When `tick` next has something to do, if ever: a card to hide, or a
    /// card to re-render because its port settles.
    pub fn next_deadline(&self, now: Instant) -> Option<Instant> {
        self.ports
            .values()
            .filter_map(PortState::plug)
            .filter_map(|plug| plug.next_deadline(now))
            .min()
    }

    /// Drops the ports `reading` shows unplugged, hiding their cards.
    fn forget_unplugged(&mut self, reading: &Observation) -> Vec<Effect> {
        let mut effects = Vec::new();
        self.ports.retain(|name, state| {
            let still_plugged = reading.ports.get(name).is_some_and(|p| p.plugged);
            if !still_plugged && state.plug().is_some_and(|plug| plug.card.is_visible()) {
                effects.push(Effect::Hide { port: name.clone() });
            }
            still_plugged
        });
        effects
    }

    /// Starts a plug for each port `reading` shows newly plugged.
    /// `unplugged_at` is the previous reading, the last that showed those
    /// ports unplugged.
    fn register_plugs(&mut self, reading: &Observation, unplugged_at: Instant, now: Instant) {
        for (name, port) in &reading.ports {
            if port.plugged && !self.ports.contains_key(name) {
                let plug = Plug::new(now, unplugged_at);
                self.ports.insert(name.clone(), PortState::Plugged(plug));
            }
        }
    }
}

/// Each plugged port's devices. A device the kernel links to a Type-C port
/// belongs to that port. Otherwise it belongs to the latest plug whose
/// window covers the moment it appeared: most firmware gives no link
/// (docs/port-mapping.md, docs/DECISIONS.md). Takes the tracker's fields
/// rather than the tracker, so `tick` can update the plugs afterwards.
fn devices_by_port<'a>(
    devices: &'a BTreeMap<DeviceId, Device>,
    arrivals: &Arrivals,
    ports: &BTreeMap<PortName, PortState>,
) -> BTreeMap<PortName, Vec<&'a Device>> {
    let plugs: Vec<(&PortName, &Plug)> = ports
        .iter()
        .filter_map(|(name, state)| Some((name, state.plug()?)))
        .collect();
    let mut by_port: BTreeMap<PortName, Vec<&Device>> = BTreeMap::new();
    for (id, device) in devices {
        let Some(appeared) = arrivals.after_startup(id) else {
            continue;
        };
        let owner = match &device.linked_port {
            Some(port) => ports
                .get_key_value(port)
                .filter(|(_, state)| state.plug().is_some())
                .map(|(name, _)| name),
            None => plugs
                .iter()
                .filter(|(_, plug)| plug.covers(appeared))
                .max_by_key(|(_, plug)| plug.at)
                .map(|(name, _)| *name),
        };
        if let Some(port) = owner {
            by_port.entry(port.clone()).or_default().push(device);
        }
    }
    by_port
}

impl PortState {
    fn plug(&self) -> Option<&Plug> {
        match self {
            PortState::Plugged(plug) => Some(plug),
            PortState::InUseAtStartup => None,
        }
    }
}

impl Plug {
    fn new(at: Instant, unplugged_at: Instant) -> Self {
        Plug {
            at,
            unplugged_at,
            card: CardState::NotShown,
        }
    }

    fn phase(&self, now: Instant) -> Phase {
        if now.duration_since(self.at) < SETTLE {
            Phase::Detecting
        } else {
            Phase::Settled
        }
    }

    fn is_updating(&self, now: Instant) -> bool {
        now.duration_since(self.at) <= UPDATE_WINDOW
    }

    /// Whether a device that appeared at `appeared` falls in this plug's
    /// window: from `PLUG_LOOKBACK` before it to the end of its updates.
    fn covers(&self, appeared: Instant) -> bool {
        appeared + PLUG_LOOKBACK >= self.at && appeared <= self.at + UPDATE_WINDOW
    }

    /// What the helper says about this plug's power. A report written
    /// before the last reading that showed the port unplugged describes
    /// whatever was plugged in earlier.
    fn power<'a>(
        &self,
        reports: Option<&'a BTreeMap<PortName, Report>>,
        port: &PortName,
    ) -> PowerReport<'a> {
        let Some(reports) = reports else {
            return PowerReport::HelperNotRunning;
        };
        match reports.get(port) {
            Some(report) if report.written_at >= self.unplugged_at => {
                PowerReport::Known(&report.power)
            }
            _ => PowerReport::Missing,
        }
    }

    /// The card's hide time, or the settle time while it is ahead.
    fn next_deadline(&self, now: Instant) -> Option<Instant> {
        let settles = Some(self.at + SETTLE).filter(|t| *t > now);
        [self.card.hide_at(), settles].into_iter().flatten().min()
    }

    /// Shows `rendered` if it differs from the card last shown, else hides
    /// a visible card whose time is up. A shown card stays `VISIBLE_FOR`
    /// from now, so one call never does both.
    fn advance(&mut self, port: &PortName, rendered: Option<Card>, now: Instant) -> Option<Effect> {
        if let Some(card) = rendered
            && self.card.last_card() != Some(&card)
        {
            self.card = CardState::Visible {
                card: card.clone(),
                hide_at: now + VISIBLE_FOR,
            };
            return Some(Effect::Show {
                port: port.clone(),
                card,
            });
        }
        if let CardState::Visible { card, hide_at } = &self.card
            && *hide_at <= now
        {
            self.card = CardState::Hidden { card: card.clone() };
            return Some(Effect::Hide { port: port.clone() });
        }
        None
    }
}

impl CardState {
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

impl Arrivals {
    fn at_startup(devices: &BTreeMap<DeviceId, Device>) -> Self {
        Arrivals(
            devices
                .keys()
                .map(|id| (id.clone(), Arrival::AtStartup))
                .collect(),
        )
    }

    /// Records devices new in `devices` as appearing `now`, and forgets the
    /// ones that are gone.
    fn update(&mut self, devices: &BTreeMap<DeviceId, Device>, now: Instant) {
        self.0.retain(|id, _| devices.contains_key(id));
        for id in devices.keys() {
            self.0.entry(id.clone()).or_insert(Arrival::At(now));
        }
    }

    /// When a device that appeared after startup was first read.
    fn after_startup(&self, id: &DeviceId) -> Option<Instant> {
        match self.0.get(id)? {
            Arrival::At(at) => Some(*at),
            Arrival::AtStartup => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::card::Tone;
    use crate::model::observation::{
        Device, DeviceKind, Medium, Port, Report, UsbCapability, UsbClass, UsbPosition,
    };
    use cablegram_report::PortPower;
    use ucsi::{PdContract, Pdo, PowerRole, SourcePdos};

    fn port(name: &str) -> PortName {
        PortName(name.into())
    }

    /// A reading with the given ports plugged and devices present.
    fn reading(plugged: &[&str], devices: &[(&str, DeviceKind)]) -> Observation {
        let mut obs = Observation {
            reports: Some(BTreeMap::new()),
            ..Observation::default()
        };
        for name in ["port0", "port1"] {
            let p = Port {
                plugged: plugged.contains(&name),
            };
            obs.ports.insert(port(name), p);
        }
        for (id, kind) in devices {
            let d = Device {
                name: id.to_string(),
                kind: *kind,
                linked_port: None,
            };
            let id = DeviceId::Usb {
                bus_port: id.to_string(),
            };
            obs.devices.insert(id, d);
        }
        obs
    }

    /// Sets a port's report to a 20 V contract at `current_ma`.
    fn with_power(
        mut obs: Observation,
        name: &str,
        current_ma: u32,
        written_at: Instant,
    ) -> Observation {
        let fixed = |voltage_mv, max_current_ma| Pdo::Fixed {
            voltage_mv,
            max_current_ma,
        };
        let pdos = SourcePdos::new(vec![fixed(5_000, 3_000), fixed(20_000, 4_500)]).unwrap();
        // pd.h: object position 2 at bit 28, the current in 10 mA units at
        // bits 10 and 0.
        let rdo = (2 << 28) | ((current_ma / 10) << 10) | (current_ma / 10);
        let power = PortPower::Contract {
            role: PowerRole::Sink,
            contract: PdContract::new(rdo, pdos).unwrap(),
        };
        obs.reports
            .get_or_insert_default()
            .insert(port(name), Report { power, written_at });
        obs
    }

    fn shown(effects: &[Effect]) -> Vec<(String, String)> {
        effects
            .iter()
            .filter_map(|e| match e {
                Effect::Show { port, card } => Some((port.0.clone(), card.headline.clone())),
                Effect::Hide { .. } => None,
            })
            .collect()
    }

    fn hidden(effects: &[Effect]) -> Vec<String> {
        effects
            .iter()
            .filter_map(|e| match e {
                Effect::Hide { port } => Some(port.0.clone()),
                Effect::Show { .. } => None,
            })
            .collect()
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    const DRIVE: (&str, DeviceKind) = (
        "2-1",
        DeviceKind::Usb {
            class: UsbClass::Storage(Medium::Inserted),
            capability: UsbCapability::SuperSpeed,
            position: UsbPosition::RootPort,
            link_kbps: 10_000_000,
        },
    );

    #[test]
    fn ports_in_use_at_startup_get_no_card() {
        let t0 = Instant::now();
        let mut tracker = Tracker::new(reading(&["port1"], &[DRIVE]), t0);
        assert!(
            tracker
                .observe(reading(&["port1"], &[DRIVE]), t0)
                .is_empty()
        );
        assert_eq!(tracker.next_deadline(t0), None);
    }

    #[test]
    fn plug_shows_detecting_then_the_speed() {
        let t0 = Instant::now();
        let mut tracker = Tracker::new(reading(&[], &[]), t0);
        let at_plug = tracker.observe(reading(&["port0"], &[]), t0);
        assert_eq!(
            shown(&at_plug),
            vec![("port0".into(), "Detecting …".into())]
        );
        let enumerated = tracker.observe(reading(&["port0"], &[DRIVE]), t0 + ms(400));
        assert_eq!(shown(&enumerated), vec![("port0".into(), "10 Gb/s".into())]);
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
        assert_eq!(shown(&replugged), vec![("port0".into(), "10 Gb/s".into())]);
    }

    #[test]
    fn devices_present_long_before_the_plug_are_not_attributed() {
        let t0 = Instant::now();
        let webcam = (
            "2-2",
            DeviceKind::Usb {
                class: UsbClass::Other,
                capability: UsbCapability::Usb2,
                position: UsbPosition::RootPort,
                link_kbps: 480_000,
            },
        );
        let mut tracker = Tracker::new(reading(&[], &[]), t0);
        tracker.observe(reading(&[], &[webcam]), t0);
        let effects = tracker.observe(reading(&["port0"], &[webcam]), t0 + PLUG_LOOKBACK + ms(1));
        assert_eq!(
            shown(&effects),
            vec![("port0".into(), "Detecting …".into())]
        );
    }

    #[test]
    fn device_enumerated_just_before_the_partner_is_attributed() {
        let t0 = Instant::now();
        let mut tracker = Tracker::new(reading(&[], &[]), t0);
        assert!(tracker.observe(reading(&[], &[DRIVE]), t0).is_empty());
        let effects = tracker.observe(reading(&["port0"], &[DRIVE]), t0 + ms(300));
        assert_eq!(shown(&effects), vec![("port0".into(), "10 Gb/s".into())]);
    }

    #[test]
    fn new_devices_go_to_the_most_recent_plug() {
        let t0 = Instant::now();
        let mut tracker = Tracker::new(reading(&[], &[]), t0);
        tracker.observe(reading(&["port0"], &[]), t0);
        tracker.observe(reading(&["port0", "port1"], &[]), t0 + ms(2000));
        let effects = tracker.observe(reading(&["port0", "port1"], &[DRIVE]), t0 + ms(2500));
        assert_eq!(shown(&effects), vec![("port1".into(), "10 Gb/s".into())]);
    }

    #[test]
    fn device_just_before_a_second_plug_goes_to_that_plug() {
        let t0 = Instant::now();
        let mut tracker = Tracker::new(reading(&[], &[]), t0);
        tracker.observe(reading(&["port0"], &[]), t0);
        // The drive enumerates while port0's card is still updating, and
        // port1's partner registers 300 ms later.
        let first = tracker.observe(reading(&["port0"], &[DRIVE]), t0 + ms(3000));
        assert_eq!(shown(&first), vec![("port0".into(), "10 Gb/s".into())]);
        let effects = tracker.observe(reading(&["port0", "port1"], &[DRIVE]), t0 + ms(3300));
        // The drive moves to port1; port0, settled by now, has nothing left.
        assert_eq!(
            shown(&effects),
            vec![
                ("port0".into(), "No data".into()),
                ("port1".into(), "10 Gb/s".into())
            ]
        );
    }

    #[test]
    fn kernel_linked_device_goes_to_its_port_when_two_plug_at_once() {
        let t0 = Instant::now();
        let mut tracker = Tracker::new(reading(&[], &[]), t0);
        let mut obs = reading(&["port0", "port1"], &[DRIVE]);
        obs.devices
            .get_mut(&DeviceId::Usb {
                bus_port: "2-1".into(),
            })
            .unwrap()
            .linked_port = Some(port("port0"));
        // Both plugged in the same reading: timing alone can't separate them.
        let effects = tracker.observe(obs, t0);
        assert_eq!(
            shown(&effects),
            vec![
                ("port0".into(), "10 Gb/s".into()),
                ("port1".into(), "Detecting …".into())
            ]
        );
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
        assert_eq!(
            shown(&effects),
            vec![("port0".into(), "Detecting …".into())]
        );
    }

    #[test]
    fn report_from_before_the_unplugged_reading_is_ignored() {
        let t0 = Instant::now();
        // The previous charger's report, still on disk when the new one plugs in.
        let stale = |obs| with_power(obs, "port1", 4_500, t0);
        let mut tracker = Tracker::new(stale(reading(&[], &[])), t0 + ms(50));
        let effects = tracker.observe(stale(reading(&["port1"], &[])), t0 + ms(100));
        assert_eq!(
            shown(&effects),
            vec![("port1".into(), "Detecting …".into())]
        );
        let fresh = with_power(reading(&["port1"], &[]), "port1", 1_500, t0 + ms(600));
        let effects = tracker.observe(fresh, t0 + ms(700));
        assert_eq!(shown(&effects), vec![("port1".into(), "30 W".into())]);
    }

    #[test]
    fn report_written_between_the_readings_belongs_to_the_plug() {
        let t0 = Instant::now();
        let mut tracker = Tracker::new(reading(&[], &[]), t0);
        // The helper wrote its report before the popup's debounced reading.
        let obs = with_power(reading(&["port1"], &[]), "port1", 4_500, t0 + ms(50));
        let effects = tracker.observe(obs, t0 + ms(100));
        assert_eq!(shown(&effects), vec![("port1".into(), "90 W".into())]);
    }
}

//! Decides when each port's card appears, changes and disappears, and which
//! devices it lists. Time is passed in, so the rules run without a clock.
//!
//! The timing follows CablePeek (`App.swift`, `refresh()` and
//! `Overlay.show`): a card appears on plug, updates while data arrives
//! during the first seconds, and fades out a few seconds after it last
//! changed.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use crate::card::{self, Card, Phase};
use crate::observation::{DeviceId, Observation, PortName, PowerReport};

/// After this long the card stops saying "Detecting …" (CablePeek: `age > 3`).
pub const SETTLE: Duration = Duration::from_secs(3);
/// The card follows new data for this long after the plug, then freezes
/// (CablePeek: `age > 8`).
pub const UPDATE_WINDOW: Duration = Duration::from_secs(8);
/// A card stays this long after its last change (CablePeek: `seconds = 4`,
/// and the README's "It stays for four seconds").
pub const VISIBLE_FOR: Duration = Duration::from_secs(4);
/// A device that appears up to this long before a plug still belongs to it:
/// USB enumeration and Type-C partner registration are separate kernel
/// paths, so the device can be read first. A chosen bound, not a measured
/// one (docs/DECISIONS.md).
pub const PLUG_LOOKBACK: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Show the card, or replace the one already shown for this port.
    Show {
        port: PortName,
        card: Card,
    },
    Hide {
        port: PortName,
    },
}

pub struct Tracker {
    last: Observation,
    /// When `last` was read.
    last_read_at: Instant,
    ports: BTreeMap<PortName, PortState>,
    /// When each device that appeared after startup was first read.
    appeared: BTreeMap<DeviceId, Instant>,
}

enum PortState {
    /// Plugged in when the tracker started; gets no card.
    InUseAtStartup,
    Plugged(Plug),
}

struct Plug {
    at: Instant,
    /// The last reading that still showed the port unplugged. Power reports
    /// written before it describe whatever was plugged in earlier.
    unplugged_at: Instant,
    shown: Option<ShownCard>,
}

struct ShownCard {
    card: Card,
    /// `None` once the card has been hidden.
    hide_at: Option<Instant>,
}

impl Plug {
    fn updating(&self, now: Instant) -> bool {
        now.duration_since(self.at) <= UPDATE_WINDOW
    }

    /// Whether a device that appeared at `appeared` falls in this plug's
    /// window: from `PLUG_LOOKBACK` before it to the end of its updates.
    fn covers(&self, appeared: Instant) -> bool {
        appeared + PLUG_LOOKBACK >= self.at && appeared <= self.at + UPDATE_WINDOW
    }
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
            last: initial,
            last_read_at: read_at,
            ports,
            appeared: BTreeMap::new(),
        }
    }

    /// Takes a new reading of the hardware, started at `now`.
    pub fn observe(&mut self, observation: Observation, now: Instant) -> Vec<Effect> {
        let mut effects = Vec::new();

        self.ports.retain(|name, state| {
            let still_plugged = observation.ports.get(name).is_some_and(|p| p.plugged);
            let visible = matches!(state, PortState::Plugged(p) if p.shown.as_ref().is_some_and(|s| s.hide_at.is_some()));
            if !still_plugged && visible {
                effects.push(Effect::Hide { port: name.clone() });
            }
            still_plugged
        });
        for (name, port) in &observation.ports {
            if port.plugged && !self.ports.contains_key(name) {
                let plug = Plug {
                    at: now,
                    unplugged_at: self.last_read_at,
                    shown: None,
                };
                self.ports.insert(name.clone(), PortState::Plugged(plug));
            }
        }

        for id in observation.devices.keys() {
            if !self.last.devices.contains_key(id) {
                self.appeared.insert(id.clone(), now);
            }
        }
        self.appeared
            .retain(|id, _| observation.devices.contains_key(id));

        self.last = observation;
        self.last_read_at = now;
        effects.extend(self.tick(now));
        effects
    }

    /// Re-evaluates timing without new data: settling and hiding.
    pub fn tick(&mut self, now: Instant) -> Vec<Effect> {
        let owners = self.device_owners();
        let mut effects = Vec::new();
        for (name, state) in &mut self.ports {
            let PortState::Plugged(plug) = state else {
                continue;
            };
            if plug.updating(now) {
                let devices = owners
                    .iter()
                    .filter(|(_, owner)| *owner == name)
                    .map(|(id, _)| id);
                let card = render(&self.last, name, plug, devices, now);
                if plug.shown.as_ref().map(|s| &s.card) != Some(&card) {
                    plug.shown = Some(ShownCard {
                        card: card.clone(),
                        hide_at: Some(now + VISIBLE_FOR),
                    });
                    effects.push(Effect::Show {
                        port: name.clone(),
                        card,
                    });
                }
            }
            if let Some(shown) = &mut plug.shown
                && shown.hide_at.is_some_and(|t| t <= now)
            {
                shown.hide_at = None;
                effects.push(Effect::Hide { port: name.clone() });
            }
        }
        effects
    }

    /// When `tick` next has something to do, if ever: a card to hide, or a
    /// card to re-render because its port settles.
    pub fn next_deadline(&self, now: Instant) -> Option<Instant> {
        self.ports
            .values()
            .filter_map(|state| match state {
                PortState::Plugged(plug) => Some(plug),
                PortState::InUseAtStartup => None,
            })
            .flat_map(|plug| {
                let hides = plug.shown.as_ref().and_then(|s| s.hide_at);
                let settles = Some(plug.at + SETTLE).filter(|t| *t > now);
                [hides, settles]
            })
            .flatten()
            .min()
    }

    /// Each device's port. A device the kernel links to a Type-C port
    /// belongs to that port. Otherwise it belongs to the latest plug whose
    /// window covers the moment it appeared: most firmware gives no link
    /// (docs/port-mapping.md, docs/DECISIONS.md).
    fn device_owners(&self) -> BTreeMap<DeviceId, PortName> {
        self.appeared
            .iter()
            .filter_map(|(id, appeared)| {
                // `observe` keeps `appeared` a subset of `last.devices`.
                let owner = match &self.last.devices[id].linked_port {
                    Some(port) => self.is_open_plug(port).then(|| port.clone()),
                    None => self.latest_plug_covering(*appeared),
                }?;
                Some((id.clone(), owner))
            })
            .collect()
    }

    fn is_open_plug(&self, port: &PortName) -> bool {
        matches!(self.ports.get(port), Some(PortState::Plugged(_)))
    }

    fn latest_plug_covering(&self, appeared: Instant) -> Option<PortName> {
        self.ports
            .iter()
            .filter_map(|(name, state)| match state {
                PortState::Plugged(plug) if plug.covers(appeared) => Some((plug.at, name)),
                PortState::Plugged(_) | PortState::InUseAtStartup => None,
            })
            .max()
            .map(|(_, name)| name.clone())
    }
}

fn render<'a>(
    last: &Observation,
    name: &PortName,
    plug: &Plug,
    devices: impl Iterator<Item = &'a DeviceId>,
    now: Instant,
) -> Card {
    let devices: Vec<_> = devices.filter_map(|id| last.devices.get(id)).collect();
    let phase = if now.duration_since(plug.at) < SETTLE {
        Phase::Detecting
    } else {
        Phase::Settled
    };
    let power = match &last.reports {
        None => PowerReport::HelperNotRunning,
        // A report written before the last reading that showed the port
        // unplugged describes whatever was plugged in earlier.
        Some(reports) => match reports.get(name) {
            Some(report) if report.written_at >= plug.unplugged_at => {
                PowerReport::Known(&report.power)
            }
            _ => PowerReport::Missing,
        },
    };
    card::card(&devices, power, phase)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::card::Tone;
    use crate::observation::{Device, DeviceKind, Port, Report};
    use cablegram_report::PortPower;
    use ucsi::{Contract, PowerRole};

    fn port(name: &str) -> PortName {
        PortName(name.into())
    }

    /// A reading with the given ports plugged and devices present.
    fn reading(plugged: &[&str], devices: &[(&str, DeviceKind, u32)]) -> Observation {
        let mut obs = Observation {
            reports: Some(BTreeMap::new()),
            ..Observation::default()
        };
        for name in ["port0", "port1"] {
            let p = Port {
                plugged: plugged.contains(&name),
                firmware_position: None,
            };
            obs.ports.insert(port(name), p);
        }
        for (id, kind, mbps) in devices {
            let d = Device {
                name: id.to_string(),
                kind: *kind,
                link_kbps: mbps * 1000,
                linked_port: None,
            };
            obs.devices.insert(DeviceId(id.to_string()), d);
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
        let power = PortPower::Contract {
            role: PowerRole::Sink,
            contract: Contract {
                object_position: 1,
                voltage_mv: 20_000,
                current_ma,
            },
            source_pdos: Vec::new(),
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

    const DRIVE: (&str, DeviceKind, u32) = ("drive", DeviceKind::UsbStorage, 10_000);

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
        let webcam = ("webcam", DeviceKind::Usb, 480);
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
            .get_mut(&DeviceId("drive".into()))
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

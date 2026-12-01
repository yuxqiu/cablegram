//! What is plugged in, kept up to date reading by reading whether or not a
//! card shows: each Type-C port with a partner, the USB and USB4 devices on
//! it, and their media and power, including what was there when cablegram
//! started. `update` reports what changed; `tracker` turns that into cards.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use cablegram_report::PortPower;

use crate::model::observation::{
    Attachment, Device, DeviceId, DeviceKind, Medium, Observation, PortName, UsbClass,
};

/// A plug's window: a port's card follows new data for this long after the
/// plug (CablePeek: `age > 8`), and a root device without a kernel link
/// that appears in it belongs to the plug.
pub const UPDATE_WINDOW: Duration = Duration::from_secs(8);
/// A device that appears up to this long before a plug still belongs to it:
/// USB enumeration and Type-C partner registration are separate kernel
/// paths, so the device can be read first. A chosen bound, not a measured
/// one (docs/DECISIONS.md).
pub const PLUG_LOOKBACK: Duration = Duration::from_secs(1);

pub struct Inventory {
    /// The most recent reading.
    latest: Observation,
    /// When `latest` was taken.
    read_at: Instant,
    /// Every port with a partner; a missing port is unplugged.
    plugs: BTreeMap<PortName, Plug>,
    /// When each present device was first read.
    arrivals: BTreeMap<DeviceId, Arrival>,
}

/// One plug of a port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plug {
    /// Plugged in when cablegram started.
    AtStartup,
    /// Plugged in at `at`, the reading that first showed it.
    /// `unplugged_at` is the last reading that still showed the port
    /// unplugged: power reports written before it describe whatever was
    /// plugged in earlier.
    At { at: Instant, unplugged_at: Instant },
}

impl Plug {
    /// When the plug happened, for one after startup.
    pub fn since(&self) -> Option<Instant> {
        match self {
            Plug::At { at, .. } => Some(*at),
            Plug::AtStartup => None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Arrival {
    AtStartup,
    At(Instant),
}

/// What the helper says about a port's power, keeping only a report
/// written for the current plug (`Inventory::power`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PowerReport<'a> {
    HelperNotRunning,
    /// The helper runs but has no report for this plug yet.
    Missing,
    Known(&'a PortPower),
}

/// What a reading changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    Unplugged(PortName),
    /// A medium went into a drive, such as a card into a reader.
    MediumIn(DeviceId),
}

impl Inventory {
    /// Starts from the reading taken at launch, read from `read_at` on.
    pub fn new(initial: Observation, read_at: Instant) -> Self {
        let plugs = initial
            .ports
            .iter()
            .filter(|(_, port)| port.plugged)
            .map(|(name, _)| (name.clone(), Plug::AtStartup))
            .collect();
        Inventory {
            plugs,
            arrivals: initial
                .devices
                .keys()
                .map(|id| (id.clone(), Arrival::AtStartup))
                .collect(),
            latest: initial,
            read_at,
        }
    }

    /// Takes a new reading of the hardware, started at `now`, and says what
    /// changed.
    pub fn update(&mut self, reading: Observation, now: Instant) -> Vec<Change> {
        let unplugged_at = std::mem::replace(&mut self.read_at, now);
        let mut changes = Vec::new();
        self.plugs.retain(|name, _| {
            let still_plugged = reading.ports.get(name).is_some_and(|p| p.plugged);
            if !still_plugged {
                changes.push(Change::Unplugged(name.clone()));
            }
            still_plugged
        });
        for (name, port) in &reading.ports {
            if port.plugged && !self.plugs.contains_key(name) {
                let plug = Plug::At {
                    at: now,
                    unplugged_at,
                };
                self.plugs.insert(name.clone(), plug);
            }
        }
        self.arrivals
            .retain(|id, _| reading.devices.contains_key(id));
        for id in reading.devices.keys() {
            self.arrivals.entry(id.clone()).or_insert(Arrival::At(now));
        }
        let previous = std::mem::replace(&mut self.latest, reading);
        for (id, device) in &self.latest.devices {
            let was_empty = previous
                .devices
                .get(id)
                .is_some_and(|d| medium(d) == Some(Medium::Empty));
            if was_empty && medium(device) == Some(Medium::Inserted) {
                changes.push(Change::MediumIn(id.clone()));
            }
        }
        changes
    }

    /// Every plugged port.
    pub fn plugs(&self) -> impl Iterator<Item = (&PortName, &Plug)> {
        self.plugs.iter()
    }

    /// Each plugged port's devices, including those present at startup.
    /// A device behind a hub belongs wherever its root device (the one on
    /// the root-hub port above it) belongs, whenever it appeared: that is
    /// the USB tree, and it holds for a device plugged into a dock long
    /// after the dock. A root device belongs to the Type-C port the kernel
    /// links it to. Without a link (most firmware, docs/port-mapping.md),
    /// one that appeared after startup belongs to the latest plug whose
    /// window covers the moment it appeared; one present at startup belongs
    /// to no port, nor does anything behind it, since there is no evidence
    /// of where it came through (docs/DECISIONS.md).
    pub fn devices_by_port(&self) -> BTreeMap<&PortName, Vec<(&DeviceId, &Device)>> {
        let mut by_port: BTreeMap<&PortName, Vec<(&DeviceId, &Device)>> = BTreeMap::new();
        for (id, device) in &self.latest.devices {
            if let Some(port) = self.owner(id) {
                by_port.entry(port).or_default().push((id, device));
            }
        }
        by_port
    }

    /// What the helper says about this port's power. A report written
    /// before the last reading that showed the port unplugged describes
    /// whatever was plugged in earlier; a plug from startup has no such
    /// reading.
    pub fn power(&self, port: &PortName) -> PowerReport<'_> {
        let Some(reports) = &self.latest.reports else {
            return PowerReport::HelperNotRunning;
        };
        let report = reports
            .get(port)
            .filter(|report| match self.plugs.get(port) {
                Some(Plug::At { unplugged_at, .. }) => report.written_at >= *unplugged_at,
                Some(Plug::AtStartup) | None => true,
            });
        match report {
            Some(report) => PowerReport::Known(&report.power),
            None => PowerReport::Missing,
        }
    }

    /// The plugged port the device `id` belongs to (`devices_by_port`).
    fn owner(&self, id: &DeviceId) -> Option<&PortName> {
        let devices = &self.latest.devices;
        let root = match &devices.get(id)?.attachment {
            Attachment::AtRoot { .. } => id,
            Attachment::BehindHub { root, .. } => root,
        };
        match &devices.get(root)?.attachment {
            Attachment::BehindHub { .. } => {
                unreachable!(
                    "{root:?} is on a root-hub port: input::sysfs names only those as roots"
                )
            }
            Attachment::AtRoot {
                linked_port: Some(port),
            } => self.plugs.get_key_value(port).map(|(name, _)| name),
            Attachment::AtRoot { linked_port: None } => match self.arrivals.get(root)? {
                Arrival::At(appeared) => self
                    .plugs
                    .iter()
                    .filter_map(|(name, plug)| Some((name, plug.since()?)))
                    .filter(|(_, at)| covers(*at, *appeared))
                    .max_by_key(|(_, at)| *at)
                    .map(|(name, _)| name),
                // Nothing says which port it came through: no guess.
                Arrival::AtStartup => None,
            },
        }
    }
}

/// Whether a device that appeared at `appeared` falls in the window of a
/// plug at `plugged`: from `PLUG_LOOKBACK` before it to the end of its
/// updates.
fn covers(plugged: Instant, appeared: Instant) -> bool {
    appeared + PLUG_LOOKBACK >= plugged && appeared <= plugged + UPDATE_WINDOW
}

/// A drive's medium; `None` for anything that isn't a drive.
fn medium(device: &Device) -> Option<Medium> {
    match device.kind {
        DeviceKind::Usb {
            class: UsbClass::Storage(medium),
            ..
        } => Some(medium),
        DeviceKind::Usb { .. } | DeviceKind::Usb4(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::fixtures::*;

    /// Where each device is placed, as "port0 2-3.1".
    fn placed(inventory: &Inventory) -> Vec<String> {
        inventory
            .devices_by_port()
            .into_iter()
            .flat_map(|(port, devices)| {
                devices
                    .into_iter()
                    .map(move |(id, _)| format!("{port} {id}"))
            })
            .collect()
    }

    #[test]
    fn a_device_present_long_before_the_plug_is_not_placed() {
        let t0 = Instant::now();
        let mut inventory = Inventory::new(reading(&[], &[]), t0);
        inventory.update(reading(&[], &[DRIVE]), t0);
        inventory.update(reading(&["port0"], &[DRIVE]), t0 + PLUG_LOOKBACK + ms(1));
        assert!(placed(&inventory).is_empty());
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
    fn a_root_device_after_the_window_is_not_placed() {
        let t0 = Instant::now();
        let mut inventory = Inventory::new(reading(&[], &[]), t0);
        inventory.update(reading(&["port0"], &[]), t0);
        inventory.update(reading(&["port0"], &[DRIVE]), t0 + UPDATE_WINDOW + ms(1));
        assert!(placed(&inventory).is_empty());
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
    fn devices_present_at_startup_without_a_kernel_link_are_not_placed() {
        let t0 = Instant::now();
        let mut inventory = Inventory::new(reading(&["port1"], &[HUB, STICK]), t0);
        assert!(placed(&inventory).is_empty());
        // Nor is anything plugged into them later.
        inventory.update(reading(&["port1"], &[HUB, STICK, STICK_2]), t0 + ms(60_000));
        assert!(placed(&inventory).is_empty());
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
            [Change::Unplugged(port("port0"))]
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
        // The helper can write before the popup's debounced reading: after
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
}

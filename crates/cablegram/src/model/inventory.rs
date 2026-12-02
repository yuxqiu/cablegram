//! What is plugged in, kept up to date reading by reading whether or not a
//! card shows: each Type-C port with a partner and each USB socket with a
//! device of its own, the USB and USB4 devices on each, and their media and
//! power, including what was there when cablegram started. `update`
//! reports what changed; `tracker` turns that into cards.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use cablegram_report::PortPower;

use crate::model::observation::{
    Attachment, Device, DeviceId, DeviceKind, Medium, Observation, PortName, Receptacle, RootPort,
    UsbAccess, UsbClass, UsbSocket,
};

/// A plug's window: a receptacle's own card follows new data for this long
/// after the plug (CablePeek: `age > 8`), and a root device without a
/// kernel link that appears in it belongs to a Type-C plug.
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
    /// Every Type-C port with a partner; a missing one is unplugged.
    typec_plugs: BTreeMap<PortName, Plug>,
    /// Every USB socket holding a root device that belongs to it
    /// (their `Origin`, which reads `typec_plugs`); a missing one is
    /// unplugged.
    socket_plugs: BTreeMap<UsbSocket, Plug>,
    /// Every present root device (one on a root-hub or USB4 port).
    roots: BTreeMap<DeviceId, RootDevice>,
}

/// A present root device.
struct RootDevice {
    /// When it was first read; `None` for one present at startup.
    appeared: Option<Instant>,
    /// Where it came in (`derive_origin`), worked out while a Type-C
    /// plug can still claim it and kept after: a plug that ends later
    /// doesn't move what it brought to a socket as if just plugged in.
    origin: Origin,
}

/// Where a root device came in.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Origin {
    /// The kernel links its port to this Type-C port: it belongs to every
    /// plug of the port.
    Linked(PortName),
    /// The plug of `port` made at `plugged_at` claimed it by timing: it
    /// belongs to that plug only, so a later plug of the port doesn't show
    /// it as its own.
    Claimed {
        port: PortName,
        plugged_at: Instant,
    },
    Socket(UsbSocket),
    /// A USB4 router outside any plug's window.
    Nowhere,
}

/// One plug of a receptacle.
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
    Unplugged(Receptacle),
    /// A medium went into a drive, such as a card into a reader.
    MediumIn(DeviceId),
}

impl Inventory {
    /// Starts from the reading taken at launch, read from `read_at` on.
    pub fn new(initial: Observation, read_at: Instant) -> Self {
        let mut inventory = Inventory {
            typec_plugs: BTreeMap::new(),
            socket_plugs: BTreeMap::new(),
            roots: BTreeMap::new(),
            latest: initial,
            read_at,
        };
        inventory.sync(Plug::AtStartup, read_at);
        inventory
    }

    /// Takes a new reading of the hardware, started at `now`, and says what
    /// changed.
    pub fn update(&mut self, reading: Observation, now: Instant) -> Vec<Change> {
        let unplugged_at = std::mem::replace(&mut self.read_at, now);
        let plug = Plug::At {
            at: now,
            unplugged_at,
        };
        let previous = std::mem::replace(&mut self.latest, reading);
        let mut changes = self.sync(plug, now);
        for (id, device) in &self.latest.devices {
            // Empty, or not yet readable as a drive (still probing, or
            // blocked until the user allowed it).
            let had_none = previous
                .devices
                .get(id)
                .is_some_and(|d| medium(d) != Some(Medium::Inserted));
            if had_none && medium(device) == Some(Medium::Inserted) {
                changes.push(Change::MediumIn(id.clone()));
            }
        }
        changes
    }

    /// Every plugged receptacle.
    pub fn plugs(&self) -> impl Iterator<Item = (Receptacle, &Plug)> {
        let typec = self
            .typec_plugs
            .iter()
            .map(|(name, plug)| (Receptacle::TypeC(name.clone()), plug));
        let sockets = self
            .socket_plugs
            .iter()
            .map(|(socket, plug)| (Receptacle::Usb(socket.clone()), plug));
        typec.chain(sockets)
    }

    /// Each plugged receptacle's devices, including those present at
    /// startup. A device behind a hub belongs wherever its root device (the
    /// one on the root-hub port above it) belongs, whenever it appeared:
    /// that is the USB tree, and it holds for a device plugged into a dock
    /// long after the dock. Where a root device belongs is its `Origin`.
    pub fn devices_by_receptacle(&self) -> BTreeMap<Receptacle, Vec<(&DeviceId, &Device)>> {
        let mut by_receptacle: BTreeMap<Receptacle, Vec<(&DeviceId, &Device)>> = BTreeMap::new();
        for (id, device) in &self.latest.devices {
            if let Some(receptacle) = self.owner(id) {
                by_receptacle
                    .entry(receptacle)
                    .or_default()
                    .push((id, device));
            }
        }
        by_receptacle
    }

    /// What the helper says about this port's power. A report written
    /// before the last reading that showed the port unplugged describes
    /// whatever was plugged in earlier; a plug from startup has no such
    /// reading. An unplugged port has none of its own.
    pub fn power(&self, port: &PortName) -> PowerReport<'_> {
        let Some(reports) = &self.latest.reports else {
            return PowerReport::HelperNotRunning;
        };
        let report = reports
            .get(port)
            .filter(|report| match self.typec_plugs.get(port) {
                Some(Plug::At { unplugged_at, .. }) => report.written_at >= *unplugged_at,
                Some(Plug::AtStartup) => true,
                // An unplugged port has no power of its own.
                None => false,
            });
        match report {
            Some(report) => PowerReport::Known(&report.power),
            None => PowerReport::Missing,
        }
    }

    /// The plugged receptacle the device `id` belongs to
    /// (`devices_by_receptacle`): the one its root device came in through,
    /// while that is plugged; for a device a Type-C plug claimed, while
    /// that same plug lasts.
    fn owner(&self, id: &DeviceId) -> Option<Receptacle> {
        let root = match &self.latest.devices.get(id)?.attachment {
            Attachment::Root(_) => id,
            Attachment::BehindHub { root, .. } => root,
        };
        match &self.roots.get(root)?.origin {
            Origin::Linked(port) => self
                .typec_plugs
                .contains_key(port)
                .then(|| Receptacle::TypeC(port.clone())),
            Origin::Claimed { port, plugged_at } => {
                let same_plug = self.typec_plugs.get(port)?.since() == Some(*plugged_at);
                same_plug.then(|| Receptacle::TypeC(port.clone()))
            }
            Origin::Socket(socket) => self
                .socket_plugs
                .contains_key(socket)
                .then(|| Receptacle::Usb(socket.clone())),
            Origin::Nowhere => None,
        }
    }

    /// The Type-C ports the latest reading shows plugged.
    fn plugged_ports(&self) -> BTreeSet<PortName> {
        self.latest
            .typec_ports
            .iter()
            .filter(|(_, port)| port.plugged)
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// The USB sockets holding a root device that came in through them.
    fn occupied_sockets(&self) -> BTreeSet<UsbSocket> {
        self.roots
            .values()
            .filter_map(|root| match &root.origin {
                Origin::Socket(socket) => Some(socket.clone()),
                Origin::Linked(_) | Origin::Claimed { .. } | Origin::Nowhere => None,
            })
            .collect()
    }

    /// Brings the plugs and root devices up to date with the latest
    /// reading, taken at `now`: a new plug is `plug`. Type-C plugs come
    /// first, as where a root device came in depends on them, and socket
    /// plugs last, as they depend on where root devices came in.
    fn sync(&mut self, plug: Plug, now: Instant) -> Vec<Change> {
        let plugged = self.plugged_ports();
        let mut changes: Vec<Change> = sync_plugs(&mut self.typec_plugs, plugged, plug)
            .into_iter()
            .map(|port| Change::Unplugged(Receptacle::TypeC(port)))
            .collect();
        self.update_roots(plug.since(), now);
        let occupied = self.occupied_sockets();
        changes.extend(
            sync_plugs(&mut self.socket_plugs, occupied, plug)
                .into_iter()
                .map(|socket| Change::Unplugged(Receptacle::Usb(socket))),
        );
        changes
    }

    /// Brings the root devices up to date with the latest reading: a new
    /// one appeared at `appeared` (`None` at startup). Where one came in is
    /// worked out (`derive_origin`) while a Type-C plug can still claim
    /// it, and then kept; one present at startup keeps the one it had then.
    /// Once a plug claimed it, working it out again can only give it to a
    /// plug made later: it belongs to the plug that claimed it, not to its
    /// socket or an older plug.
    fn update_roots(&mut self, appeared: Option<Instant>, now: Instant) {
        let roots: Vec<(DeviceId, RootPort)> = self
            .latest
            .devices
            .iter()
            .filter_map(|(id, device)| match &device.attachment {
                Attachment::Root(port) => Some((id.clone(), port.clone())),
                Attachment::BehindHub { .. } => None,
            })
            .collect();
        self.roots
            .retain(|id, _| roots.iter().any(|(root, _)| root == id));
        for (id, port) in roots {
            let previous = self.roots.get(&id);
            let appeared = previous.map_or(appeared, |root| root.appeared);
            // A Type-C plug made now covers it until `PLUG_LOOKBACK` after
            // it appeared (`covers`).
            let claimable = appeared.is_some_and(|appeared| covers(now, appeared));
            if previous.is_some() && !claimable {
                continue;
            }
            let derived = self.derive_origin(&port, appeared);
            let origin = match (previous.map(|root| &root.origin), derived) {
                (
                    Some(Origin::Claimed {
                        plugged_at: before, ..
                    }),
                    derived @ Origin::Claimed {
                        plugged_at: after, ..
                    },
                ) if after > *before => derived,
                (Some(claimed @ Origin::Claimed { .. }), _) => claimed.clone(),
                (_, derived) => derived,
            };
            self.roots.insert(id, RootDevice { appeared, origin });
        }
    }

    /// Where a root device on `port`, which appeared at `appeared` (`None`
    /// at startup), came in, from the plugs as they are now:
    /// - the Type-C port the kernel links its root-hub or USB4 port to;
    /// - else, if it appeared after startup, the latest Type-C plug whose
    ///   window covers the moment it appeared (most firmware gives no link,
    ///   docs/port-mapping.md);
    /// - else, on a root-hub port, its USB socket: a USB-A one, or a USB-C
    ///   port's USB lanes that no plug claimed;
    /// - else nowhere: a USB4 router outside any plug's window.
    fn derive_origin(&self, port: &RootPort, appeared: Option<Instant>) -> Origin {
        let (RootPort::RootHub { linked_port, .. } | RootPort::Usb4 { linked_port }) = port;
        if let Some(linked) = linked_port {
            return Origin::Linked(linked.clone());
        }
        let claim = appeared.and_then(|appeared| {
            self.typec_plugs
                .iter()
                .filter_map(|(name, plug)| Some((name, plug.since()?)))
                .filter(|(_, at)| covers(*at, appeared))
                .max_by_key(|(_, at)| *at)
        });
        match (claim, port) {
            (Some((name, plugged_at)), _) => Origin::Claimed {
                port: name.clone(),
                plugged_at,
            },
            (None, RootPort::RootHub { socket, .. }) => Origin::Socket(socket.clone()),
            (None, RootPort::Usb4 { .. }) => Origin::Nowhere,
        }
    }
}

/// Keeps the plugs of the receptacles in `present`, adds `plug` for the
/// new ones, and returns the receptacles that are no longer present.
fn sync_plugs<K: Ord + Clone>(
    plugs: &mut BTreeMap<K, Plug>,
    present: BTreeSet<K>,
    plug: Plug,
) -> Vec<K> {
    let mut gone = Vec::new();
    plugs.retain(|key, _| {
        let still = present.contains(key);
        if !still {
            gone.push(key.clone());
        }
        still
    });
    for key in present {
        plugs.entry(key).or_insert(plug);
    }
    gone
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
            access: UsbAccess::Authorized(UsbClass::Storage(medium)),
            ..
        } => Some(medium),
        DeviceKind::Usb { .. } | DeviceKind::Usb4(_) => None,
    }
}

#[cfg(test)]
mod tests;

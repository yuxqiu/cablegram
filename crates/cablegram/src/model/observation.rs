//! One reading of the machine's USB state: which Type-C ports have
//! something plugged in, which USB / USB4 devices exist and which socket
//! each hangs from, and what `cablegram-powerd` reports about power.
//! `input::Source` reads it; `tracker` consumes it.

use std::collections::BTreeMap;
use std::time::Instant;

use cablegram_report::PortPower;

use crate::model::placement::Side;

pub use cablegram_report::PortName;

/// A USB socket known from its root-hub ports, such as a USB-A one: one
/// root-hub port, or a USB 2 and a USB 3 root-hub port that the kernel
/// pairs as `peer`s (one physical socket, drivers/usb/core/port.c). Named
/// by its USB 2 port, e.g. `usb3-port6`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UsbSocket(pub String);

/// A receptacle on this machine that things are plugged into (the USB
/// spec's word for a socket). Each card is about one.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Receptacle {
    /// A USB-C port of the kernel's Type-C class, `/sys/class/typec/portN`.
    TypeC(PortName),
    /// A USB socket: a root-hub port, or a USB 2/USB 3 pair. One the kernel
    /// links to a Type-C port is listed and gets a side, but never a plug
    /// or a card: what is in it is the Type-C port's
    /// (`Inventory::derive_origin`).
    Usb(UsbSocket),
}

impl Receptacle {
    /// Its sysfs name: a Type-C port's, or the root-hub port that names a
    /// socket.
    pub fn name(&self) -> ReceptacleName {
        match self {
            Receptacle::TypeC(port) => ReceptacleName(port.0.clone()),
            Receptacle::Usb(socket) => ReceptacleName(socket.0.clone()),
        }
    }
}

/// The kernel's name: "port0", "usb3-port6".
impl std::fmt::Display for Receptacle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.name())
    }
}

/// A sysfs name of a receptacle, as the user gives a side by: a Type-C
/// port's (`port1`) or a root-hub port's (`usb3-port6`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Deserialize)]
#[serde(transparent)]
pub struct ReceptacleName(pub String);

impl std::fmt::Display for ReceptacleName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Stable identity of a device while it stays plugged in.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DeviceId {
    /// A USB device, by its bus and port path (e.g. `3-2.1`).
    Usb { bus_port: String },
    /// A USB4 router, by its name (e.g. `0-1`).
    Usb4 { name: String },
}

/// The kernel's name for the device: "3-2.1", "0-1".
impl std::fmt::Display for DeviceId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DeviceId::Usb { bus_port } => write!(f, "{bus_port}"),
            DeviceId::Usb4 { name } => write!(f, "{name}"),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Observation {
    /// Every Type-C port, plugged in or not.
    pub typec_ports: BTreeMap<PortName, TypeCPort>,
    /// Every USB socket the user can plug into (not one the firmware marks
    /// built in), whether or not anything is plugged in. A device in
    /// a socket the kernel links to a Type-C port is that port's
    /// (`Inventory`), so such a socket never shows a card of its own.
    pub sockets: BTreeMap<UsbSocket, SocketFacts>,
    pub devices: BTreeMap<DeviceId, Device>,
    /// `cablegram-powerd`'s reports by port; `None` when the helper isn't
    /// running (its report directory doesn't exist).
    pub reports: Option<BTreeMap<PortName, Report>>,
}

impl Observation {
    /// Every Type-C port and USB socket, with what its side is resolved
    /// from.
    pub fn receptacles(&self) -> impl Iterator<Item = (Receptacle, SideFacts<'_>)> {
        let typec = self.typec_ports.iter().map(|(name, port)| {
            let facts = SideFacts {
                peer: None,
                firmware_side: port.firmware_side,
            };
            (Receptacle::TypeC(name.clone()), facts)
        });
        let sockets = self.sockets.iter().map(|(socket, facts)| {
            let facts = SideFacts {
                peer: facts.peer.as_ref(),
                firmware_side: facts.firmware_side,
            };
            (Receptacle::Usb(socket.clone()), facts)
        });
        typec.chain(sockets)
    }
}

/// What a receptacle's side is resolved from (`placement::resolve_sides`):
/// its other name, for a USB socket of two root-hub ports, and the
/// firmware's side.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SideFacts<'a> {
    pub peer: Option<&'a ReceptacleName>,
    pub firmware_side: Option<Side>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypeCPort {
    /// A Type-C partner (the device at the other end) is attached. A cable
    /// alone isn't a plug: nothing is on the far end to show a card for.
    pub plugged: bool,
    /// Its side from the firmware's `physical_location`, if it gives one.
    pub firmware_side: Option<Side>,
}

/// What sysfs says about a USB socket besides its name.
#[derive(Debug, Clone, PartialEq)]
pub struct SocketFacts {
    /// The root-hub port of its other half, for a socket of two.
    pub peer: Option<ReceptacleName>,
    /// Its side from its own port's `physical_location`, if the firmware
    /// gives one.
    pub firmware_side: Option<Side>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub power: PortPower,
    /// When the helper wrote it, on this process's monotonic clock.
    pub written_at: Instant,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    pub name: String,
    pub kind: DeviceKind,
    pub attachment: Attachment,
}

/// Where a device hangs, which decides the receptacle it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attachment {
    /// At the far end of a cable, on a port of this machine.
    Root(RootPort),
    /// Behind a hub, at any depth: it belongs wherever `root`, the device
    /// on the root-hub port above it (`RootPort::RootHub`), belongs. `built_in`
    /// when the hub marks its port non-removable: a part of the dock or
    /// monitor, not something plugged into it.
    BehindHub { root: DeviceId, built_in: bool },
}

/// The port of this machine a root device is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RootPort {
    /// A root-hub port: a stick, a dock's hub, or a USB device tunnelled
    /// through USB4. `linked_port` is the Type-C port the kernel links the
    /// root-hub port to (the `connector` link); most firmware gives none,
    /// the test laptop's included (docs/port-mapping.md). `socket` is the
    /// USB socket the root-hub port is part of.
    RootHub {
        linked_port: Option<PortName>,
        socket: UsbSocket,
    },
    /// A USB4 port of the host router, with a USB4 router one cable away.
    /// `linked_port` is the Type-C port the kernel links that USB4 port to.
    Usb4 { linked_port: Option<PortName> },
}

impl Device {
    /// The negotiated link speed in kb/s; for USB4, all lanes together.
    pub fn link_kbps(&self) -> u32 {
        match self.kind {
            DeviceKind::Usb { link_kbps, .. } => link_kbps,
            DeviceKind::Usb4(link) => link.lanes * link.lane_kbps,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    Usb {
        access: UsbAccess,
        capability: UsbCapability,
        /// Negotiated link speed in kb/s (low speed is 1.5 Mb/s).
        link_kbps: u32,
    },
    /// A USB4 / Thunderbolt router reached over the cable.
    Usb4(Usb4Link),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsbClass {
    /// A device with a mass-storage interface.
    Storage(Medium),
    /// A hub (`bDeviceClass` 09). A USB 3 hub is two of these: its USB 2
    /// and USB 3 halves enumerate on separate buses.
    Hub,
    /// Any other USB device.
    Other,
}

/// Whether the kernel lets a USB device be used, and what it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsbAccess {
    Authorized(UsbClass),
    /// A device the kernel hasn't authorized, such as one usbguard blocks:
    /// it can't be used until the user allows it. It has no configuration,
    /// so no interfaces to tell a drive by, but its device descriptor says
    /// whether it is a hub (`bDeviceClass`).
    Blocked {
        hub: bool,
    },
}

/// Whether a storage device holds a medium: one of its block devices has a
/// size above zero. An empty card reader has block devices of size 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Medium {
    Inserted,
    /// No medium, or no block device yet.
    Empty,
}

/// Whether a USB device can run SuperSpeed (USB 3), whatever link it
/// trained: read from the capabilities in its Binary Object Store
/// (`input::sysfs::capability`). Which SuperSpeed rate it reaches isn't claimed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsbCapability {
    SuperSpeed,
    /// No SuperSpeed capability listed: a USB 2.0 device, or one whose BOS
    /// the kernel didn't read (`USB_QUIRK_NO_BOS`).
    Usb2,
}

/// A USB4 router's link: `lanes` lanes at `lane_kbps` each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usb4Link {
    /// `None` when the host's USB4 port doesn't say.
    pub protocol: Option<Usb4Protocol>,
    pub lanes: u32,
    pub lane_kbps: u32,
}

/// The protocol the link runs, from the host USB4 port's `link` attribute
/// (`usb4` or `tbt`, drivers/thunderbolt/usb4_port.c).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Usb4Protocol {
    Usb4,
    Thunderbolt,
}

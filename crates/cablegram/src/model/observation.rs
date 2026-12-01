//! One reading of the machine's USB-C state: which ports have something
//! plugged in, which USB / USB4 devices exist, and what `cablegram-powerd`
//! reports about power. `input::Source` reads it; `tracker` consumes it.

use std::collections::BTreeMap;
use std::time::Instant;

use cablegram_report::PortPower;

pub use cablegram_report::PortName;

/// Stable identity of a device while it stays plugged in.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DeviceId {
    /// A USB device, by its bus and port path (e.g. `3-2.1`).
    Usb { bus_port: String },
    /// A USB4 router, by its name (e.g. `0-1`).
    Usb4 { route: String },
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Observation {
    pub ports: BTreeMap<PortName, Port>,
    pub devices: BTreeMap<DeviceId, Device>,
    /// `cablegram-powerd`'s reports by port; `None` when the helper isn't
    /// running (its report directory doesn't exist).
    pub reports: Option<BTreeMap<PortName, Report>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Port {
    /// A Type-C partner (the device at the other end) is attached. A cable
    /// alone isn't a plug: nothing is on the far end to show a card for.
    pub plugged: bool,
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
    /// The Type-C port the kernel links this device's root port to (the
    /// `connector` link). `None` when the firmware gives no link, as on the
    /// test laptop (docs/port-mapping.md).
    pub linked_port: Option<PortName>,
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
        class: UsbClass,
        capability: UsbCapability,
        position: UsbPosition,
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
    /// Any other USB device, hubs included.
    Other,
}

/// Whether a storage device holds a medium: one of its block devices has a
/// size above zero. An empty card reader has block devices of size 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Medium {
    Inserted,
    /// No medium, or no block device yet.
    Empty,
}

/// Where a USB device hangs in the tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsbPosition {
    /// On a root-hub port: the device at the far end of the cable, such as
    /// a stick or a dock's hub. Devices tunnelled through USB4 sit here too.
    RootPort,
    /// Behind a hub, such as a dock's card reader.
    BehindHub,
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

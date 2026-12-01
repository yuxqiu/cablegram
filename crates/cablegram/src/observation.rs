//! One reading of the machine's USB-C state: which ports have something
//! plugged in, which USB / USB4 devices exist, and what `cablegram-powerd`
//! reports about power. Built by `sysfs_source`; consumed by `tracker`.

use std::collections::BTreeMap;
use std::time::Instant;

use cablegram_report::PortPower;

pub use cablegram_report::PortName;

/// Stable identity of a device while it stays plugged in.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DeviceId(pub String);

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
    /// The firmware's `physical_location/horizontal_position`, if any.
    pub firmware_position: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub power: PortPower,
    /// When the helper wrote it, on this process's monotonic clock.
    pub written_at: Instant,
}

/// What a card knows about its port's power. The tracker derives it from
/// `Observation::reports`, keeping only reports written for the current
/// plug.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PowerReport<'a> {
    HelperNotRunning,
    /// The helper runs but has no report for this plug yet.
    Missing,
    Known(&'a PortPower),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    pub name: String,
    pub kind: DeviceKind,
    /// Negotiated link speed in kb/s (low-speed USB is 1.5 Mb/s). For USB4
    /// this is lanes × lane speed.
    pub link_kbps: u32,
    /// The Type-C port the kernel links this device's root port to (the
    /// `connector` link). `None` when the firmware gives no link, as on the
    /// test laptop (docs/port-mapping.md).
    pub linked_port: Option<PortName>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    /// A USB device with a mass-storage interface.
    UsbStorage,
    /// Any other USB device, hubs included.
    Usb,
    /// A USB4 / Thunderbolt router reached over the cable.
    Usb4,
}

//! One reading of the machine's USB-C state: which ports have something
//! plugged in, which USB / USB4 devices exist, and what `cablegram-powerd`
//! reports about power. `Source` takes it from sysfs and the helper's
//! report files; `tracker` consumes it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use cablegram_report::PortPower;

pub use cablegram_report::PortName;

use crate::reports;
use crate::sysfs::{SysfsReader, SysfsReading};

/// Where readings come from: sysfs, and the directory the helper writes
/// its reports to.
pub struct Source {
    sysfs: SysfsReader,
    report_dir: PathBuf,
}

impl Source {
    pub fn new(sysfs_root: &Path, report_dir: &Path) -> Self {
        Source {
            sysfs: SysfsReader::new(sysfs_root),
            report_dir: report_dir.to_path_buf(),
        }
    }

    pub fn observe(&mut self) -> Observation {
        let SysfsReading { ports, devices } = self.sysfs.read();
        Observation {
            ports,
            devices,
            reports: reports::read(&self.report_dir),
        }
    }

    /// The first reading, with each of its ports' firmware side, if any
    /// (`SysfsReader::firmware_positions`), from the same pass over sysfs.
    pub fn first_reading(&mut self) -> (Observation, BTreeMap<PortName, Option<String>>) {
        let observation = self.observe();
        (observation, self.sysfs.firmware_positions())
    }
}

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
        /// Negotiated link speed in kb/s (low speed is 1.5 Mb/s).
        link_kbps: u32,
    },
    /// A USB4 / Thunderbolt router reached over the cable.
    Usb4(Usb4Link),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsbClass {
    /// A device with a mass-storage interface.
    Storage,
    /// Any other USB device, hubs included.
    Other,
}

/// Whether a USB device can run SuperSpeed (USB 3), whatever link it
/// trained: read from the capabilities in its Binary Object Store
/// (`sysfs::capability`). Which SuperSpeed rate it reaches isn't claimed.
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

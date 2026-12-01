//! Reads an [`Observation`]: Type-C ports, USB and USB4 devices through
//! usbeehive, and power from the reports `cablegram-powerd` writes.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use cablegram_powerd::PortPower;
use usbeehive::{DeviceManager, Sysfs, ThunderboltRouter, UsbDevice};

use crate::observation::{Device, DeviceId, DeviceKind, Observation, Port, PortName, Report};

/// USB class code for mass storage (usb.org "Defined Class Codes", 08h).
const MASS_STORAGE_CLASS: u8 = 0x08;

pub struct SysfsSource {
    manager: DeviceManager,
    report_dir: PathBuf,
    /// USB4 routers already logged as unreadable, so each is logged once.
    unreadable_routers: BTreeSet<String>,
}

impl SysfsSource {
    pub fn new(sysfs_root: &Path, report_dir: &Path) -> Self {
        SysfsSource {
            manager: DeviceManager::with_sysfs(Sysfs::with_root(sysfs_root)),
            report_dir: report_dir.to_path_buf(),
            unreadable_routers: BTreeSet::new(),
        }
    }

    pub fn observe(&mut self) -> Observation {
        self.manager.refresh();
        let ports = self
            .manager
            .typec_ports()
            .iter()
            .map(|p| {
                let position = p.sysfs_path.join("physical_location/horizontal_position");
                let firmware_position = fs::read_to_string(position)
                    .ok()
                    .map(|s| s.trim().to_string());
                (
                    PortName(p.port_name.clone()),
                    Port {
                        plugged: cablegram_powerd::is_plugged(p),
                        firmware_position,
                    },
                )
            })
            .collect();
        let mut devices = BTreeMap::new();
        let roots = self.manager.usb_devices().iter().filter(|d| d.is_root_hub);
        for device in roots.flat_map(|root| &root.children) {
            if ConnectType::parse(&device.port_connect_type).is_built_in() {
                continue;
            }
            let linked = linked_port(&device.sysfs_path.join("port/connector"));
            collect_usb(device, linked.as_ref(), &mut devices);
        }
        let routers = self.manager.thunderbolt_routers();
        for router in routers.iter().filter(|r| !r.is_host) {
            let host = routers
                .iter()
                .find(|h| h.is_host && h.domain == router.domain);
            let linked = host.and_then(|host| usb4_linked_port(router, &host.sysfs_path));
            match usb4_device(router, linked) {
                Some(device) => {
                    devices.insert(DeviceId(format!("usb4:{}", router.route)), device);
                }
                None if self.unreadable_routers.insert(router.route.clone()) => eprintln!(
                    "cablegram: USB4 router {} has no readable rx_speed/rx_lanes; skipped",
                    router.route
                ),
                None => {}
            }
        }
        Observation {
            ports,
            devices,
            reports: read_reports(&self.report_dir),
        }
    }
}

/// How a hub port is wired, from its `connect_type` attribute
/// (drivers/usb/core/port.c, `connect_type_show`). usbeehive reads it
/// through the device's `port` link, which for a root hub's child is the
/// root-hub port, and gives "" for the kernel's "unknown".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConnectType {
    Hotplug,
    /// A built-in device, such as the camera.
    Hardwired,
    NotUsed,
    Unknown,
}

impl ConnectType {
    fn parse(text: &str) -> Self {
        match text {
            "hotplug" => ConnectType::Hotplug,
            "hardwired" => ConnectType::Hardwired,
            "not used" => ConnectType::NotUsed,
            _ => ConnectType::Unknown,
        }
    }

    /// Nothing behind the port was plugged in by the user. As accurate as
    /// the firmware's `_UPC` data (docs/DECISIONS.md).
    fn is_built_in(self) -> bool {
        match self {
            ConnectType::Hardwired | ConnectType::NotUsed => true,
            ConnectType::Hotplug | ConnectType::Unknown => false,
        }
    }
}

/// The Type-C port a `connector` symlink points at (its target is the
/// `/sys/class/typec/portN` device).
fn linked_port(link: &Path) -> Option<PortName> {
    let target = fs::read_link(link).ok()?;
    Some(PortName(target.file_name()?.to_string_lossy().into_owned()))
}

/// Adds `d` and everything behind it.
fn collect_usb(
    d: &UsbDevice,
    linked_port: Option<&PortName>,
    out: &mut BTreeMap<DeviceId, Device>,
) {
    for child in &d.children {
        collect_usb(child, linked_port, out);
    }
    // usbeehive reads `speed` as an integer, which turns low speed
    // ("1.5") into 0; read the attribute (Mb/s) here instead. The kernel
    // prints "unknown" only for a speed it has no name for
    // (drivers/usb/core/sysfs.c, `speed_show`); such a device is left out.
    let Some(link_kbps) = fs::read_to_string(d.sysfs_path.join("speed"))
        .ok()
        .and_then(|s| s.trim().parse::<f64>().ok())
        .map(|mbps| (mbps * 1000.0).round() as u32)
    else {
        return;
    };
    let kind = if d
        .interfaces
        .iter()
        .any(|i| i.class_code == MASS_STORAGE_CLASS)
    {
        DeviceKind::UsbStorage
    } else {
        DeviceKind::Usb
    };
    let fallback = format!("USB device {:04x}:{:04x}", d.vendor_id, d.product_id);
    let name = display_name(&[&d.product, &d.manufacturer].map(String::as_str), fallback);
    let device = Device {
        name,
        kind,
        link_kbps,
        linked_port: linked_port.cloned(),
    };
    out.insert(DeviceId(format!("usb:{}", d.bus_port)), device);
}

/// A USB4 router's link as the sum of its receive lanes. The kernel writes
/// `rx_speed` as e.g. `"20.0 Gb/s"` per lane and `rx_lanes` as a count
/// (Documentation/ABI/testing/sysfs-bus-thunderbolt).
fn usb4_device(router: &ThunderboltRouter, linked_port: Option<PortName>) -> Option<Device> {
    let attr = |key: &str| router.raw_attributes.get(key).map(|s| s.trim());
    let lane_gbps = attr("rx_speed")
        .and_then(|s| s.strip_suffix("Gb/s"))
        .and_then(|s| s.trim().parse::<f64>().ok());
    let lanes = attr("rx_lanes").and_then(|s| s.parse::<u32>().ok());
    let (lane_gbps, lanes) = (lane_gbps?, lanes?);
    let fallback = format!("USB4 device {}", router.route);
    Some(Device {
        name: display_name(
            &[&router.device_name, &router.vendor_name].map(String::as_str),
            fallback,
        ),
        kind: DeviceKind::Usb4,
        link_kbps: (lane_gbps * 1e6).round() as u32 * lanes,
        linked_port,
    })
}

/// The Type-C port behind a USB4 router, from its host router's
/// `usb4_portN/connector` link. A route's lowest byte is the host adapter
/// the router hangs off (`tb_route`; routers are named `<domain>-<route
/// in hex>`, drivers/thunderbolt/switch.c), and `usb4_portN` is named
/// after that adapter (drivers/thunderbolt/usb4_port.c).
fn usb4_linked_port(router: &ThunderboltRouter, host_dir: &Path) -> Option<PortName> {
    let (_, route) = router.route.split_once('-')?;
    let adapter = u64::from_str_radix(route, 16).ok()? & 0xff;
    linked_port(&host_dir.join(format!("usb4_port{adapter}/connector")))
}

/// The first non-empty name the device gives, else `fallback`.
fn display_name(candidates: &[&str], fallback: String) -> String {
    candidates
        .iter()
        .find(|s| !s.is_empty())
        .map_or(fallback, |s| s.to_string())
}

/// The helper's reports by port, or `None` when its directory is missing:
/// the helper isn't running (systemd removes its RuntimeDirectory on stop).
/// A directory or report that can't be read is logged and left out.
fn read_reports(dir: &Path) -> Option<BTreeMap<PortName, Report>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
        Err(e) => {
            eprintln!("cablegram: cannot read {}: {e}", dir.display());
            return Some(BTreeMap::new());
        }
    };
    let mut reports = BTreeMap::new();
    for path in entries.flatten().map(|e| e.path()) {
        let Some(port) = cablegram_powerd::report_port(&path) else {
            continue;
        };
        match read_report(&path) {
            Ok(report) => {
                reports.insert(port, report);
            }
            Err(e) => eprintln!("cablegram: ignoring {}: {e}", path.display()),
        }
    }
    Some(reports)
}

fn read_report(path: &Path) -> Result<Report, String> {
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    let modified = file
        .metadata()
        .and_then(|m| m.modified())
        .map_err(|e| e.to_string())?;
    let power: PortPower = serde_json::from_reader(file).map_err(|e| e.to_string())?;
    // The file time is wall-clock; the tracker compares on the monotonic
    // clock, so carry the report's age over. A time that can't be placed (a
    // file from the future after the clock stepped back, or older than the
    // monotonic clock, which stops during suspend) can't be shown to follow
    // a plug, so the report is left out until the helper rewrites it.
    let written_at = SystemTime::now()
        .duration_since(modified)
        .ok()
        .and_then(|age| Instant::now().checked_sub(age))
        .ok_or("its modification time can't be placed on the monotonic clock")?;
    Ok(Report { power, written_at })
}

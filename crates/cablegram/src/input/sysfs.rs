//! Reads Type-C ports, USB devices and USB4 routers from sysfs, through
//! usbeehive.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use usbeehive::{DeviceManager, Sysfs, ThunderboltRouter, UsbDevice};

use crate::model::observation::{
    Attachment, Device, DeviceId, DeviceKind, Medium, Port, PortName, Usb4Link, UsbCapability,
    UsbClass,
};

/// USB class code for mass storage (usb.org "Defined Class Codes", 08h).
const MASS_STORAGE_CLASS: u8 = 0x08;
/// USB class code for hubs, set in the device descriptor (usb.org "Defined
/// Class Codes", 09h; `USB_CLASS_HUB` in include/uapi/linux/usb/ch9.h).
const HUB_CLASS: u8 = 0x09;

pub struct SysfsReader {
    manager: DeviceManager,
    /// Present USB4 routers already logged as unreadable, so each is
    /// logged once per plug.
    unreadable_routers: BTreeSet<String>,
}

/// What one pass over sysfs found.
pub struct SysfsReading {
    pub ports: BTreeMap<PortName, Port>,
    pub devices: BTreeMap<DeviceId, Device>,
}

impl SysfsReader {
    pub fn new(sysfs_root: &Path) -> Self {
        SysfsReader {
            manager: DeviceManager::with_sysfs(Sysfs::with_root(sysfs_root)),
            unreadable_routers: BTreeSet::new(),
        }
    }

    pub fn read(&mut self) -> SysfsReading {
        self.manager.refresh();
        let mut devices = usb_devices(&self.manager);
        devices.extend(self.usb4_devices());
        SysfsReading {
            ports: typec_ports(&self.manager),
            devices,
        }
    }

    /// Each port's `physical_location/horizontal_position` from the
    /// firmware, if any, for the ports of the last reading.
    pub fn firmware_positions(&self) -> BTreeMap<PortName, Option<String>> {
        self.manager
            .typec_ports()
            .iter()
            .map(|p| {
                let position = p.sysfs_path.join("physical_location/horizontal_position");
                let value = fs::read_to_string(position)
                    .ok()
                    .map(|s| s.trim().to_string());
                (PortName(p.port_name.clone()), value)
            })
            .collect()
    }

    /// The USB4 routers at the other end of a cable from a host router.
    /// Routers further down a daisy chain are left out: the card describes
    /// the cable's link, and the host port's protocol describes that hop
    /// only. A router without readable link attributes is logged and left
    /// out.
    fn usb4_devices(&mut self) -> BTreeMap<DeviceId, Device> {
        let routers = self.manager.thunderbolt_routers();
        let mut devices = BTreeMap::new();
        for router in routers.iter().filter(|r| !r.is_host) {
            let Some(adapter) = attr::cable_hop_adapter(&router.route) else {
                continue;
            };
            let host = routers
                .iter()
                .find(|h| h.is_host && h.domain == router.domain);
            // `usb4_portN` is named after the host adapter
            // (drivers/thunderbolt/usb4_port.c).
            let host_port = host.map(|host| host.sysfs_path.join(format!("usb4_port{adapter}")));
            match usb4_device(router, host_port.as_deref()) {
                Some(device) => {
                    let id = DeviceId::Usb4 {
                        route: router.route.clone(),
                    };
                    devices.insert(id, device);
                }
                None if self.unreadable_routers.insert(router.route.clone()) => eprintln!(
                    "cablegram: USB4 router {} has no readable rx_speed/rx_lanes; skipped",
                    router.route
                ),
                None => {}
            }
        }
        self.unreadable_routers
            .retain(|route| routers.iter().any(|r| &r.route == route));
        devices
    }
}

fn typec_ports(manager: &DeviceManager) -> BTreeMap<PortName, Port> {
    manager
        .typec_ports()
        .iter()
        .map(|p| {
            let port = Port {
                plugged: p.partner.is_some(),
            };
            (PortName(p.port_name.clone()), port)
        })
        .collect()
}

/// Every USB device behind a root-hub port the user can plug into.
fn usb_devices(manager: &DeviceManager) -> BTreeMap<DeviceId, Device> {
    let mut devices = BTreeMap::new();
    let roots = manager.usb_devices().iter().filter(|d| d.is_root_hub);
    for device in roots.flat_map(|root| &root.children) {
        if ConnectType::parse(&device.port_connect_type).is_built_in() {
            continue;
        }
        let attachment = Attachment::AtRoot {
            linked_port: linked_port(&device.sysfs_path.join("port/connector")),
        };
        // Everything behind a device is placed through it, so a device that
        // can't be read is left out with all that is behind it.
        let Some(found) = usb_device(device, attachment) else {
            continue;
        };
        let root = usb_id(device);
        for child in &device.children {
            collect_behind_hub(child, &root, &mut devices);
        }
        devices.insert(root, found);
    }
    devices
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

fn usb_id(device: &UsbDevice) -> DeviceId {
    DeviceId::Usb {
        bus_port: device.bus_port.clone(),
    }
}

/// Adds `device`, behind a hub on the root-hub port that `root` is on, and
/// everything behind it.
fn collect_behind_hub(device: &UsbDevice, root: &DeviceId, out: &mut BTreeMap<DeviceId, Device>) {
    for child in &device.children {
        collect_behind_hub(child, root, out);
    }
    // The kernel's `removable` is "fixed" when the hub's DeviceRemovable
    // bits (compound hubs only) or the firmware mark the port as not
    // user-accessible, else "removable" or "unknown"
    // (`set_usb_port_removable`, drivers/usb/core/hub.c).
    let attachment = Attachment::BehindHub {
        root: root.clone(),
        built_in: device.removable == "fixed",
    };
    if let Some(found) = usb_device(device, attachment) {
        out.insert(usb_id(device), found);
    }
}

/// One USB device. usbeehive reads `speed` as an integer, which turns low
/// speed ("1.5") into 0, so the attribute is read here. A device whose
/// speed can't be read is left out: the kernel prints "unknown" only for a
/// speed value it has no case for, and "12" for `USB_SPEED_UNKNOWN`
/// (drivers/usb/core/sysfs.c, `speed_show`), which a configured device
/// doesn't have.
fn usb_device(device: &UsbDevice, attachment: Attachment) -> Option<Device> {
    let speed = fs::read_to_string(device.sysfs_path.join("speed")).ok()?;
    let link_kbps = attr::usb_speed_kbps(&speed)?;
    let class = if device
        .interfaces
        .iter()
        .any(|i| i.class_code == MASS_STORAGE_CLASS)
    {
        UsbClass::Storage(medium(device))
    } else if device.device_class == HUB_CLASS {
        UsbClass::Hub
    } else {
        UsbClass::Other
    };
    let fallback = format!(
        "USB device {:04x}:{:04x}",
        device.vendor_id, device.product_id
    );
    Some(Device {
        name: display_name(
            &[&device.product, &device.manufacturer].map(String::as_str),
            fallback,
        ),
        kind: DeviceKind::Usb {
            class,
            capability: capability(device),
            link_kbps,
        },
        attachment,
    })
}

/// Whether a storage device holds a medium: a block device under one of
/// its interfaces has a size above zero. usb-storage and uas register a SCSI
/// host under the interface, and each logical unit's disk under it:
/// `<interface>/hostH/targetH:C:T/H:C:T:L/block/sdX/size`, the size in
/// 512-byte sectors (drivers/scsi/scsi_sysfs.c, block/genhd.c). A device
/// still probing has no block device yet and counts as empty until the
/// disk's `block` uevent brings the next reading.
fn medium(device: &UsbDevice) -> Medium {
    let interface_prefix = format!("{}:", device.bus_port);
    let children = |dir: &Path, prefix: &str| -> Vec<PathBuf> {
        fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(prefix))
            .map(|e| e.path())
            .collect()
    };
    let inserted = children(&device.sysfs_path, &interface_prefix)
        .iter()
        .flat_map(|interface| children(interface, "host"))
        .flat_map(|host| children(&host, "target"))
        .flat_map(|target| children(&target, ""))
        .flat_map(|unit| children(&unit.join("block"), ""))
        .any(|disk| {
            fs::read_to_string(disk.join("size"))
                .ok()
                .and_then(|size| attr::block_has_medium(&size))
                .unwrap_or(false)
        });
    if inserted {
        Medium::Inserted
    } else {
        Medium::Empty
    }
}

/// Whether the device can run SuperSpeed: its Binary Object Store
/// (`bos_descriptors`, decoded by usbeehive) has a SuperSpeed capability
/// listing Gen 1, or a SuperSpeedPlus capability. These list what the
/// device supports whatever link it trained. Its bcdUSB can't tell: a USB 3
/// device running at USB 2.0 reports 2.10 (USB 3.2 §9.6.1).
fn capability(device: &UsbDevice) -> UsbCapability {
    let superspeed = device.bos.as_ref().is_some_and(|bos| {
        bos.superspeed().is_some_and(|ss| ss.supports_gen1()) || bos.superspeed_plus().is_some()
    });
    if superspeed {
        UsbCapability::SuperSpeed
    } else {
        UsbCapability::Usb2
    }
}

/// A USB4 router, its link the sum of its receive lanes. `host_port` is the
/// host's `usb4_portN` directory the router hangs off, if known: its
/// `connector` link names the Type-C port and its `link` the protocol.
fn usb4_device(router: &ThunderboltRouter, host_port: Option<&Path>) -> Option<Device> {
    let attribute = |key: &str| router.raw_attributes.get(key).map(String::as_str);
    let lane_kbps = attr::usb4_lane_kbps(attribute("rx_speed")?)?;
    let lanes = attr::usb4_lanes(attribute("rx_lanes")?)?;
    let protocol = host_port
        .and_then(|port| fs::read_to_string(port.join("link")).ok())
        .and_then(|link| attr::usb4_protocol(&link));
    let fallback = format!("USB4 device {}", router.route);
    Some(Device {
        name: display_name(
            &[&router.device_name, &router.vendor_name].map(String::as_str),
            fallback,
        ),
        kind: DeviceKind::Usb4(Usb4Link {
            protocol,
            lanes,
            lane_kbps,
        }),
        attachment: Attachment::AtRoot {
            linked_port: host_port.and_then(|port| linked_port(&port.join("connector"))),
        },
    })
}

/// The first non-empty name the device gives, else `fallback`.
fn display_name(candidates: &[&str], fallback: String) -> String {
    candidates
        .iter()
        .find(|s| !s.is_empty())
        .map_or(fallback, |s| s.to_string())
}

/// The kernel's sysfs attribute formats: text in, value out, no I/O.
mod attr {
    use crate::model::observation::Usb4Protocol;

    /// A USB device's negotiated `speed`, printed in Mb/s: "480", "5000", or
    /// "1.5" for low speed (drivers/usb/core/sysfs.c, `speed_show`).
    pub fn usb_speed_kbps(text: &str) -> Option<u32> {
        let mbps = text.trim().parse::<f64>().ok()?;
        Some((mbps * 1000.0).round() as u32)
    }

    /// A block device's `size`, in 512-byte sectors (block/genhd.c,
    /// `part_size_show`): above zero when it holds a medium.
    pub fn block_has_medium(text: &str) -> Option<bool> {
        Some(text.trim().parse::<u64>().ok()? > 0)
    }

    /// A USB4 router's `rx_speed`, per lane: "20.0 Gb/s"
    /// (Documentation/ABI/testing/sysfs-bus-thunderbolt).
    pub fn usb4_lane_kbps(text: &str) -> Option<u32> {
        let gbps = text
            .trim()
            .strip_suffix("Gb/s")?
            .trim()
            .parse::<f64>()
            .ok()?;
        Some((gbps * 1e6).round() as u32)
    }

    /// A USB4 router's `rx_lanes`: a count, at least one on a live link.
    pub fn usb4_lanes(text: &str) -> Option<u32> {
        text.trim().parse::<u32>().ok().filter(|lanes| *lanes > 0)
    }

    /// A host USB4 port's `link`: "usb4", "tbt" or "none"
    /// (drivers/thunderbolt/usb4_port.c, `link_show`).
    pub fn usb4_protocol(text: &str) -> Option<Usb4Protocol> {
        match text.trim() {
            "usb4" => Some(Usb4Protocol::Usb4),
            "tbt" => Some(Usb4Protocol::Thunderbolt),
            _ => None,
        }
    }

    /// For a router one cable away from its host router, the host adapter
    /// it hangs off; `None` for a router further down a chain. A router is
    /// named `<domain>-<route in hex>`, and its route holds one byte per
    /// hop, the first hop in the lowest byte (`tb_route`,
    /// drivers/thunderbolt/switch.c).
    pub fn cable_hop_adapter(router_name: &str) -> Option<u8> {
        let (_, route) = router_name.split_once('-')?;
        u8::try_from(u64::from_str_radix(route, 16).ok()?).ok()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn usb_speeds_as_the_kernel_prints_them() {
            assert_eq!(usb_speed_kbps("480\n"), Some(480_000));
            assert_eq!(usb_speed_kbps("1.5\n"), Some(1_500));
            assert_eq!(usb_speed_kbps("20000\n"), Some(20_000_000));
            assert_eq!(usb_speed_kbps("unknown\n"), None);
        }

        #[test]
        fn block_size_says_whether_a_medium_is_in() {
            assert_eq!(block_has_medium("31277232\n"), Some(true));
            assert_eq!(block_has_medium("0\n"), Some(false));
            assert_eq!(block_has_medium(""), None);
        }

        #[test]
        fn usb4_lane_speed_and_count() {
            assert_eq!(usb4_lane_kbps("20.0 Gb/s\n"), Some(20_000_000));
            assert_eq!(usb4_lane_kbps("10.0 Gb/s"), Some(10_000_000));
            assert_eq!(usb4_lane_kbps("20"), None);
            assert_eq!(usb4_lanes("2\n"), Some(2));
            assert_eq!(usb4_lanes("0\n"), None);
        }

        #[test]
        fn usb4_protocol_from_link() {
            assert_eq!(usb4_protocol("usb4\n"), Some(Usb4Protocol::Usb4));
            assert_eq!(usb4_protocol("tbt\n"), Some(Usb4Protocol::Thunderbolt));
            assert_eq!(usb4_protocol("none\n"), None);
        }

        #[test]
        fn only_routers_one_cable_away_have_a_host_adapter() {
            assert_eq!(cable_hop_adapter("0-3"), Some(3));
            assert_eq!(cable_hop_adapter("1-a"), Some(0x0a));
            // Behind the router on adapter 1, on its adapter 3.
            assert_eq!(cable_hop_adapter("0-301"), None);
            assert_eq!(cable_hop_adapter("0"), None);
        }
    }
}

//! Reads Type-C ports, USB sockets, USB devices and USB4 routers from
//! sysfs. Devices are found through the links the kernel makes, from each
//! hub port to the device on it, and every value is read here, so a read
//! that fails is a problem rather than a device left out unsaid.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

mod attr;
mod read;
mod root_hub;

use read::{
    attribute, entries_named, firmware_side, hub_ports, interfaces, link_target, linked_port,
    listing, optional_attribute, optional_bytes, optional_name,
};
use root_hub::{RootHubSockets, SocketRead};

use super::{Entry, ReadError, optional, warn_unless_gone};

use crate::model::observation::{
    Attachment, Device, DeviceId, DeviceKind, Medium, PortName, RootPort, SocketFacts, TypeCPort,
    Usb4Link, UsbAccess, UsbCapability, UsbClass, UsbSocket,
};

/// USB class code for mass storage (usb.org "Defined Class Codes", 08h).
const MASS_STORAGE_CLASS: u8 = 0x08;
/// USB class code for hubs, set in the device descriptor (usb.org "Defined
/// Class Codes", 09h; `USB_CLASS_HUB` in include/uapi/linux/usb/ch9.h).
const HUB_CLASS: u8 = 0x09;

pub struct SysfsReader {
    root: PathBuf,
}

/// What one pass over sysfs found.
pub struct SysfsReading {
    pub typec_ports: BTreeMap<PortName, TypeCPort>,
    pub sockets: BTreeMap<UsbSocket, SocketFacts>,
    pub devices: BTreeMap<DeviceId, Device>,
}

impl SysfsReader {
    pub fn new(sysfs_root: &Path) -> Self {
        SysfsReader {
            root: sysfs_root.to_path_buf(),
        }
    }

    /// Reads everything once. Something that can't be read is logged
    /// (`warn_unless_gone`) and left out; what is behind it is still read,
    /// and placed through its root device (`Inventory`).
    pub fn read(&self) -> SysfsReading {
        let root_hub_sockets = RootHubSockets::read(&self.root.join("bus/usb/devices"));
        let mut devices = usb_devices(&root_hub_sockets);
        devices.extend(usb4_devices(&self.root.join("bus/thunderbolt/devices")));
        let sockets = root_hub_sockets
            .sockets
            .iter()
            .map(|socket| (socket.socket.clone(), socket.facts.clone()))
            .collect();
        let typec_ports = typec_ports(&self.root.join("class/typec"));
        SysfsReading {
            typec_ports,
            sockets,
            devices,
        }
    }
}

/// Every Type-C port in `typec` (`/sys/class/typec`): the entries named
/// `portN` (`PortName::parse`), beside their partners, cables and plugs
/// (`portN-partner`, ...; drivers/usb/typec/class.c). A port is plugged
/// while it has a partner.
fn typec_ports(typec: &Path) -> BTreeMap<PortName, TypeCPort> {
    let mut ports = BTreeMap::new();
    let found = listing(typec).inspect_err(|e| warn_unless_gone(typec, e));
    for entry in found.unwrap_or_default() {
        let Some(name) = PortName::parse(&entry.name) else {
            continue;
        };
        let partner = typec.join(format!("{name}-partner"));
        let partner =
            optional(fs::symlink_metadata(&partner)).map_err(|e| ReadError::io(&partner, e));
        let Ok(partner) = partner.inspect_err(|e| warn_unless_gone(&entry.path, e)) else {
            continue;
        };
        let port = TypeCPort {
            plugged: partner.is_some(),
            firmware_side: firmware_side(&entry.path),
        };
        ports.insert(name, port);
    }
    ports
}

/// The USB device on the hub port `port`, through the `device` link the
/// kernel makes, with the device's `port` link, once the device's drivers
/// have probed (`usb_new_device`, drivers/usb/core/hub.c). Until then the
/// device is still being set up, and `None`. The device's uevents all come
/// before the link, by microseconds; udevd runs its rules on each before it
/// passes it on, so by the time a reading follows one (`main.rs`,
/// `READ_AFTER`) the link is there in practice. A link that can't be
/// followed is logged, and `None` too. The device's name is its bus and
/// port path, e.g. `3-2.1`.
fn device_on(port: &Path) -> Option<Entry> {
    let dir = link_target(&port.join("device")).inspect_err(|e| warn_unless_gone(port, e));
    Entry::at(dir.ok().flatten()?)
}

/// The devices on the ports of the hub `hub`.
fn devices_behind(hub: &Entry) -> Vec<Entry> {
    let ports = hub_ports(hub).inspect_err(|e| warn_unless_gone(&hub.path, e));
    ports
        .unwrap_or_default()
        .iter()
        .filter_map(|port| device_on(&port.path))
        .collect()
}

/// The id of the USB device `device`: its name.
fn usb_id(device: &Entry) -> DeviceId {
    DeviceId::Usb {
        bus_port: device.name.clone(),
    }
}

/// Every USB device on a root-hub port the user can plug into, and
/// everything behind it.
fn usb_devices(root_hub_sockets: &RootHubSockets) -> BTreeMap<DeviceId, Device> {
    let mut devices = BTreeMap::new();
    for (port, socket) in root_hub_sockets.ports() {
        if let Some(device) = device_on(port) {
            collect(&device, Place::RootPort(socket), &mut devices);
        }
    }
    devices
}

/// Where a USB device found by the walk hangs.
enum Place<'a> {
    /// On a root-hub port of `socket`.
    RootPort(&'a SocketRead),
    /// Behind a hub on the root-hub port that `root` is on.
    BehindHub { root: &'a DeviceId },
}

/// Adds `device`, found at `place`, and everything behind it. Each device
/// is read on its own: one that can't be read is logged and left out,
/// and what is behind it is still read (it is placed through its root
/// device, `Inventory`).
fn collect(device: &Entry, place: Place, out: &mut BTreeMap<DeviceId, Device>) {
    let id = usb_id(device);
    let (root, attachment) = match place {
        Place::RootPort(socket) => {
            let attachment = Attachment::Root(RootPort::RootHub {
                linked_port: socket.linked_port.clone(),
                socket: socket.socket.clone(),
            });
            (&id, Ok(attachment))
        }
        Place::BehindHub { root } => {
            let removable = attribute(&device.path.join("removable"), attr::removable_is_fixed);
            let attachment = removable.map(|built_in| Attachment::BehindHub {
                root: root.clone(),
                built_in,
            });
            (root, attachment)
        }
    };
    for child in devices_behind(device) {
        collect(&child, Place::BehindHub { root }, out);
    }
    let read = attachment.and_then(|attachment| usb_device(device, attachment));
    if let Ok(found) = read.inspect_err(|e| warn_unless_gone(&device.path, e)) {
        out.insert(id, found);
    }
}

/// The USB4 routers in `thunderbolt` (`/sys/bus/thunderbolt/devices`) at
/// the other end of a cable from a host router. Routers further down a
/// daisy chain are left out: the card describes the cable's link, and the
/// host port's protocol describes that hop only. A router that can't be
/// read is a problem.
fn usb4_devices(thunderbolt: &Path) -> BTreeMap<DeviceId, Device> {
    let found = listing(thunderbolt).inspect_err(|e| warn_unless_gone(thunderbolt, e));
    let routers: Vec<(attr::RouterName, Entry)> = found
        .unwrap_or_default()
        .into_iter()
        .filter_map(|entry| Some((attr::router_name(&entry.name)?, entry)))
        .collect();
    let mut devices = BTreeMap::new();
    for (router, entry) in &routers {
        let Some(adapter) = router.cable_hop_adapter() else {
            continue;
        };
        let host = routers
            .iter()
            .find(|(host, _)| host.domain == router.domain && host.route == 0);
        let Some((_, host)) = host else {
            let e = ReadError::NoHostRouter {
                router: entry.path.clone(),
            };
            warn_unless_gone(&entry.path, &e);
            continue;
        };
        // `usb4_portN` is named after the host adapter
        // (drivers/thunderbolt/usb4_port.c).
        let host_port = host.path.join(format!("usb4_port{adapter}"));
        let read = usb4_device(entry, &host_port).inspect_err(|e| warn_unless_gone(&entry.path, e));
        if let Ok(device) = read {
            let id = DeviceId::Usb4 {
                name: entry.name.clone(),
            };
            devices.insert(id, device);
        }
    }
    devices
}

/// One USB device. A device whose speed, class or capability can't be read
/// is an error: the kernel prints "unknown" only for a speed value it has
/// no case for, and "12" for `USB_SPEED_UNKNOWN` (drivers/usb/core/sysfs.c,
/// `speed_show`), which a configured device doesn't have.
fn usb_device(entry: &Entry, attachment: Attachment) -> Result<Device, ReadError> {
    let device = &entry.path;
    let link_kbps = attribute(&device.join("speed"), attr::usb_speed_kbps)?;
    // A device the kernel hasn't authorized has no configuration, so no
    // interfaces (`usb_generic_driver_probe`, drivers/usb/core/generic.c);
    // its BOS was read before that (`hub_port_init`, drivers/usb/core/hub.c).
    // Its device descriptor, `bDeviceClass` included, was read before
    // authorization too (`hub_port_init`).
    let hub = attribute(&device.join("bDeviceClass"), attr::class_code)? == HUB_CLASS;
    let access = if !attribute(&device.join("authorized"), attr::authorized)? {
        UsbAccess::Blocked { hub }
    } else {
        let storage = storage_interfaces(entry)?;
        UsbAccess::Authorized(if !storage.is_empty() {
            UsbClass::Storage(medium(device, &storage))
        } else if hub {
            UsbClass::Hub
        } else {
            UsbClass::Other
        })
    };
    let fallback = format!(
        "USB device {:04x}:{:04x}",
        attribute(&device.join("idVendor"), attr::usb_id)?,
        attribute(&device.join("idProduct"), attr::usb_id)?,
    );
    Ok(Device {
        name: display_name(device, &["product", "manufacturer"], fallback)?,
        kind: DeviceKind::Usb {
            access,
            capability: capability(device)?,
            link_kbps,
        },
        attachment,
    })
}

/// The device's mass-storage interfaces: those whose `bInterfaceClass` is
/// 08h. The kernel adds an interface's directory before its attributes
/// (`device_add`, drivers/base/core.c): one without its class yet is still
/// being set up, and not a drive's yet.
fn storage_interfaces(device: &Entry) -> Result<Vec<Entry>, ReadError> {
    let mut storage = Vec::new();
    for interface in interfaces(device)? {
        let class = optional_attribute(&interface.path.join("bInterfaceClass"), attr::class_code)?;
        if class == Some(MASS_STORAGE_CLASS) {
            storage.push(interface);
        }
    }
    Ok(storage)
}

/// Whether the storage device at `device` holds a medium: a block device
/// under one of its storage `interfaces` has a size above zero. usb-storage
/// and uas register a SCSI host under the interface, and each logical
/// unit's disk under it: `<interface>/hostH/targetH:C:T/H:C:T:L/block/sdX/size`,
/// the size in 512-byte sectors (drivers/scsi/scsi_scan.c names the target,
/// drivers/scsi/scsi_sysfs.c the unit, block/genhd.c the size). A device
/// still probing has no block device yet and counts as empty until the
/// disk's `block` uevent brings the next reading.
fn medium(device: &Path, interfaces: &[Entry]) -> Medium {
    // A directory that isn't there (no block device yet) has no children.
    let children = |dir: &Path, prefix: &str| -> Vec<Entry> {
        entries_named(dir, prefix)
            .inspect_err(|e| warn_unless_gone(device, e))
            .unwrap_or_default()
    };
    let mut disks = Vec::new();
    for interface in interfaces {
        for host in children(&interface.path, "host") {
            for target in children(&host.path, "target") {
                // Beside the files every device has (`uevent`, `power`),
                // target `targetH:C:T` holds its units, named `H:C:T:L`.
                let numbers = &target.name["target".len()..];
                for unit in children(&target.path, &format!("{numbers}:")) {
                    disks.extend(children(&unit.path.join("block"), ""));
                }
            }
        }
    }
    let mut inserted = false;
    for disk in disks {
        let has = optional_attribute(&disk.path.join("size"), attr::block_has_medium)
            .inspect_err(|e| warn_unless_gone(device, e));
        inserted |= has.ok().flatten() == Some(true);
    }
    if inserted {
        Medium::Inserted
    } else {
        Medium::Empty
    }
}

/// Whether the device at `device` can run SuperSpeed, by its Binary
/// Object Store (`attr::bos_is_superspeed`). Its bcdUSB can't tell: a USB 3
/// device running at USB 2.0 reports 2.10 (USB 3.2 §9.6.1). A device
/// without a BOS, which USB 2.0 devices may lack, has no `bos_descriptors`
/// (`dev_bin_attrs_are_visible`, drivers/usb/core/sysfs.c) and is USB 2.
fn capability(device: &Path) -> Result<UsbCapability, ReadError> {
    let file = device.join("bos_descriptors");
    let superspeed = match optional_bytes(&file)? {
        Some(bos) => attr::bos_is_superspeed(&bos)
            .ok_or_else(|| ReadError::unexpected(&file, &format!("{bos:02x?}")))?,
        None => false,
    };
    Ok(if superspeed {
        UsbCapability::SuperSpeed
    } else {
        UsbCapability::Usb2
    })
}

/// The USB4 router `entry`, its link the sum of its receive lanes.
/// `host_port` is the host's `usb4_portN` directory the router hangs off:
/// its `connector` link, if there is one, names the Type-C port, and its
/// `link`, if there is one, the protocol.
fn usb4_device(entry: &Entry, host_port: &Path) -> Result<Device, ReadError> {
    let router = &entry.path;
    let lane_kbps = attribute(&router.join("rx_speed"), attr::usb4_lane_kbps)?;
    let lanes = attribute(&router.join("rx_lanes"), attr::usb4_lanes)?;
    let protocol = optional_attribute(&host_port.join("link"), attr::usb4_protocol)?.flatten();
    let linked_port = linked_port(&host_port.join("connector"))?;
    let fallback = format!("USB4 device {}", entry.name);
    Ok(Device {
        name: display_name(router, &["device_name", "vendor_name"], fallback)?,
        kind: DeviceKind::Usb4(Usb4Link {
            protocol,
            lanes,
            lane_kbps,
        }),
        attachment: Attachment::Root(RootPort::Usb4 { linked_port }),
    })
}

/// The first non-empty name the device at `dir` gives in its attribute
/// `files`, else `fallback`. A device may give none of them.
fn display_name(dir: &Path, files: &[&str], fallback: String) -> Result<String, ReadError> {
    for file in files {
        if let Some(name) = optional_name(&dir.join(file))?
            && !name.is_empty()
        {
            return Ok(name);
        }
    }
    Ok(fallback)
}

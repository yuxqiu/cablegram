//! The kernel's sysfs formats: text in, value out, no I/O. Each attribute
//! parser takes the file's whole text, as the kernel prints it with its
//! trailing newline (`sysfs_emit(buf, "...\n")`), and gives `None` for a
//! value the kernel doesn't print; `router_name` parses a USB4 router's
//! directory name, as the kernel names it, and `bos_is_superspeed` the
//! binary `bos_descriptors`.

use crate::model::observation::Usb4Protocol;
use crate::model::placement::Side;
use cablegram_report::kernel_text::{self, lower_hex, unpadded, value};

/// A device's `physical_location/horizontal_position`: the kernel prints
/// "left", "center", "right" or "unknown" (drivers/base/physical_location.c,
/// `horizontal_position_show`). Only the first and last name a screen edge.
pub fn horizontal_position(text: &str) -> Option<Option<Side>> {
    match value(text)? {
        "left" => Some(Some(Side::Left)),
        "right" => Some(Some(Side::Right)),
        "center" | "unknown" => Some(None),
        _ => None,
    }
}

/// A root-hub port's `connect_type`: how it is wired
/// (drivers/usb/core/port.c, `connect_type_show`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectType {
    Hotplug,
    /// A built-in device, such as the camera.
    Hardwired,
    NotUsed,
    Unknown,
}

impl ConnectType {
    /// Nothing behind the port was plugged in by the user. As accurate as
    /// the firmware's `_UPC` data (docs/DECISIONS.md).
    pub fn is_built_in(self) -> bool {
        match self {
            ConnectType::Hardwired | ConnectType::NotUsed => true,
            ConnectType::Hotplug | ConnectType::Unknown => false,
        }
    }
}

/// `connect_type`: the kernel prints exactly "hotplug", "hardwired",
/// "not used" or "unknown".
pub fn connect_type(text: &str) -> Option<ConnectType> {
    match value(text)? {
        "hotplug" => Some(ConnectType::Hotplug),
        "hardwired" => Some(ConnectType::Hardwired),
        "not used" => Some(ConnectType::NotUsed),
        "unknown" => Some(ConnectType::Unknown),
        _ => None,
    }
}

/// A USB device's `removable`: whether its hub marks its port "fixed",
/// a part of the dock or monitor; else "removable" or "unknown"
/// (drivers/base/core.c, `removable_show`). The port is "fixed" when
/// the hub's DeviceRemovable bits (compound hubs only) or the firmware mark
/// it as not user-accessible (`set_usb_port_removable`,
/// drivers/usb/core/hub.c).
pub fn removable_is_fixed(text: &str) -> Option<bool> {
    match value(text)? {
        "fixed" => Some(true),
        "removable" | "unknown" => Some(false),
        _ => None,
    }
}

/// A USB device's negotiated `speed`, in kb/s, from the Mb/s the kernel
/// prints, one of the values of `speed_show` (drivers/usb/core/sysfs.c).
/// Its "unknown" is for a speed the kernel has no name for, so it is an
/// error here.
pub fn usb_speed_kbps(text: &str) -> Option<u32> {
    match value(text)? {
        "1.5" => Some(1_500),
        "12" => Some(12_000),
        "480" => Some(480_000),
        "5000" => Some(5_000_000),
        "10000" => Some(10_000_000),
        "20000" => Some(20_000_000),
        _ => None,
    }
}

/// A block device's `size`, in 512-byte sectors (block/genhd.c,
/// `part_size_show`): above zero when it holds a medium.
pub fn block_has_medium(text: &str) -> Option<bool> {
    let sectors: u64 = kernel_text::decimal(value(text)?)?;
    Some(sectors > 0)
}

/// A USB class code, `bDeviceClass` or `bInterfaceClass`: two lowercase
/// hex digits (`"%02x\n"`, drivers/usb/core/sysfs.c).
pub fn class_code(text: &str) -> Option<u8> {
    let code = fixed_hex(text, 2)?;
    Some(u8::try_from(code).expect("two hex digits fit a byte"))
}

/// An attribute printed as exactly `digits` lowercase hex digits
/// (`"%0<digits>x\n"`), at most 8.
fn fixed_hex(text: &str, digits: usize) -> Option<u32> {
    match lower_hex(value(text)?) {
        Some(hex) if hex.len() == digits => {
            Some(u32::from_str_radix(hex, 16).expect("at most 8 hex digits fit a u32"))
        }
        _ => None,
    }
}

/// A USB4 router's `rx_speed`, per lane, printed "%u.0 Gb/s" (`speed_show`,
/// drivers/thunderbolt/switch.c): 10, 20 or 40 Gb/s, the speeds
/// `tb_port_get_link_speed` (same file) and icm.c give.
pub fn usb4_lane_kbps(text: &str) -> Option<u32> {
    match value(text)? {
        "10.0 Gb/s" => Some(10_000_000),
        "20.0 Gb/s" => Some(20_000_000),
        "40.0 Gb/s" => Some(40_000_000),
        _ => None,
    }
}

/// A USB4 router's `rx_lanes`, the lanes it receives on from this
/// machine: 1, 2, or 3 for a link asymmetric towards the router, as for a
/// display (`rx_lanes_show`, drivers/thunderbolt/switch.c;
/// `tb_configure_asym`, drivers/thunderbolt/tb.c).
pub fn usb4_lanes(text: &str) -> Option<u32> {
    match value(text)? {
        "1" => Some(1),
        "2" => Some(2),
        "3" => Some(3),
        _ => None,
    }
}

/// A host USB4 port's `link`: "usb4", "tbt", or "none" for no link
/// (drivers/thunderbolt/usb4_port.c, `link_show`).
pub fn usb4_protocol(text: &str) -> Option<Option<Usb4Protocol>> {
    match value(text)? {
        "usb4" => Some(Some(Usb4Protocol::Usb4)),
        "tbt" => Some(Some(Usb4Protocol::Thunderbolt)),
        "none" => Some(None),
        _ => None,
    }
}

/// Whether a USB device's Binary Object Store, the bytes of
/// `bos_descriptors`, lists a SuperSpeed capability with Gen 1 in its
/// `wSpeedsSupported` (bit 3), or a SuperSpeedPlus capability (USB 3.2
/// §9.6.2, Tables 9-15 and 9-19). These list what the device supports,
/// whatever link it trained. Only the capabilities the kernel kept count,
/// so the bytes are walked as `usb_get_bos_descriptor` walks them
/// (drivers/usb/core/config.c, v6.18): a header of type 0Fh at least 5
/// bytes long whose `bNumDeviceCaps` the kernel set to the number it kept;
/// that many descriptors of `bLength` bytes each, ending early at one
/// shorter than the minimum for its capability type (`bos_desc_len`);
/// descriptors that aren't device capabilities (type 10h) skipped; and a
/// SuperSpeedPlus capability counted only when it holds all its sublink
/// speed attributes.
pub fn bos_is_superspeed(bos: &[u8]) -> Option<bool> {
    const BOS: u8 = 0x0f;
    const DEVICE_CAPABILITY: u8 = 0x10;
    const SUPERSPEED: u8 = 0x03;
    const SUPERSPEED_PLUS: u8 = 0x0a;
    // `bos_desc_len`, from the `USB_DT_USB_*_SIZE` constants of
    // include/uapi/linux/usb/ch9.h.
    let minimum_length = |capability_type: u8| match capability_type {
        0x01 => 11, // Wireless USB
        0x02 => 7,  // USB 2.0 extension
        SUPERSPEED => 10,
        0x04 => 20,            // container ID
        SUPERSPEED_PLUS => 20, // USB_DT_USB_SSP_CAP_SIZE(1)
        0x0b => 3,             // PTM
        _ => 0,
    };
    let (header, count) = match bos {
        [length, BOS, _, _, count, ..] if *length >= 5 && bos.len() >= usize::from(*length) => {
            (usize::from(*length), *count)
        }
        _ => return None,
    };
    let mut rest = &bos[header..];
    let mut superspeed = false;
    for _ in 0..count {
        let [length, kind, capability_type, ..] = *rest else {
            break;
        };
        let length = usize::from(length);
        if rest.len() < length || length < minimum_length(capability_type) {
            break;
        }
        let descriptor = &rest[..length];
        if kind == DEVICE_CAPABILITY {
            superspeed |= match capability_type {
                SUPERSPEED => descriptor[4] & (1 << 3) != 0,
                SUPERSPEED_PLUS => {
                    // `bmAttributes` bits 0-4: sublink speed attributes, less one.
                    let attributes = usize::from(descriptor[4] & 0x1f) + 1;
                    length >= 12 + attributes * 4
                }
                _ => false,
            };
        }
        rest = &rest[length..];
    }
    Some(superspeed)
}

/// A USB device's `authorized`: "1", or "0" for a device the kernel may
/// not configure until the user allows it (`authorized_show`,
/// drivers/usb/core/sysfs.c; a one-bit field, include/linux/usb.h).
pub fn authorized(text: &str) -> Option<bool> {
    match value(text)? {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    }
}

/// A USB4 router's name: `<domain>-<route>`, printed `"%u-%llx"`
/// (`tb_switch_alloc`, drivers/thunderbolt/switch.c). Its route holds one
/// byte per hop, the first hop in the lowest byte (`tb_route`, same file);
/// the host router's is 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouterName {
    pub domain: u32,
    pub route: u64,
}

impl RouterName {
    /// For a router one cable away from its host router, the host adapter
    /// it hangs off; `None` for the host router and for a router further
    /// down a chain.
    pub fn cable_hop_adapter(self) -> Option<u8> {
        u8::try_from(self.route)
            .ok()
            .filter(|&adapter| adapter != 0)
    }
}

/// The router a `/sys/bus/thunderbolt/devices` entry named `name` is, or
/// `None` for the other entries there: domains (`domainN`), and the
/// services (`.N`) and retimers (`:N.N`) whose names add a part. Another
/// computer cabled to a USB4 port, an XDomain, is named as a router is
/// (`"%u-%llx"`, drivers/thunderbolt/xdomain.c) and has the same link
/// attributes, so it is read as one: whatever is at the port.
pub fn router_name(name: &str) -> Option<RouterName> {
    let (domain, route) = name.split_once('-')?;
    Some(RouterName {
        domain: kernel_text::decimal(domain)?,
        route: u64::from_str_radix(unpadded(lower_hex(route)?)?, 16).ok()?,
    })
}

/// A USB vendor or product id, `idVendor` or `idProduct`: four lowercase
/// hex digits (`"%04x\n"`, drivers/usb/core/sysfs.c).
pub fn usb_id(text: &str) -> Option<u16> {
    let id = fixed_hex(text, 4)?;
    Some(u16::try_from(id).expect("four hex digits fit a u16"))
}

/// A name the device gives, such as `product` or a router's
/// `device_name`: any text, printed with a newline (`"%s\n"`).
pub fn name(text: &str) -> Option<String> {
    value(text).map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn horizontal_position_names_a_side_or_none() {
        assert_eq!(horizontal_position("left\n"), Some(Some(Side::Left)));
        assert_eq!(horizontal_position("right\n"), Some(Some(Side::Right)));
        assert_eq!(horizontal_position("center\n"), Some(None));
        assert_eq!(horizontal_position("unknown\n"), Some(None));
        assert!(horizontal_position("top\n").is_none());
    }

    #[test]
    fn usb_speeds_as_the_kernel_prints_them() {
        assert_eq!(usb_speed_kbps("480\n"), Some(480_000));
        assert_eq!(usb_speed_kbps("1.5\n"), Some(1_500));
        assert_eq!(usb_speed_kbps("20000\n"), Some(20_000_000));
        for junk in [
            "unknown\n",
            "nan\n",
            "inf\n",
            "1e12\n",
            "-5\n",
            "481\n",
            " 480\n",
            "480",
        ] {
            assert!(usb_speed_kbps(junk).is_none(), "{junk:?}");
        }
    }

    #[test]
    fn block_size_says_whether_a_medium_is_in() {
        assert_eq!(block_has_medium("31277232\n"), Some(true));
        assert_eq!(block_has_medium("0\n"), Some(false));
        for junk in ["", "\n", "+5\n", "5 \n", "5"] {
            assert!(block_has_medium(junk).is_none(), "{junk:?}");
        }
    }

    #[test]
    fn usb4_lane_speed_and_count() {
        assert_eq!(usb4_lane_kbps("20.0 Gb/s\n"), Some(20_000_000));
        assert_eq!(usb4_lane_kbps("10.0 Gb/s\n"), Some(10_000_000));
        assert_eq!(usb4_lane_kbps("40.0 Gb/s\n"), Some(40_000_000));
        for junk in [
            "20\n",
            "nan Gb/s\n",
            "1e12 Gb/s\n",
            "20.5 Gb/s\n",
            "0.0 Gb/s\n",
        ] {
            assert!(usb4_lane_kbps(junk).is_none(), "{junk:?}");
        }
        assert_eq!(usb4_lanes("2\n"), Some(2));
        assert_eq!(usb4_lanes("3\n"), Some(3));
        for junk in ["0\n", "4\n", "4000000000\n", "2"] {
            assert!(usb4_lanes(junk).is_none(), "{junk:?}");
        }
    }

    #[test]
    fn usb4_protocol_from_link() {
        assert_eq!(usb4_protocol("usb4\n"), Some(Some(Usb4Protocol::Usb4)));
        assert_eq!(
            usb4_protocol("tbt\n"),
            Some(Some(Usb4Protocol::Thunderbolt))
        );
        assert_eq!(usb4_protocol("none\n"), Some(None));
        assert!(usb4_protocol("usb3\n").is_none());
    }

    #[test]
    fn connect_type_and_removable_as_the_kernel_prints_them() {
        assert_eq!(connect_type("not used\n"), Some(ConnectType::NotUsed));
        assert!(connect_type("unknown\n").is_some_and(|t| !t.is_built_in()));
        assert!(connect_type("wired\n").is_none());
        assert_eq!(removable_is_fixed("fixed\n"), Some(true));
        assert_eq!(removable_is_fixed("unknown\n"), Some(false));
        assert!(removable_is_fixed("").is_none());
    }

    #[test]
    fn class_codes_are_two_lowercase_hex_digits() {
        assert_eq!(class_code("08\n"), Some(0x08));
        assert_eq!(class_code("ff\n"), Some(0xff));
        for junk in ["8\n", "FF\n", "+8\n", "008\n", "08"] {
            assert!(class_code(junk).is_none(), "{junk:?}");
        }
    }

    #[test]
    fn only_routers_one_cable_away_have_a_host_adapter() {
        let adapter = |name| router_name(name).and_then(RouterName::cable_hop_adapter);
        assert_eq!(
            router_name("1-a"),
            Some(RouterName {
                domain: 1,
                route: 0xa
            })
        );
        assert_eq!(adapter("0-3"), Some(3));
        // The host router, and behind the router on adapter 1, its adapter 3.
        assert_eq!(adapter("0-0"), None);
        assert_eq!(adapter("0-301"), None);
        assert!(router_name("0-301").is_some());
    }

    #[test]
    fn a_bos_is_read_as_the_kernel_keeps_it() {
        let usb2_extension: &[u8] = &[7, 0x10, 0x02, 0x02, 0x00, 0x00, 0x00];
        let superspeed: &[u8] = &[10, 0x10, 0x03, 0x00, 0x0e, 0x00, 0x01, 0x0a, 0xff, 0x07];
        let bos = |header: &[u8], caps: &[&[u8]]| [header, &caps.concat()].concat();
        let header = |count: u8| [5, 0x0f, 0, 0, count];
        assert_eq!(
            bos_is_superspeed(&bos(&header(2), &[usb2_extension, superspeed])),
            Some(true)
        );
        assert_eq!(
            bos_is_superspeed(&bos(&header(1), &[usb2_extension])),
            Some(false)
        );
        // A longer header, and a descriptor that isn't a device capability,
        // both of which the kernel takes.
        let long_header = [6, 0x0f, 0, 0, 2, 0];
        let not_a_capability: &[u8] = &[4, 0x30, 0x00, 0x00];
        let blob = bos(&long_header, &[not_a_capability, superspeed]);
        assert_eq!(bos_is_superspeed(&blob), Some(true));
        // What the kernel didn't keep: past the count it set, and from a
        // capability shorter than its type's minimum on.
        let past_count = bos(&header(1), &[usb2_extension, superspeed]);
        assert_eq!(bos_is_superspeed(&past_count), Some(false));
        let short = &superspeed[..9];
        let mut short = short.to_vec();
        short[0] = 9;
        assert_eq!(
            bos_is_superspeed(&bos(&header(2), &[&short, superspeed])),
            Some(false)
        );
        // A SuperSpeed capability without Gen 1; SuperSpeedPlus with all
        // its one sublink speed attribute, and without it.
        let high_speed_only: &[u8] = &[10, 0x10, 0x03, 0x00, 0x06, 0x00, 0x01, 0x0a, 0xff, 0x07];
        assert_eq!(
            bos_is_superspeed(&bos(&header(1), &[high_speed_only])),
            Some(false)
        );
        // The kernel's minimum for SuperSpeedPlus is the size with two
        // sublink speed attributes (`USB_DT_USB_SSP_CAP_SIZE(1)`, 20).
        let mut superspeed_plus = vec![0u8; 20];
        superspeed_plus[..5].copy_from_slice(&[20, 0x10, 0x0a, 0, 1]);
        let read = |cap: &[u8]| bos_is_superspeed(&bos(&header(1), &[cap]));
        assert_eq!(read(&superspeed_plus), Some(true));
        let mut one_attribute = superspeed_plus[..16].to_vec();
        one_attribute[0] = 16;
        one_attribute[4] = 0;
        assert_eq!(read(&one_attribute), Some(false));
        let mut three_attributes = superspeed_plus.clone();
        three_attributes[4] = 2;
        assert_eq!(read(&three_attributes), Some(false));
        for junk in [&b"not a BOS"[..], &[4, 0x0f, 0, 0], &[5, 0x0f, 0]] {
            assert!(bos_is_superspeed(junk).is_none(), "{junk:?}");
        }
    }

    #[test]
    fn other_thunderbolt_entries_are_not_routers() {
        // A domain, a retimer, an XDomain service, and names the kernel
        // doesn't give.
        for other in [
            "domain0", "0-0:1.1", "0-1.1", "0-", "0-A", "+0-1", "-1", "0-01", "00-1",
        ] {
            assert_eq!(router_name(other), None, "{other:?}");
        }
    }

    #[test]
    fn authorized_is_0_or_1() {
        assert_eq!(authorized("1\n"), Some(true));
        assert_eq!(authorized("0\n"), Some(false));
        for junk in ["2\n", "1", "yes\n"] {
            assert!(authorized(junk).is_none(), "{junk:?}");
        }
    }

    #[test]
    fn usb_ids_and_names_as_the_kernel_prints_them() {
        assert_eq!(usb_id("1d6b\n"), Some(0x1d6b));
        for junk in ["1D6B\n", "d6b\n", "01d6b\n", "1d6b"] {
            assert!(usb_id(junk).is_none(), "{junk:?}");
        }
        assert_eq!(name("Display 27\n"), Some("Display 27".into()));
        assert!(name("Display 27").is_none());
    }
}

//! Reading sysfs entries the reader of devices and the reader of sockets
//! share: attribute files, links and names, each failing with the path at
//! fault (`ReadError`).

use std::fs;
use std::path::{Path, PathBuf};

use super::attr;
use crate::input::{Entry, ReadError, entries, optional, warn_unless_gone};
use crate::model::observation::PortName;
use crate::model::placement::Side;
use cablegram_report::kernel_text;

/// An attribute file's value, parsed by `parse` (`attr`).
pub(super) fn attribute<T>(
    file: &Path,
    parse: impl FnOnce(&str) -> Option<T>,
) -> Result<T, ReadError> {
    let bytes = fs::read(file).map_err(|e| ReadError::io(file, e))?;
    parse_text(file, bytes, parse)
}

/// The text of `file`, `bytes`, parsed by `parse`. The kernel prints
/// attributes in ASCII, so text that isn't UTF-8 is unexpected, as a value
/// `parse` rejects is.
fn parse_text<T>(
    file: &Path,
    bytes: Vec<u8>,
    parse: impl FnOnce(&str) -> Option<T>,
) -> Result<T, ReadError> {
    let text = String::from_utf8(bytes)
        .map_err(|e| ReadError::unexpected(file, &String::from_utf8_lossy(e.as_bytes())))?;
    parse(&text).ok_or_else(|| ReadError::unexpected(file, &text))
}

/// The bytes of `file`, or `None` if it isn't there.
pub(super) fn optional_bytes(file: &Path) -> Result<Option<Vec<u8>>, ReadError> {
    optional(fs::read(file)).map_err(|e| ReadError::io(file, e))
}

/// As `attribute`, for a file that may not be there: `Ok(None)` then.
pub(super) fn optional_attribute<T>(
    file: &Path,
    parse: impl FnOnce(&str) -> Option<T>,
) -> Result<Option<T>, ReadError> {
    optional_bytes(file)?
        .map(|bytes| parse_text(file, bytes, parse))
        .transpose()
}

/// A name the device gives in `file`, if it gives one (`attr::name`). Its
/// bytes are the device's own: the kernel prints a USB4 router's
/// `device_name` and `vendor_name` as its DROM holds them, unchecked
/// (drivers/thunderbolt/eeprom.c), so a byte that isn't UTF-8 shows as
/// U+FFFD rather than making the device unreadable.
pub(super) fn optional_name(file: &Path) -> Result<Option<String>, ReadError> {
    let Some(bytes) = optional_bytes(file)? else {
        return Ok(None);
    };
    let text = String::from_utf8_lossy(&bytes);
    attr::name(&text)
        .map(Some)
        .ok_or_else(|| ReadError::unexpected(file, &text))
}

/// The side `physical_location/horizontal_position` under `dir` gives, if
/// the firmware gives one. A side that can't be read is logged, and the
/// port has none: its cards then go where the user's setting or the default
/// puts them.
pub(super) fn firmware_side(dir: &Path) -> Option<Side> {
    let file = dir.join("physical_location/horizontal_position");
    optional_attribute(&file, attr::horizontal_position)
        .inspect_err(|e| warn_unless_gone(dir, e))
        .ok()
        .flatten()
        .flatten()
}

/// The Type-C port a `connector` symlink points at (its target is the
/// `/sys/class/typec/portN` device), if there is one.
pub(super) fn linked_port(link: &Path) -> Result<Option<PortName>, ReadError> {
    link_target(link)?
        .map(|target| {
            Entry::at(target.clone())
                .and_then(|entry| PortName::parse(&entry.name))
                .ok_or_else(|| ReadError::NotToAPort {
                    link: link.to_path_buf(),
                    target,
                })
        })
        .transpose()
}

/// Where the symlink `link` leads, as a canonical directory, or `None` if
/// there is no such link, or it leads to something already gone.
pub(super) fn link_target(link: &Path) -> Result<Option<PathBuf>, ReadError> {
    optional(fs::canonicalize(link)).map_err(|e| ReadError::io(link, e))
}

/// The entries of `dir` (`entries`); none if `dir` isn't there.
pub(super) fn listing(dir: &Path) -> Result<Vec<Entry>, ReadError> {
    Ok(entries(dir)?.unwrap_or_default())
}

/// The entries of `dir` whose names start with `prefix`; none if `dir`
/// isn't there.
pub(super) fn entries_named(dir: &Path, prefix: &str) -> Result<Vec<Entry>, ReadError> {
    let found = listing(dir)?;
    Ok(found
        .into_iter()
        .filter(|e| e.name.starts_with(prefix))
        .collect())
}

/// The interface directories of the USB device `device`: `<name>:C.I`
/// (`usb_set_configuration`, drivers/usb/core/message.c), where a root hub
/// `usbN` is named by its device path, `N-0`. Only the active
/// configuration has them; a device not configured yet has none.
pub(super) fn interfaces(device: &Entry) -> Result<Vec<Entry>, ReadError> {
    let prefix = match kernel_text::numbered(&device.name, "usb") {
        Some(bus) => format!("{bus}-0:"),
        None => format!("{}:", device.name),
    };
    entries_named(&device.path, &prefix)
}

/// The ports of the USB hub `hub`: the `<name>-portN` entries of its
/// interface directories (`usb_hub_create_port_device`,
/// drivers/usb/core/port.c). A hub still being set up has fewer ports, or
/// none.
pub(super) fn hub_ports(hub: &Entry) -> Result<Vec<Entry>, ReadError> {
    let prefix = format!("{}-port", hub.name);
    let mut ports = Vec::new();
    for interface in interfaces(hub)? {
        ports.extend(entries_named(&interface.path, &prefix)?);
    }
    Ok(ports)
}

//! Reads the machine into an `Observation`: Type-C ports and USB / USB4
//! devices from sysfs, and power from the helper's report files.

pub mod reports;
pub mod sysfs;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::model::observation::{Observation, PortName};
use sysfs::{SysfsReader, SysfsReading};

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

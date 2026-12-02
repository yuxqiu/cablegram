//! Reads the reports `cablegram-powerd` writes, one per Type-C port.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::{Instant, SystemTime};

use cablegram_report::PortPower;

use crate::input::{ReadError, entries, warn_unless_gone};
use crate::model::observation::{PortName, Report};

/// The helper's reports by port, or `None` when its directory is missing:
/// the helper isn't running (systemd removes its RuntimeDirectory on stop).
/// A directory or report that can't be read is logged and left out; a
/// report removed while it was read (the helper rewrote it) is left out.
pub fn read(dir: &Path) -> Option<BTreeMap<PortName, Report>> {
    let files = match entries(dir) {
        Ok(files) => files?,
        Err(e) => {
            warn_unless_gone(dir, &e);
            return Some(BTreeMap::new());
        }
    };
    let mut reports = BTreeMap::new();
    for file in files {
        let Some(port) = cablegram_report::report_port(&file.name) else {
            continue;
        };
        let path = file.path;
        match read_report(&path) {
            Ok(report) => {
                reports.insert(port, report);
            }
            Err(e) => warn_unless_gone(&path, &e),
        }
    }
    Some(reports)
}

fn read_report(path: &Path) -> Result<Report, ReadError> {
    let io = |e| ReadError::io(path, e);
    let file = fs::File::open(path).map_err(io)?;
    let modified = file.metadata().and_then(|m| m.modified()).map_err(io)?;
    let power: PortPower =
        serde_json::from_reader(file).map_err(|error| ReadError::NotAReport {
            path: path.to_path_buf(),
            error,
        })?;
    // The file time is wall-clock; the tracker compares on the monotonic
    // clock, so carry the report's age over. A file time in the future
    // (after the clock stepped back) can't be shown to follow a plug, so the
    // report is left out until the helper rewrites it. A very old report
    // lands before every plug, so the tracker counts it as missing.
    let written_at = SystemTime::now()
        .duration_since(modified)
        .ok()
        .and_then(|age| Instant::now().checked_sub(age))
        .ok_or_else(|| ReadError::ReportFromTheFuture {
            path: path.to_path_buf(),
        })?;
    Ok(Report { power, written_at })
}

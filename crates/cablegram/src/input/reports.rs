//! Reads the reports `cablegram-powerd` writes, one per Type-C port.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;
use std::time::{Instant, SystemTime};

use cablegram_report::PortPower;

use crate::model::observation::{PortName, Report};

/// The helper's reports by port, or `None` when its directory is missing:
/// the helper isn't running (systemd removes its RuntimeDirectory on stop).
/// A directory or report that can't be read is logged and left out.
pub fn read(dir: &Path) -> Option<BTreeMap<PortName, Report>> {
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
        let Some(port) = cablegram_report::report_port(&path) else {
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
    // clock, so carry the report's age over. A file time in the future
    // (after the clock stepped back) can't be shown to follow a plug, so the
    // report is left out until the helper rewrites it. A very old report
    // lands before every plug, so the tracker counts it as missing.
    let written_at = SystemTime::now()
        .duration_since(modified)
        .ok()
        .and_then(|age| Instant::now().checked_sub(age))
        .ok_or("its modification time is in the future")?;
    Ok(Report { power, written_at })
}

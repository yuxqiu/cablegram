//! Reads the machine into an `Observation`: Type-C ports, USB sockets and
//! USB / USB4 devices from sysfs, and power from the helper's report files.

pub mod reports;
pub mod sysfs;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::model::observation::Observation;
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

    /// Reads the machine. What can't be read is logged
    /// (`warn_unless_gone`) and left out.
    pub fn observe(&self) -> Observation {
        let SysfsReading {
            typec_ports,
            sockets,
            devices,
        } = self.sysfs.read();
        Observation {
            typec_ports,
            sockets,
            devices,
            reports: reports::read(&self.report_dir),
        }
    }
}

/// Why something in sysfs or a report couldn't be read. Each names the
/// path at fault.
#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    /// A file, directory or link that couldn't be read.
    #[error("{}: {error}", path.display())]
    Io { path: PathBuf, error: io::Error },
    /// A value the kernel doesn't print there.
    #[error("{}: {}", path.display(), cablegram_report::kernel_text::unexpected(value))]
    Unexpected { path: PathBuf, value: String },
    /// A link that should lead to a Type-C port, leading elsewhere.
    #[error("{}: leads to {}, not a Type-C port", link.display(), target.display())]
    NotToAPort { link: PathBuf, target: PathBuf },
    /// A USB4 router one cable away, with no host router in its domain.
    #[error("{}: no host router in its domain", router.display())]
    NoHostRouter { router: PathBuf },
    /// The two halves of a USB 3 socket, as the kernel pairs them, that
    /// disagree.
    #[error("{}: its halves disagree on {on}", socket.display())]
    HalvesDisagree { socket: PathBuf, on: Disagreement },
    /// A report file that isn't one.
    #[error("{}: not a report: {error}", path.display())]
    NotAReport {
        path: PathBuf,
        error: serde_json::Error,
    },
    /// A report whose modification time is in the future, after the clock
    /// stepped back: it can't be shown to follow a plug.
    #[error("{}: its modification time is in the future", path.display())]
    ReportFromTheFuture { path: PathBuf },
}

/// What the two halves of a USB 3 socket can disagree on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disagreement {
    /// Whether it is built in (`connect_type`).
    BuiltIn,
    /// The Type-C port its `connector` link names.
    LinkedPort,
}

impl std::fmt::Display for Disagreement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Disagreement::BuiltIn => "whether it is built in",
            Disagreement::LinkedPort => "the Type-C port it is linked to",
        })
    }
}

impl ReadError {
    fn io(path: &Path, error: io::Error) -> Self {
        ReadError::Io {
            path: path.to_path_buf(),
            error,
        }
    }

    fn unexpected(path: &Path, value: &str) -> Self {
        ReadError::Unexpected {
            path: path.to_path_buf(),
            value: value.to_string(),
        }
    }
}

/// Logs `error` as a warning, unless `subject`, the device, port or file it
/// is about, is gone: one removed while it was read was unplugged, not
/// faulty. The error can't tell: a sysfs file removed while open fails with
/// ENODEV, not ENOENT (`kernfs_fop_read_iter`, fs/kernfs/file.c).
fn warn_unless_gone(subject: &Path, error: &ReadError) {
    if subject.exists() {
        log::warn!("{error}");
    }
}

/// `Ok(None)` for an entry that isn't there; any other error stays one.
fn optional<T>(read: io::Result<T>) -> io::Result<Option<T>> {
    match read {
        Ok(value) => Ok(Some(value)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// A directory entry: its path, and its name. Only entries named in UTF-8
/// are entries here: the kernel and the helper name theirs in ASCII.
#[derive(Debug, Clone)]
struct Entry {
    path: PathBuf,
    name: String,
}

impl Entry {
    /// The entry at `path`, if its name is UTF-8.
    fn at(path: PathBuf) -> Option<Entry> {
        let name = path.file_name()?.to_str()?.to_string();
        Some(Entry { path, name })
    }
}

/// The entries of the directory `dir` (`Entry`), or `None` if it isn't
/// there.
fn entries(dir: &Path) -> Result<Option<Vec<Entry>>, ReadError> {
    let Some(listing) = optional(fs::read_dir(dir)).map_err(|e| ReadError::io(dir, e))? else {
        return Ok(None);
    };
    let mut found = Vec::new();
    for entry in listing {
        let entry = entry.map_err(|e| ReadError::io(dir, e))?;
        found.extend(Entry::at(entry.path()));
    }
    Ok(Some(found))
}

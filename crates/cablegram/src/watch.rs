//! Event sources outside Wayland, as iced streams: the udev monitor and the
//! report directory. Each blocks on its fd in a thread of its own (the udev
//! monitor socket is libudev state, not `Send` across an executor) and wakes
//! the iced runtime through a channel. The items carry no data: they say
//! "look again". Each stream's first item comes once it watches, so a
//! change between the first reading and then isn't missed. An `Err` ends
//! the stream.

use std::ffi::OsStr;
use std::mem::MaybeUninit;
use std::os::fd::{BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use iced::futures::Stream;
use iced::futures::channel::mpsc::{self, UnboundedReceiver, UnboundedSender};
use rustix::event::{PollFd, PollFlags, poll};
use rustix::fs::inotify::{self, ReadFlags, WatchFlags};
use rustix::io::Errno;
use usbeehive::watch::{Watcher, WatcherConfig};

/// Why a watch stopped.
#[derive(Debug, Clone)]
pub enum WatchError {
    /// The path can't be watched as set (it has no parent, its parent is
    /// missing, a file stands in its place, or access is denied): a
    /// restart won't help.
    Unwatchable(String),
    /// Anything else, such as an inotify limit, which a restart may fix.
    Failed(String),
}

impl WatchError {
    /// What went wrong when watching `path` failed with `errno`, by whether
    /// the path itself is at fault.
    fn on_path(errno: Errno, message: String) -> Self {
        match errno {
            Errno::NOENT | Errno::NOTDIR | Errno::ACCESS => WatchError::Unwatchable(message),
            _ => WatchError::Failed(message),
        }
    }

    fn prefixed(self, prefix: &str) -> Self {
        match self {
            WatchError::Unwatchable(e) => WatchError::Unwatchable(format!("{prefix}{e}")),
            WatchError::Failed(e) => WatchError::Failed(format!("{prefix}{e}")),
        }
    }
}

type Change = Result<(), WatchError>;
type Changes = UnboundedSender<Change>;

/// One item per burst of uevents in the popup's subsystems. `block` brings
/// the disks of storage devices: usb-storage adds them after its scan delay,
/// after the `usb` events, and a card reader reports a medium going in or
/// out as a `change` of its disk.
pub fn uevents() -> impl Stream<Item = Change> {
    let (tx, rx) = mpsc::unbounded();
    std::thread::spawn(move || {
        if let Err(e) = watch_uevents(&tx) {
            let _ = tx.unbounded_send(Err(WatchError::Failed(e)));
        }
    });
    rx
}

fn watch_uevents(tx: &Changes) -> Result<(), String> {
    let config = WatcherConfig {
        subsystems: ["usb", "typec", "thunderbolt", "block"]
            .map(String::from)
            .to_vec(),
    };
    let mut watcher =
        Watcher::with_config(&config).map_err(|e| format!("cannot watch udev: {e}"))?;
    if tx.unbounded_send(Ok(())).is_err() {
        return Ok(());
    }
    loop {
        // SAFETY: the watcher owns the fd and outlives this borrow.
        let fd = unsafe { BorrowedFd::borrow_raw(watcher.fd()) };
        poll(&mut [PollFd::new(&fd, PollFlags::IN)], None)
            .map_err(|e| format!("cannot wait for uevents: {e}"))?;
        watcher.drain();
        if tx.unbounded_send(Ok(())).is_err() {
            return Ok(());
        }
    }
}

/// One item per change in `dir`: cablegram-powerd rewrites its reports
/// after every power change, a reason to look again even without a uevent.
/// The directory may not exist yet (the helper isn't running, or hasn't
/// started): then its parent is watched until it appears, and again if it
/// goes away.
pub fn directory_changes(dir: PathBuf) -> UnboundedReceiver<Change> {
    let (tx, rx) = mpsc::unbounded();
    std::thread::spawn(move || {
        if let Err(e) = watch_directory(&dir, &tx) {
            let prefix = format!("cannot watch {}: ", dir.display());
            let _ = tx.unbounded_send(Err(e.prefixed(&prefix)));
        }
    });
    rx
}

/// What happens to a directory's files that may change a report.
const CONTENT: WatchFlags = WatchFlags::CLOSE_WRITE
    .union(WatchFlags::MOVED_TO)
    .union(WatchFlags::MOVED_FROM)
    .union(WatchFlags::CREATE)
    .union(WatchFlags::DELETE);

fn watch_directory(dir: &Path, tx: &Changes) -> Result<(), WatchError> {
    let failed = |e: Errno| WatchError::Failed(e.to_string());
    let fd = inotify::init(inotify::CreateFlags::CLOEXEC).map_err(failed)?;
    let mut buffer = [MaybeUninit::<u8>::uninit(); 4096];
    let mut reader = inotify::Reader::new(&fd, &mut buffer);
    loop {
        // Each pass starts with an item once its watch is in place: the
        // stream's first, then one for the directory having come or gone,
        // and its files with it.
        match inotify::add_watch(&fd, dir, CONTENT | WatchFlags::ONLYDIR) {
            Ok(wd) => {
                if tx.unbounded_send(Ok(())).is_err() {
                    return Ok(());
                }
                // Until the directory goes (the kernel then drops the watch).
                loop {
                    let event = reader.next().map_err(failed)?;
                    // An overflowing queue lost events, so look again.
                    let overflow = event.events().contains(ReadFlags::QUEUE_OVERFLOW);
                    if event.wd() != wd && !overflow {
                        continue;
                    }
                    if event.events().contains(ReadFlags::IGNORED) {
                        break;
                    }
                    if tx.unbounded_send(Ok(())).is_err() {
                        return Ok(());
                    }
                }
            }
            Err(Errno::NOENT) => {
                if !wait_for(&fd, &mut reader, dir, tx)? {
                    return Ok(());
                }
            }
            Err(e) => return Err(WatchError::on_path(e, e.to_string())),
        }
    }
}

/// Waits until `dir` exists, watching its parent, after sending an item
/// once that watch is in place. Returns false if the stream has ended.
fn wait_for(
    fd: &OwnedFd,
    reader: &mut inotify::Reader<'_, &OwnedFd>,
    dir: &Path,
    tx: &Changes,
) -> Result<bool, WatchError> {
    let (Some(parent), Some(name)) = (dir.parent(), dir.file_name()) else {
        return Err(WatchError::Unwatchable(
            "it has no parent directory to wait in".into(),
        ));
    };
    let wd = inotify::add_watch(
        fd,
        parent,
        WatchFlags::CREATE | WatchFlags::MOVED_TO | WatchFlags::ONLYDIR,
    )
    .map_err(|e| {
        WatchError::on_path(
            e,
            format!("it doesn't exist, and its parent can't be watched: {e}"),
        )
    })?;
    if tx.unbounded_send(Ok(())).is_err() {
        return Ok(false);
    }
    // It may have appeared before the watch started.
    while !dir.is_dir() {
        let event = reader
            .next()
            .map_err(|e| WatchError::Failed(e.to_string()))?;
        let named = event
            .file_name()
            .is_some_and(|n| OsStr::from_bytes(n.to_bytes()) == name);
        if event.wd() == wd && named {
            break;
        }
    }
    // Errors only if the kernel already dropped the watch.
    let _ = inotify::remove_watch(fd, wd);
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::futures::channel::mpsc::TryRecvError;
    use std::time::{Duration, Instant};

    type Items = UnboundedReceiver<Change>;

    /// The next item, waiting up to a second; `None` if none came.
    fn next_item(items: &mut Items) -> Option<Change> {
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            match items.try_recv() {
                Ok(item) => return Some(item),
                Err(TryRecvError::Closed) => panic!("the watch ended"),
                Err(_) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => return None,
            }
        }
    }

    /// Expects at least one change, then drains the rest of its burst.
    fn expect_change(items: &mut Items, what: &str) {
        match next_item(items) {
            Some(Ok(())) => {}
            Some(Err(e)) => panic!("{what}: the watch failed: {e:?}"),
            None => panic!("{what}: no change reported"),
        }
        std::thread::sleep(Duration::from_millis(50));
        while let Ok(item) = items.try_recv() {
            item.unwrap_or_else(|e| panic!("{what}: the watch failed: {e:?}"));
        }
    }

    #[test]
    fn a_directory_is_watched_through_appearing_changing_and_going() {
        let parent = tempfile::tempdir().unwrap();
        let dir = parent.path().join("reports");
        let items = &mut directory_changes(dir.clone());
        expect_change(items, "watching the parent");
        std::fs::create_dir(&dir).unwrap();
        expect_change(items, "the directory appeared");
        std::fs::write(dir.join("port0.json"), "{}").unwrap();
        expect_change(items, "a report was written");
        std::fs::remove_dir_all(&dir).unwrap();
        expect_change(items, "the directory went");
        std::fs::create_dir(&dir).unwrap();
        expect_change(items, "the directory came back");
        std::fs::write(dir.join("port0.json"), "{}").unwrap();
        expect_change(items, "a report was written in the new directory");
    }

    #[test]
    fn a_directory_whose_parent_is_missing_cannot_be_watched() {
        let parent = tempfile::tempdir().unwrap();
        let items = &mut directory_changes(parent.path().join("missing/reports"));
        assert!(matches!(
            next_item(items),
            Some(Err(WatchError::Unwatchable(_)))
        ));
    }
}

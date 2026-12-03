//! The report file contract between `cablegram-powerd` and `cablegram`:
//! what a report holds, where it lives, and how it is written; and how the
//! kernel prints the sysfs values both read (`kernel_text`); and how both
//! log (`log_setup`).
//!
//! The `ucsi` types inside `PortPower` serialise as they are, so their
//! names are part of the file format too: `PowerRole`, `NonPdMode`,
//! `PdContract` (stored as its `rdo` and `source_pdos`), `SourcePdos` (a
//! list of `Pdo`s) and `Pdo`. Both binaries ship from this workspace, so the format
//! has no version.

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use ucsi::{NonPdMode, PdContract, PowerRole};

/// How the kernel prints sysfs values: the one rule for reading them, in
/// the helper and in the popup.
pub mod kernel_text {
    use std::str::FromStr;

    /// The value in an attribute file's `text`: all of it but the newline
    /// the kernel ends it with (`sysfs_emit(buf, "...\n")`).
    pub fn value(text: &str) -> Option<&str> {
        text.strip_suffix('\n')
    }

    /// `text` as a number printed in decimal (`%d`, `%u`, `%llu`): digits
    /// only, with no sign, spaces or leading zero (`unpadded`).
    pub fn decimal<T: FromStr>(text: &str) -> Option<T> {
        let digits = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
        unpadded(text)
            .filter(|_| digits)
            .and_then(|text| text.parse().ok())
    }

    /// `text` if it is lowercase hex digits, as `%x` prints them.
    pub fn lower_hex(text: &str) -> Option<&str> {
        let digit = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
        (!text.is_empty() && text.bytes().all(digit)).then_some(text)
    }

    /// `text` if it has no leading zero, unless it is "0": a number printed
    /// with no width (`%u`, `%x`).
    pub fn unpadded(text: &str) -> Option<&str> {
        (text.len() == 1 || !text.starts_with('0')).then_some(text)
    }

    /// The number in a kernel name `<prefix>N`, N printed in decimal:
    /// `usbN` for a root hub (`usb_alloc_dev`, drivers/usb/core/usb.c),
    /// `portN` for a Type-C port (`typec_register_port`,
    /// drivers/usb/typec/class.c).
    pub fn numbered(name: &str, prefix: &str) -> Option<u32> {
        decimal(name.strip_prefix(prefix)?)
    }

    /// What a value the kernel doesn't print for an attribute says.
    pub fn unexpected(text: &str) -> String {
        format!("{text:?} isn't a value the kernel prints")
    }
}

/// How both binaries log: to stderr, through `log`.
pub mod log_setup {
    use std::io::Write as _;

    /// Starts logging for the binary `program`: its own lines at info and
    /// up, other crates' errors, and more as `RUST_LOG` adds (e.g.
    /// `RUST_LOG=iced_wgpu=info`). Its own lines are those whose target
    /// starts with its crate name (`program`, with `_` for `-`), the
    /// filter's own rule (env_filter matches a module by prefix), and start
    /// with `program: ` (`source`), except in the journal, which names the
    /// program itself; others start with their target. When stderr is
    /// the journal, every line starts with its record's syslog priority,
    /// `<4>` for a warning (sd-daemon(3)), so `journalctl -p warning` lists
    /// the problems whole, a panic included.
    pub fn init(program: &'static str) {
        let module = program.replace('-', "_");
        let panic_target = module.clone();
        let to_journal = stderr_is_journal();
        env_logger::Builder::new()
            .filter_level(log::LevelFilter::Error)
            .filter_module(&module, log::LevelFilter::Info)
            .parse_env(env_logger::Env::default())
            .format(move |out, record| {
                let priority = to_journal.then(|| syslog_priority(record.level()));
                let source = source(to_journal, program, record.target());
                let message = record.args().to_string();
                out.write_all(lines(priority, source, &message).as_bytes())
            })
            .init();
        // In the journal, a panic is logged, so it has its priority;
        // elsewhere it reads as Rust prints it.
        if to_journal {
            std::panic::set_hook(Box::new(move |panic| {
                log::error!(target: &panic_target, "{panic}");
            }));
        }
    }

    /// The syslog priority of a log level (sd-daemon(3)).
    fn syslog_priority(level: log::Level) -> u8 {
        match level {
            log::Level::Error => 3,
            log::Level::Warn => 4,
            log::Level::Info => 6,
            log::Level::Debug | log::Level::Trace => 7,
        }
    }

    /// What a line from `target` starts with, in `program`'s log: the
    /// target, for another crate's line; for the program's own line (its
    /// crate name, with `_` for `-`, starts the target, as the filter
    /// matches it), the program, except in the journal, which names the
    /// program of each line itself.
    fn source<'a>(to_journal: bool, program: &'a str, target: &'a str) -> Option<&'a str> {
        let own = target.starts_with(&program.replace('-', "_"));
        match (own, to_journal) {
            (true, true) => None,
            (true, false) => Some(program),
            (false, _) => Some(target),
        }
    }

    /// `message` from `source` as log lines, each ending in a newline and
    /// starting with `<priority>` when there is one, then `source: ` when
    /// there is one. journald takes each line of a stream as its own entry,
    /// at the priority it starts with (systemd.exec(5),
    /// `SyslogLevelPrefix=`), so every line carries it.
    fn lines(priority: Option<u8>, source: Option<&str>, message: &str) -> String {
        let priority = priority.map_or(String::new(), |p| format!("<{p}>"));
        let source = source.map_or(String::new(), |s| format!("{s}: "));
        let prefix = format!("{priority}{source}");
        let mut lines: Vec<&str> = message.lines().collect();
        if lines.is_empty() {
            lines.push("");
        }
        lines
            .iter()
            .map(|line| format!("{prefix}{line}\n"))
            .collect()
    }

    /// Whether stderr is the journal: systemd names the journal stream of
    /// a service's stderr in `JOURNAL_STREAM`, and the variable can outlive
    /// it in a child whose stderr is elsewhere, so its device and inode
    /// must match stderr's (systemd.exec(5), `$JOURNAL_STREAM`).
    fn stderr_is_journal() -> bool {
        let Some(stream) = std::env::var("JOURNAL_STREAM").ok() else {
            return false;
        };
        rustix::fs::fstat(std::io::stderr())
            .is_ok_and(|stat| names_stream(&stream, stat.st_dev, stat.st_ino))
    }

    /// Whether `journal_stream`, `JOURNAL_STREAM`'s `<device>:<inode>`,
    /// names the file of device `dev` and inode `ino`. systemd prints both
    /// in decimal with no width (`kernel_text::decimal`).
    fn names_stream(journal_stream: &str, dev: u64, ino: u64) -> bool {
        journal_stream.split_once(':').is_some_and(|(d, i)| {
            super::kernel_text::decimal::<u64>(d) == Some(dev)
                && super::kernel_text::decimal::<u64>(i) == Some(ino)
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn every_line_of_a_message_carries_its_priority_and_source() {
            assert_eq!(
                lines(
                    Some(3),
                    Some("iced_wgpu"),
                    "config.toml: TOML parse error\n  |\nside must be left"
                ),
                "<3>iced_wgpu: config.toml: TOML parse error\n<3>iced_wgpu:   |\n<3>iced_wgpu: side must be left\n"
            );
            assert_eq!(
                lines(None, Some("cablegram"), "ready"),
                "cablegram: ready\n"
            );
            assert_eq!(lines(Some(3), Some("cablegram"), ""), "<3>cablegram: \n");
        }

        /// journald names the program of each line itself, so in the
        /// journal a program's own lines carry only their priority.
        #[test]
        fn in_the_journal_own_lines_are_not_named_twice() {
            assert_eq!(source(true, "cablegram", "cablegram::input"), None);
            assert_eq!(
                source(false, "cablegram", "cablegram::input"),
                Some("cablegram")
            );
            assert_eq!(
                source(true, "cablegram", "wgpu_core::device"),
                Some("wgpu_core::device")
            );
            assert_eq!(
                lines(Some(4), None, "port1: no data"),
                "<4>port1: no data\n"
            );
        }

        #[test]
        fn journal_stream_names_a_device_and_inode() {
            assert!(names_stream("9:36198", 9, 36198));
            for other in [
                "9:36199", "8:36198", "9", "9:", ":36198", "9:+36198", " 9:36198", "09:36198",
            ] {
                assert!(!names_stream(other, 9, 36198), "{other:?}");
            }
        }
    }
}

/// Default directory for the reports, one `<port>.json` per Type-C port.
/// The NixOS module creates it as the service's `RuntimeDirectory`
/// (`nix/nixos-module.nix`).
pub const REPORT_DIR: &str = "/run/cablegram";

/// A `/sys/class/typec` port name, e.g. `port1`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PortName(pub String);

impl PortName {
    /// The port named `name`, if it is a Type-C port's name: `portN`, N
    /// in decimal (`"port%d"`, `typec_register_port`,
    /// drivers/usb/typec/class.c). A port's partner, cable and plugs share
    /// its directory and add `-partner` and so on.
    pub fn parse(name: &str) -> Option<PortName> {
        kernel_text::numbered(name, "port")?;
        Some(PortName(name.to_string()))
    }
}

impl fmt::Display for PortName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Where the report for `port` lives.
pub fn report_path(dir: &Path, port: &PortName) -> PathBuf {
    dir.join(format!("{port}.json"))
}

/// The port a report file named `file_name` belongs to; `None` for
/// anything that isn't a finished report, such as the temporary file
/// `write_report` renames into place.
pub fn report_port(file_name: &str) -> Option<PortName> {
    PortName::parse(file_name.strip_suffix(".json")?)
}

/// Writes a port's report so readers never see half a file: a temporary
/// sibling first, then a rename over the report.
///
/// The temporary name carries the process id, so a `--once` run beside the
/// service never renames the other's file. It is created with `create_new`,
/// which refuses any existing entry, a planted symlink included, and
/// `rename` replaces the report's directory entry without following a link
/// there: the helper (root) never writes through a symlink planted at the
/// report or temporary name. `dir` itself is trusted; it must not be
/// writable by others.
pub fn write_report(dir: &Path, port: &PortName, power: &PortPower) -> io::Result<()> {
    let tmp = dir.join(format!("{port}.json.{}.tmp", std::process::id()));
    // Left behind by an earlier process with the same id that died between
    // writing and renaming. Removing a symlink removes the link itself.
    match fs::remove_file(&tmp) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
    file.write_all(&serde_json::to_vec_pretty(power)?)?;
    fs::rename(tmp, report_path(dir, port))
}

/// The contents of a report file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PortPower {
    Disconnected,
    /// Connected without a USB-PD contract (default USB power, BC 1.2 or
    /// Type-C current).
    NoPowerDelivery {
        role: PowerRole,
        mode: NonPdMode,
    },
    /// A USB-PD contract. Its PDOs are the profiles of whichever side
    /// supplies the power: the partner when `role` is `sink`, this machine
    /// when it is `source`.
    Contract {
        role: PowerRole,
        contract: PdContract,
    },
    Error {
        message: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_files_are_named_after_their_port() {
        let port = PortName("port1".into());
        let path = report_path(Path::new("/run/cablegram"), &port);
        assert_eq!(path, Path::new("/run/cablegram/port1.json"));
        assert_eq!(report_port("port1.json"), Some(port));
        for other in [
            "port1.json.1234.tmp",
            "port1",
            "notes.json",
            "port1-partner.json",
        ] {
            assert_eq!(report_port(other), None, "{other:?}");
        }
    }

    #[test]
    fn numbered_names() {
        assert_eq!(kernel_text::numbered("usb3", "usb"), Some(3));
        for other in ["usb", "usb+3", "usb03", "usb3-port1", "3-2", "Usb3"] {
            assert_eq!(kernel_text::numbered(other, "usb"), None, "{other:?}");
        }
    }

    #[test]
    fn port_names_are_the_kernels() {
        assert_eq!(PortName::parse("port10"), Some(PortName("port10".into())));
        for other in ["port", "port1-partner", "port+1", "Port1", "usb3-port1"] {
            assert_eq!(PortName::parse(other), None, "{other:?}");
        }
    }

    #[test]
    fn report_with_pdos_out_of_source_order_is_refused() {
        let json = r#"{"state":"contract","role":"sink","contract":{"rdo":268635436,
            "source_pdos":[{"type":"fixed","voltage_mv":20000,"max_current_ma":3000}]}}"#;
        let error = serde_json::from_str::<PortPower>(json).unwrap_err();
        assert!(error.to_string().contains("5 V"), "{error}");
    }

    #[test]
    fn report_whose_rdo_selects_a_missing_pdo_is_refused() {
        // Object position 2 of a list with one PDO.
        let json = r#"{"state":"contract","role":"sink","contract":{"rdo":537332162,
            "source_pdos":[{"type":"fixed","voltage_mv":5000,"max_current_ma":3000}]}}"#;
        let error = serde_json::from_str::<PortPower>(json).unwrap_err();
        assert!(error.to_string().contains("PDO 2"), "{error}");
    }

    #[test]
    fn writing_a_report_never_follows_a_planted_link() {
        let scratch = tempfile::tempdir().unwrap();
        let dir = scratch.path();
        let victim = dir.join("victim");
        fs::write(&victim, "precious").unwrap();
        let port = PortName("port0".into());
        let tmp = dir.join(format!("port0.json.{}.tmp", std::process::id()));
        std::os::unix::fs::symlink(&victim, &tmp).unwrap();

        write_report(dir, &port, &PortPower::Disconnected).unwrap();

        assert_eq!(fs::read_to_string(&victim).unwrap(), "precious");
        let written = fs::read_to_string(report_path(dir, &port)).unwrap();
        assert_eq!(
            serde_json::from_str::<PortPower>(&written).unwrap(),
            PortPower::Disconnected
        );
        assert!(!tmp.exists() && tmp.symlink_metadata().is_err());
    }

    #[test]
    fn report_json_shape() {
        assert_eq!(
            serde_json::to_string(&PortPower::Disconnected).unwrap(),
            r#"{"state":"disconnected"}"#
        );
        let no_pd = PortPower::NoPowerDelivery {
            role: PowerRole::Source,
            mode: NonPdMode::TypeC1_5A,
        };
        let json = serde_json::to_string(&no_pd).unwrap();
        assert_eq!(serde_json::from_str::<PortPower>(&json).unwrap(), no_pd);
    }
}

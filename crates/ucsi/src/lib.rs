//! UCSI read commands for the kernel's debugfs interface
//! (`/sys/kernel/debug/usb/ucsi/<dev>/{command,response}`), and decoders for
//! their responses. No I/O happens here.
//!
//! Bit layouts follow Linux v6.18.65: `drivers/usb/typec/ucsi/ucsi.h` for
//! commands and the connector status, `include/linux/usb/pd.h` for PDOs and
//! RDOs.

use std::fmt;

use serde::{Deserialize, Serialize};

/// A UCSI connector number. UCSI numbers connectors from 1 (`ucsi.h`:
/// `UCSI_CONNECTOR_NUMBER` is a 7-bit field; 0 is not a connector).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Connector(u8);

impl Connector {
    pub fn new(number: u8) -> Option<Self> {
        (1..=0x7f).contains(&number).then_some(Self(number))
    }

    pub fn number(self) -> u8 {
        self.0
    }
}

/// Which side of the link advertises the source PDOs being asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PdoOwner {
    /// The device at the other end of the cable.
    Partner,
    /// This machine's own port.
    Local,
}

/// A source advertises at most 7 PDOs (`pd.h`: `PDO_MAX_OBJECTS`), and one
/// debugfs response holds at most 4 (16 bytes, `struct ucsi_debugfs_entry`;
/// the kernel's own `UCSI_MAX_PDOS` is 4). So the list comes in two pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PdoPage {
    /// PDOs 1–4.
    First,
    /// PDOs 5–7.
    Second,
}

impl PdoPage {
    fn offset(self) -> u8 {
        match self {
            PdoPage::First => 0,
            PdoPage::Second => 4,
        }
    }

    fn capacity(self) -> usize {
        match self {
            PdoPage::First => 4,
            PdoPage::Second => 3,
        }
    }

    /// The page to read after this one returned `received` PDOs: a page
    /// that comes back short is the end of the list.
    pub fn next(self, received: usize) -> Option<PdoPage> {
        match self {
            PdoPage::First if received == self.capacity() => Some(PdoPage::Second),
            PdoPage::First | PdoPage::Second => None,
        }
    }
}

/// The read-only commands this crate can encode. Write commands
/// (connector reset, role swaps, …) are deliberately not representable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// Source PDOs advertised by `owner`.
    SourcePdos {
        connector: Connector,
        owner: PdoOwner,
        page: PdoPage,
    },
    ConnectorStatus {
        connector: Connector,
    },
}

impl Command {
    /// The value to write to the debugfs `command` file.
    pub fn encode(self) -> u64 {
        // ucsi.h: UCSI_GET_PDOS = 0x10, UCSI_GET_CONNECTOR_STATUS = 0x12,
        // UCSI_CONNECTOR_NUMBER(n) = n << 16.
        match self {
            Command::SourcePdos {
                connector,
                owner,
                page,
            } => {
                let (offset, count) = (u64::from(page.offset()), page.capacity() as u64);
                0x10 | (u64::from(connector.0) << 16)
                    | (u64::from(owner == PdoOwner::Partner) << 23) // UCSI_GET_PDOS_PARTNER_PDO
                    | (offset << 24) // UCSI_GET_PDOS_PDO_OFFSET
                    | ((count - 1) << 32) // UCSI_GET_PDOS_NUM_PDOS
                    | (1 << 34) // UCSI_GET_PDOS_SRC_PDOS
            }
            Command::ConnectorStatus { connector } => 0x12 | (u64::from(connector.0) << 16),
        }
    }
}

/// The 16 bytes of a debugfs `response`, in message order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Response([u8; 16]);

#[derive(Debug, PartialEq, Eq)]
pub struct ParseError(String);

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unexpected debugfs response {:?}", self.0)
    }
}

impl std::error::Error for ParseError {}

impl Response {
    /// Parses the debugfs text. The kernel prints
    /// `"0x%016llx%016llx\n"` with the high 64 bits first (`debugfs.c`,
    /// `ucsi_resp_show`); the message itself is little-endian.
    pub fn parse(text: &str) -> Result<Self, ParseError> {
        let err = || ParseError(text.to_string());
        let hex = text.trim().strip_prefix("0x").ok_or_else(err)?;
        if hex.len() != 32 {
            return Err(err());
        }
        let high = u64::from_str_radix(&hex[..16], 16).map_err(|_| err())?;
        let low = u64::from_str_radix(&hex[16..], 16).map_err(|_| err())?;
        let mut bytes = [0; 16];
        bytes[..8].copy_from_slice(&low.to_le_bytes());
        bytes[8..].copy_from_slice(&high.to_le_bytes());
        Ok(Self(bytes))
    }

    fn word(&self, index: usize) -> u32 {
        u32::from_le_bytes(self.0[index * 4..index * 4 + 4].try_into().unwrap())
    }

    /// The PDOs in a `GET_PDOS` response. The response carries no count, so
    /// trailing zero words are taken as absent: a zero PDO would be a fixed
    /// supply of 0 V, which no source advertises.
    pub fn pdos(&self) -> Vec<u32> {
        let mut words: Vec<u32> = (0..self.0.len() / 4).map(|i| self.word(i)).collect();
        while words.last() == Some(&0) {
            words.pop();
        }
        words
    }

    pub fn connector_status(&self) -> ConnectorStatus {
        // ucsi.h: UCSI_CONSTAT_PWR_OPMODE bits 16..18, CONNECTED bit 19,
        // PWR_DIR bit 20, RDO bits 32..63 (the same in every UCSI version).
        let first = self.word(0);
        if first & (1 << 19) == 0 {
            return ConnectorStatus::Disconnected;
        }
        // ucsi.c passes PWR_DIR to typec_set_pwr_role(), where
        // TYPEC_SINK = 0 and TYPEC_SOURCE = 1 (include/linux/usb/typec.h).
        let role = if first & (1 << 20) != 0 {
            PowerRole::Source
        } else {
            PowerRole::Sink
        };
        // UCSI_CONSTAT_PWR_OPMODE_*: 0 none, 1 default, 2 BC, 3 PD,
        // 4 Type-C 1.5 A, 5 Type-C 3.0 A.
        let supply = match (first >> 16) & 0x7 {
            3 => Supply::PowerDelivery { rdo: self.word(1) },
            0 => Supply::NoPowerDelivery(NonPdMode::None),
            1 => Supply::NoPowerDelivery(NonPdMode::Default),
            2 => Supply::NoPowerDelivery(NonPdMode::BatteryCharging),
            4 => Supply::NoPowerDelivery(NonPdMode::TypeC1_5A),
            5 => Supply::NoPowerDelivery(NonPdMode::TypeC3_0A),
            other => Supply::NoPowerDelivery(NonPdMode::Reserved(other)),
        };
        ConnectorStatus::Connected { role, supply }
    }
}

/// `GET_CONNECTOR_STATUS`, reduced to what the power report needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectorStatus {
    Disconnected,
    Connected { role: PowerRole, supply: Supply },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Supply {
    /// A USB-PD contract; `rdo` is the Request Data Object behind it.
    PowerDelivery {
        rdo: u32,
    },
    NoPowerDelivery(NonPdMode),
}

/// The power operation modes other than USB-PD (`UCSI_CONSTAT_PWR_OPMODE_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NonPdMode {
    None,
    Default,
    BatteryCharging,
    TypeC1_5A,
    TypeC3_0A,
    Reserved(u32),
}

/// This machine's power role on the connector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerRole {
    /// The machine takes power (it is charging).
    Sink,
    /// The machine gives power to the partner.
    Source,
}

impl PowerRole {
    /// Whose source PDOs the contract's RDO points into.
    pub fn source_pdo_owner(self) -> PdoOwner {
        match self {
            PowerRole::Sink => PdoOwner::Partner,
            PowerRole::Source => PdoOwner::Local,
        }
    }
}

/// A decoded Power Data Object (`pd.h`). Voltages in mV, currents in mA,
/// power in mW.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Pdo {
    Fixed {
        voltage_mv: u32,
        max_current_ma: u32,
    },
    Battery {
        min_voltage_mv: u32,
        max_voltage_mv: u32,
        max_power_mw: u32,
    },
    Variable {
        min_voltage_mv: u32,
        max_voltage_mv: u32,
        max_current_ma: u32,
    },
    Pps {
        min_voltage_mv: u32,
        max_voltage_mv: u32,
        max_current_ma: u32,
    },
    /// An augmented PDO subtype the kernel's `pd.h` does not decode.
    OtherAugmented { raw: u32 },
}

impl Pdo {
    pub fn decode(raw: u32) -> Self {
        let field = |shift: u32, mask: u32| (raw >> shift) & mask;
        // pd.h: PDO_TYPE_SHIFT 30; PDO_VOLT_MASK, PDO_CURR_MASK, PDO_PWR_MASK
        // are all 0x3ff; voltages in 50 mV, currents in 10 mA, power in 250 mW.
        match field(30, 0x3) {
            0 => Pdo::Fixed {
                voltage_mv: field(10, 0x3ff) * 50,
                max_current_ma: field(0, 0x3ff) * 10,
            },
            1 => Pdo::Battery {
                min_voltage_mv: field(10, 0x3ff) * 50,
                max_voltage_mv: field(20, 0x3ff) * 50,
                max_power_mw: field(0, 0x3ff) * 250,
            },
            2 => Pdo::Variable {
                min_voltage_mv: field(10, 0x3ff) * 50,
                max_voltage_mv: field(20, 0x3ff) * 50,
                max_current_ma: field(0, 0x3ff) * 10,
            },
            // pd.h: APDO subtype at bit 28, 0 = PPS; PPS voltages in 100 mV
            // (mask 0xff), current in 50 mA (mask 0x7f).
            _ if field(28, 0x3) == 0 => Pdo::Pps {
                min_voltage_mv: field(8, 0xff) * 100,
                max_voltage_mv: field(17, 0xff) * 100,
                max_current_ma: field(0, 0x7f) * 50,
            },
            _ => Pdo::OtherAugmented { raw },
        }
    }
}

/// The power contract the sink agreed to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Contract {
    /// 1-based position of the selected PDO in the source's list.
    pub object_position: u8,
    pub voltage_mv: u32,
    pub current_ma: u32,
}

impl Contract {
    pub fn power_mw(&self) -> u32 {
        // mV × mA = µW.
        ((u64::from(self.voltage_mv) * u64::from(self.current_ma)) / 1000) as u32
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ContractError {
    /// The RDO points past the PDOs the source advertised.
    NoSuchPdo {
        object_position: u8,
        pdo_count: usize,
    },
    /// A variable, battery or unknown supply: the RDO alone does not fix the
    /// voltage.
    VoltageNotDetermined(Pdo),
}

impl fmt::Display for ContractError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ContractError::NoSuchPdo {
                object_position,
                pdo_count,
            } => write!(
                f,
                "the contract selects PDO {object_position}, but the source advertised {pdo_count}"
            ),
            ContractError::VoltageNotDetermined(pdo) => {
                write!(
                    f,
                    "the contract selects {pdo:?}, whose voltage the RDO doesn't fix"
                )
            }
        }
    }
}

/// Combines the source's PDOs with the sink's RDO.
pub fn contract(source_pdos: &[u32], rdo: u32) -> Result<Contract, ContractError> {
    // pd.h: RDO_OBJ_POS_SHIFT 28, RDO_OBJ_POS_MASK 0x7.
    let object_position = ((rdo >> 28) & 0x7) as u8;
    let index = usize::from(object_position)
        .checked_sub(1)
        .filter(|i| *i < source_pdos.len())
        .ok_or(ContractError::NoSuchPdo {
            object_position,
            pdo_count: source_pdos.len(),
        })?;
    let (voltage_mv, current_ma) = match Pdo::decode(source_pdos[index]) {
        // pd.h: RDO_FIXED_OP_CURR_SHIFT 10, 10 mA units.
        Pdo::Fixed { voltage_mv, .. } => (voltage_mv, ((rdo >> 10) & 0x3ff) * 10),
        // pd.h: RDO_PROG_VOLT_SHIFT 9 (mask 0x7ff, 20 mV units),
        // RDO_PROG_CURR_SHIFT 0 (mask 0x7f, 50 mA units).
        Pdo::Pps { .. } => (((rdo >> 9) & 0x7ff) * 20, (rdo & 0x7f) * 50),
        other => return Err(ContractError::VoltageNotDetermined(other)),
    };
    Ok(Contract {
        object_position,
        voltage_mv,
        current_ma,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PORT1: Connector = Connector(2);

    // Captured on the test laptop with a USB4 monitor charging it
    // (`docs/hardware-findings.md`).
    const CAPTURED_PDOS: &str = "0x000641c20004b12c0002d12c2f81912c";
    const CAPTURED_PDOS_5_TO_7: &str = "0x00000000000000000000000000000000";
    const CAPTURED_STATUS: &str = "0x0000000000000001438709c2402b0000";

    #[test]
    fn encodes_the_pdo_query_that_was_run_by_hand() {
        let first = Command::SourcePdos {
            connector: PORT1,
            owner: PdoOwner::Partner,
            page: PdoPage::First,
        };
        assert_eq!(first.encode(), 0x7_0082_0010);
        let second = Command::SourcePdos {
            connector: PORT1,
            owner: PdoOwner::Partner,
            page: PdoPage::Second,
        };
        assert_eq!(second.encode(), 0x6_0482_0010);
    }

    #[test]
    fn local_pdo_query_clears_the_partner_bit() {
        let cmd = Command::SourcePdos {
            connector: PORT1,
            owner: PdoOwner::Local,
            page: PdoPage::First,
        };
        assert_eq!(cmd.encode(), 0x7_0002_0010);
    }

    #[test]
    fn second_page_only_after_a_full_first_page() {
        assert_eq!(PdoPage::First.next(4), Some(PdoPage::Second));
        assert_eq!(PdoPage::First.next(3), None);
        assert_eq!(PdoPage::Second.next(3), None);
    }

    #[test]
    fn encodes_connector_status() {
        assert_eq!(
            Command::ConnectorStatus { connector: PORT1 }.encode(),
            0x2_0012
        );
    }

    #[test]
    fn connector_zero_is_not_a_connector() {
        assert_eq!(Connector::new(0), None);
    }

    #[test]
    fn decodes_captured_pdos() {
        let pdos: Vec<Pdo> = Response::parse(CAPTURED_PDOS)
            .unwrap()
            .pdos()
            .into_iter()
            .map(Pdo::decode)
            .collect();
        let fixed = |v, a| Pdo::Fixed {
            voltage_mv: v,
            max_current_ma: a,
        };
        assert_eq!(
            pdos,
            vec![
                fixed(5000, 3000),
                fixed(9000, 3000),
                fixed(15000, 3000),
                fixed(20000, 4500)
            ]
        );
    }

    #[test]
    fn trailing_zero_words_are_absent_pdos() {
        let r = Response::parse("0x000000000000000000000000000641c2\n").unwrap();
        assert_eq!(r.pdos(), vec![0x000641c2]);
    }

    #[test]
    fn rejects_error_text() {
        assert!(Response::parse("Operation not supported").is_err());
    }

    #[test]
    fn connector_status_reads_rdo_and_mode() {
        let first_word: u32 = (3 << 16) | (1 << 19); // PD mode, connected
        let rdo: u32 = 0x4007_09c2;
        let low = (u64::from(rdo) << 32) | u64::from(first_word);
        let r = Response::parse(&format!("0x{:016x}{low:016x}", 0)).unwrap();
        assert_eq!(
            r.connector_status(),
            ConnectorStatus::Connected {
                role: PowerRole::Sink,
                supply: Supply::PowerDelivery { rdo: 0x4007_09c2 },
            }
        );
    }

    #[test]
    fn connector_status_without_pd_and_as_source() {
        let first_word: u32 = (5 << 16) | (1 << 19) | (1 << 20); // Type-C 3 A, connected, source
        let r = Response::parse(&format!("0x{:016x}{:016x}", 0, first_word)).unwrap();
        assert_eq!(
            r.connector_status(),
            ConnectorStatus::Connected {
                role: PowerRole::Source,
                supply: Supply::NoPowerDelivery(NonPdMode::TypeC3_0A),
            }
        );
    }

    #[test]
    fn unconnected_status_ignores_the_other_fields() {
        let first_word: u32 = 3 << 16; // PD mode bits set, but not connected
        let r = Response::parse(&format!("0x{:016x}{:016x}", 0, first_word)).unwrap();
        assert_eq!(r.connector_status(), ConnectorStatus::Disconnected);
    }

    #[test]
    fn fixed_contract_uses_pdo_voltage_and_rdo_current() {
        let pdos = Response::parse(CAPTURED_PDOS).unwrap().pdos();
        // Object position 4, operating current 450 × 10 mA.
        let rdo = (4 << 28) | (450 << 10) | 450;
        let c = contract(&pdos, rdo).unwrap();
        assert_eq!(
            c,
            Contract {
                object_position: 4,
                voltage_mv: 20000,
                current_ma: 4500
            }
        );
        assert_eq!(c.power_mw(), 90_000);
    }

    #[test]
    fn captured_status_and_pdos_give_a_90_watt_contract() {
        let status = Response::parse(CAPTURED_STATUS).unwrap().connector_status();
        let ConnectorStatus::Connected {
            role: PowerRole::Sink,
            supply: Supply::PowerDelivery { rdo },
        } = status
        else {
            panic!("expected a PD sink, got {status:?}");
        };
        let pdos = Response::parse(CAPTURED_PDOS).unwrap().pdos();
        let c = contract(&pdos, rdo).unwrap();
        assert_eq!(
            c,
            Contract {
                object_position: 4,
                voltage_mv: 20000,
                current_ma: 4500
            }
        );
        assert_eq!(c.power_mw(), 90_000);
    }

    #[test]
    fn captured_empty_pdo_page_has_no_pdos() {
        assert!(
            Response::parse(CAPTURED_PDOS_5_TO_7)
                .unwrap()
                .pdos()
                .is_empty()
        );
    }

    #[test]
    fn pps_contract_uses_rdo_voltage() {
        // PPS APDO 3.3–21 V, 3 A: type 3, subtype 0.
        let pps = (3 << 30) | (210 << 17) | (33 << 8) | 60;
        // Object position 1, 9.00 V (450 × 20 mV), 2.00 A (40 × 50 mA).
        let rdo = (1 << 28) | (450 << 9) | 40;
        assert_eq!(
            contract(&[pps], rdo).unwrap(),
            Contract {
                object_position: 1,
                voltage_mv: 9000,
                current_ma: 2000
            }
        );
    }

    #[test]
    fn rdo_past_the_pdo_list_is_an_error() {
        assert_eq!(
            contract(&[0x2f81912c], 2 << 28),
            Err(ContractError::NoSuchPdo {
                object_position: 2,
                pdo_count: 1
            })
        );
    }
}

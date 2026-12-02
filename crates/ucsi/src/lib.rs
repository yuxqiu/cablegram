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
    /// `ucsi_resp_show`); the message itself is little-endian. Only that
    /// exact text is taken: 32 lowercase hex digits after `0x`, and the
    /// newline.
    pub fn parse(text: &str) -> Result<Self, ParseError> {
        let err = || ParseError(text.to_string());
        let hex = text
            .strip_suffix('\n')
            .and_then(|text| text.strip_prefix("0x"))
            .ok_or_else(err)?;
        let lower_hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
        if hex.len() != 32 || !hex.bytes().all(lower_hex) {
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

    /// The PDOs in a `GET_PDOS` response for `page`. At most the page's
    /// count is taken: the words past it are whatever the firmware left in
    /// its buffer. The response carries no count of its own, so trailing
    /// zero words are taken as absent: a zero PDO would be a fixed supply of
    /// 0 V, which no source advertises.
    pub fn pdos(&self, page: PdoPage) -> Vec<Pdo> {
        let available = self.0.len() / 4;
        let mut words: Vec<u32> = (0..available.min(page.capacity()))
            .map(|i| self.word(i))
            .collect();
        while words.last() == Some(&0) {
            words.pop();
        }
        words.into_iter().map(Pdo::decode).collect()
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
    /// The most power a fixed supply offers. A source's fixed supplies
    /// carry its full power rating at their voltages; other types are
    /// ranges and return `None`.
    pub fn fixed_power_mw(&self) -> Option<u32> {
        match *self {
            Pdo::Fixed {
                voltage_mv,
                max_current_ma,
            } => Some(power_mw(voltage_mv, max_current_ma)),
            _ => None,
        }
    }

    /// The PDO type's place in a source's list: the type field's value
    /// (pd.h: `PDO_TYPE_FIXED` 0, `BATT` 1, `VAR` 2, `APDO` 3).
    fn type_rank(&self) -> u8 {
        match self {
            Pdo::Fixed { .. } => 0,
            Pdo::Battery { .. } => 1,
            Pdo::Variable { .. } => 2,
            Pdo::Pps { .. } | Pdo::OtherAugmented { .. } => 3,
        }
    }

    fn decode(raw: u32) -> Self {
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Contract {
    voltage_mv: u32,
    current_ma: u32,
}

/// A USB-PD contract with what it came from: the sink's RDO and the
/// source's PDOs. `PdContract::new` is the only way to build one, and it
/// works the contract out with `Contract::negotiated`, so the contract and
/// the PDOs can't disagree. It is stored as the RDO and the PDOs, and read
/// back by working the contract out again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "PdContractParts", into = "PdContractParts")]
pub struct PdContract {
    rdo: u32,
    source_pdos: SourcePdos,
    contract: Contract,
}

/// What a `PdContract` is stored as.
#[derive(Serialize, Deserialize)]
struct PdContractParts {
    rdo: u32,
    source_pdos: SourcePdos,
}

impl PdContract {
    pub fn new(rdo: u32, source_pdos: SourcePdos) -> Result<Self, ContractError> {
        let contract = Contract::negotiated(rdo, &source_pdos)?;
        Ok(PdContract {
            rdo,
            source_pdos,
            contract,
        })
    }

    pub fn contract(&self) -> Contract {
        self.contract
    }

    /// The profiles of whichever side supplies the power.
    pub fn source_pdos(&self) -> &SourcePdos {
        &self.source_pdos
    }
}

impl TryFrom<PdContractParts> for PdContract {
    type Error = ContractError;

    fn try_from(parts: PdContractParts) -> Result<Self, ContractError> {
        PdContract::new(parts.rdo, parts.source_pdos)
    }
}

impl From<PdContract> for PdContractParts {
    fn from(contract: PdContract) -> Self {
        PdContractParts {
            rdo: contract.rdo,
            source_pdos: contract.source_pdos,
        }
    }
}

impl Contract {
    /// The contract the sink's RDO selects from the source's PDOs.
    pub fn negotiated(rdo: u32, source_pdos: &SourcePdos) -> Result<Self, ContractError> {
        let source_pdos = source_pdos.as_slice();
        // Bits 31..28 (USB PD 3.1 and later; pd.h's RDO_OBJ_POS_MASK 0x7 is
        // PD 3.0, where bit 31 is reserved and zero). EPR positions 8-13
        // then exceed the standard-range PDOs `GET_PDOS` returns and fail as
        // `NoSuchPdo`, instead of wrapping onto a standard-range PDO.
        let object_position = ((rdo >> 28) & 0xf) as u8;
        let index = usize::from(object_position)
            .checked_sub(1)
            .filter(|i| *i < source_pdos.len())
            .ok_or(ContractError::NoSuchPdo {
                object_position,
                pdo_count: source_pdos.len(),
            })?;
        let (voltage_mv, current_ma) = match source_pdos[index] {
            // pd.h: RDO_FIXED_OP_CURR_SHIFT 10, 10 mA units.
            Pdo::Fixed { voltage_mv, .. } => (voltage_mv, ((rdo >> 10) & 0x3ff) * 10),
            // pd.h: RDO_PROG_VOLT_SHIFT 9 (mask 0x7ff, 20 mV units),
            // RDO_PROG_CURR_SHIFT 0 (mask 0x7f, 50 mA units).
            Pdo::Pps { .. } => (((rdo >> 9) & 0x7ff) * 20, (rdo & 0x7f) * 50),
            other => return Err(ContractError::VoltageNotDetermined(other)),
        };
        Ok(Self {
            voltage_mv,
            current_ma,
        })
    }

    pub fn power_mw(&self) -> u32 {
        power_mw(self.voltage_mv, self.current_ma)
    }
}

/// mV × mA = µW, in mW.
fn power_mw(voltage_mv: u32, current_ma: u32) -> u32 {
    ((u64::from(voltage_mv) * u64::from(current_ma)) / 1000) as u32
}

/// A rule of USB-PD source capabilities that a PDO list breaks. Every
/// source sends its PDOs in this order, and the kernel rejects lists that
/// don't (`tcpm_caps_err`, drivers/usb/typec/tcpm/tcpm.c, quoting the
/// spec). debugfs doesn't give the response's length, so a word the
/// firmware left in its buffer can look like an extra PDO; these rules turn
/// most such words into an error rather than a wrong wattage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PdoListError {
    /// "The vSafe5V Fixed Supply Object Shall always be the first object."
    NoVSafe5VFirst,
    /// Types go Fixed, Battery, Variable, then augmented. `position` is
    /// 1-based, like an RDO's object position.
    TypeOutOfOrder { position: usize },
    /// Fixed supplies rise in voltage.
    FixedNotRising { position: usize },
    /// Battery and variable supplies don't fall in minimum voltage, and
    /// don't repeat a voltage range.
    RangeNotRising { position: usize },
    /// PPS supplies don't fall in maximum voltage, and don't repeat.
    PpsNotRising { position: usize },
}

impl fmt::Display for PdoListError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (rule, position) = match self {
            PdoListError::NoVSafe5VFirst => {
                return f.write_str("the source's PDOs don't start with 5 V");
            }
            PdoListError::TypeOutOfOrder { position } => ("type order", position),
            PdoListError::FixedNotRising { position } => ("rising fixed voltages", position),
            PdoListError::RangeNotRising { position } => ("rising voltage ranges", position),
            PdoListError::PpsNotRising { position } => ("rising PPS voltages", position),
        };
        write!(f, "the source's PDO {position} breaks USB-PD's {rule}")
    }
}

/// A source's PDOs, in the order every USB-PD source sends them
/// (`PdoListError`). `SourcePdos::new` is the only way to build one, and it
/// checks the order, so a contract and a report only ever see a checked
/// list; reading one from JSON checks it too.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<Pdo>", into = "Vec<Pdo>")]
pub struct SourcePdos(Vec<Pdo>);

impl SourcePdos {
    pub fn new(pdos: Vec<Pdo>) -> Result<Self, PdoListError> {
        check_order(&pdos)?;
        Ok(SourcePdos(pdos))
    }

    pub fn as_slice(&self) -> &[Pdo] {
        &self.0
    }
}

impl TryFrom<Vec<Pdo>> for SourcePdos {
    type Error = PdoListError;

    fn try_from(pdos: Vec<Pdo>) -> Result<Self, PdoListError> {
        SourcePdos::new(pdos)
    }
}

impl From<SourcePdos> for Vec<Pdo> {
    fn from(pdos: SourcePdos) -> Self {
        pdos.0
    }
}

fn check_order(pdos: &[Pdo]) -> Result<(), PdoListError> {
    match pdos.first() {
        Some(Pdo::Fixed {
            voltage_mv: 5_000, ..
        }) => {}
        _ => return Err(PdoListError::NoVSafe5VFirst),
    }
    for (i, pair) in pdos.windows(2).enumerate() {
        let position = i + 2;
        let (previous, current) = (&pair[0], &pair[1]);
        if current.type_rank() < previous.type_rank() {
            return Err(PdoListError::TypeOutOfOrder { position });
        }
        match (previous, current) {
            (Pdo::Fixed { voltage_mv: a, .. }, Pdo::Fixed { voltage_mv: b, .. }) if b <= a => {
                return Err(PdoListError::FixedNotRising { position });
            }
            (
                Pdo::Battery {
                    min_voltage_mv: min_a,
                    max_voltage_mv: max_a,
                    ..
                }
                | Pdo::Variable {
                    min_voltage_mv: min_a,
                    max_voltage_mv: max_a,
                    ..
                },
                Pdo::Battery {
                    min_voltage_mv: min_b,
                    max_voltage_mv: max_b,
                    ..
                }
                | Pdo::Variable {
                    min_voltage_mv: min_b,
                    max_voltage_mv: max_b,
                    ..
                },
            ) if current.type_rank() == previous.type_rank()
                && (min_b < min_a || (min_b == min_a && max_b == max_a)) =>
            {
                return Err(PdoListError::RangeNotRising { position });
            }
            (
                Pdo::Pps {
                    min_voltage_mv: min_a,
                    max_voltage_mv: max_a,
                    max_current_ma: current_a,
                },
                Pdo::Pps {
                    min_voltage_mv: min_b,
                    max_voltage_mv: max_b,
                    max_current_ma: current_b,
                },
            ) if max_b < max_a || (min_b == min_a && max_b == max_a && current_b == current_a) => {
                return Err(PdoListError::PpsNotRising { position });
            }
            _ => {}
        }
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    const PORT1: Connector = Connector(2);

    // Captured on the test laptop with a USB4 monitor charging it
    // (`docs/hardware-findings.md`).
    const CAPTURED_PDOS: &str = "0x000641c20004b12c0002d12c2f81912c\n";
    const CAPTURED_PDOS_5_TO_7: &str = "0x00000000000000000000000000000000\n";
    const CAPTURED_STATUS: &str = "0x0000000000000001438709c2402b0000\n";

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
        let pdos: Vec<Pdo> = Response::parse(CAPTURED_PDOS).unwrap().pdos(PdoPage::First);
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
    fn second_page_keeps_only_the_three_pdos_it_asked_for() {
        // A fourth word left in the firmware's buffer is not a PDO.
        let r = Response::parse("0x2f81912c0004b12c0002d12c0001912c\n").unwrap();
        let expected: Vec<Pdo> = [0x0001912c, 0x0002d12c, 0x0004b12c]
            .into_iter()
            .map(Pdo::decode)
            .collect();
        assert_eq!(r.pdos(PdoPage::Second), expected);
        assert_eq!(r.pdos(PdoPage::First).len(), 4);
    }

    #[test]
    fn captured_pdos_follow_the_source_order() {
        let pdos = Response::parse(CAPTURED_PDOS).unwrap().pdos(PdoPage::First);
        assert!(SourcePdos::new(pdos).is_ok());
    }

    #[test]
    fn pdo_lists_that_break_the_source_order_are_errors() {
        let fixed = |voltage_mv| Pdo::Fixed {
            voltage_mv,
            max_current_ma: 3_000,
        };
        let pps = |max_voltage_mv| Pdo::Pps {
            min_voltage_mv: 3_300,
            max_voltage_mv,
            max_current_ma: 3_000,
        };
        assert_eq!(
            SourcePdos::new(vec![]).map(drop),
            Err(PdoListError::NoVSafe5VFirst)
        );
        assert_eq!(
            SourcePdos::new(vec![fixed(9_000)]).map(drop),
            Err(PdoListError::NoVSafe5VFirst)
        );
        // A leftover word after 20 V decoding as a lower fixed supply.
        assert_eq!(
            SourcePdos::new(vec![fixed(5_000), fixed(20_000), fixed(9_000)]).map(drop),
            Err(PdoListError::FixedNotRising { position: 3 })
        );
        assert_eq!(
            SourcePdos::new(vec![fixed(5_000), pps(11_000), fixed(20_000)]).map(drop),
            Err(PdoListError::TypeOutOfOrder { position: 3 })
        );
        assert_eq!(
            SourcePdos::new(vec![fixed(5_000), pps(21_000), pps(11_000)]).map(drop),
            Err(PdoListError::PpsNotRising { position: 3 })
        );
        assert_eq!(
            SourcePdos::new(vec![fixed(5_000), fixed(20_000), pps(11_000), pps(21_000)]).map(drop),
            Ok(())
        );
    }

    #[test]
    fn trailing_zero_words_are_absent_pdos() {
        let r = Response::parse("0x000000000000000000000000000641c2\n").unwrap();
        assert_eq!(r.pdos(PdoPage::First), vec![Pdo::decode(0x000641c2)]);
    }

    #[test]
    fn rejects_error_text() {
        assert!(Response::parse("Operation not supported").is_err());
    }

    #[test]
    fn takes_only_the_exact_text_the_kernel_prints() {
        let good = "0x000641c20004b12c0002d12c2f81912c\n";
        assert!(Response::parse(good).is_ok());
        for junk in [
            "0x000641c20004b12c0002d12c2f81912c",
            " 0x000641c20004b12c0002d12c2f81912c\n",
            "0x000641C20004B12C0002D12C2F81912C\n",
            "0x+00641c20004b12c0002d12c2f81912c\n",
            "0x000641c20004b12c0002d12c2f81912\n",
        ] {
            assert!(Response::parse(junk).is_err(), "{junk:?}");
        }
    }

    #[test]
    fn connector_status_reads_rdo_and_mode() {
        let first_word: u32 = (3 << 16) | (1 << 19); // PD mode, connected
        let rdo: u32 = 0x4007_09c2;
        let low = (u64::from(rdo) << 32) | u64::from(first_word);
        let r = Response::parse(&format!("0x{:016x}{low:016x}\n", 0)).unwrap();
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
        let r = Response::parse(&format!("0x{:016x}{:016x}\n", 0, first_word)).unwrap();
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
        let r = Response::parse(&format!("0x{:016x}{:016x}\n", 0, first_word)).unwrap();
        assert_eq!(r.connector_status(), ConnectorStatus::Disconnected);
    }

    #[test]
    fn fixed_contract_uses_pdo_voltage_and_rdo_current() {
        let pdos = Response::parse(CAPTURED_PDOS).unwrap().pdos(PdoPage::First);
        // Object position 4, operating current 450 × 10 mA.
        let rdo = (4 << 28) | (450 << 10) | 450;
        let c = Contract::negotiated(rdo, &SourcePdos::new(pdos).unwrap()).unwrap();
        assert_eq!(
            c,
            Contract {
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
        let pdos = Response::parse(CAPTURED_PDOS).unwrap().pdos(PdoPage::First);
        let c = Contract::negotiated(rdo, &SourcePdos::new(pdos).unwrap()).unwrap();
        assert_eq!(
            c,
            Contract {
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
                .pdos(PdoPage::Second)
                .is_empty()
        );
    }

    #[test]
    fn pps_contract_uses_rdo_voltage() {
        // PPS APDO 3.3–21 V, 3 A: type 3, subtype 0.
        let pps = (3 << 30) | (210 << 17) | (33 << 8) | 60;
        // Object position 2, 9.00 V (450 × 20 mV), 2.00 A (40 × 50 mA).
        let rdo = (2 << 28) | (450 << 9) | 40;
        let pdos = SourcePdos::new(vec![Pdo::decode(0x0001912c), Pdo::decode(pps)]).unwrap();
        assert_eq!(
            Contract::negotiated(rdo, &pdos).unwrap(),
            Contract {
                voltage_mv: 9000,
                current_ma: 2000
            }
        );
    }

    #[test]
    fn epr_contract_is_an_error_not_a_standard_range_pdo() {
        // A 36 V EPR contract selects object position 9; three bits would
        // read it as 1, the 5 V PDO.
        let pdos = SourcePdos::new(
            [0x0001912c, 0x0002d12c, 0x0004b12c, 0x000641c2]
                .map(Pdo::decode)
                .to_vec(),
        )
        .unwrap();
        assert_eq!(
            Contract::negotiated(9 << 28 | 500 << 10, &pdos),
            Err(ContractError::NoSuchPdo {
                object_position: 9,
                pdo_count: 4
            })
        );
    }

    #[test]
    fn rdo_past_the_pdo_list_is_an_error() {
        assert_eq!(
            Contract::negotiated(
                2 << 28,
                &SourcePdos::new(vec![Pdo::decode(0x2f81912c)]).unwrap()
            ),
            Err(ContractError::NoSuchPdo {
                object_position: 2,
                pdo_count: 1
            })
        );
    }
}

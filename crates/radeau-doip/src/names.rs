//! ISO names for every code the tester reports (DG-003, DG-004, DG-012, DG-013).
//!
//! Values from ISO 13400-2:2019 (DoIP) and ISO 14229-1:2020 (UDS).

/// Routing activation response codes (ISO 13400-2 table "Routing activation response code values").
pub fn routing_code_name(code: u8) -> &'static str {
    match code {
        0x00 => "deniedUnknownSourceAddress",
        0x01 => "deniedAllSocketsRegisteredAndActive",
        0x02 => "deniedSourceAddressDiffers",
        0x03 => "deniedSourceAddressAlreadyActive",
        0x04 => "deniedMissingAuthentication",
        0x05 => "deniedRejectedConfirmation",
        0x06 => "deniedUnsupportedActivationType",
        0x07 => "deniedTlsRequired",
        0x10 => "routingSuccessfullyActivated",
        0x11 => "confirmationRequired",
        0xE0..=0xFE => "vehicleManufacturerSpecific",
        _ => "reserved",
    }
}

/// 0x01 and 0x03 mean the entity still holds a socket for us: retried (DG-003).
pub fn routing_code_retryable(code: u8) -> bool {
    matches!(code, 0x01 | 0x03)
}

/// Generic DoIP header negative acknowledge codes.
pub fn header_nack_name(code: u8) -> &'static str {
    match code {
        0x00 => "incorrectPatternFormat",
        0x01 => "unknownPayloadType",
        0x02 => "messageTooLarge",
        0x03 => "outOfMemory",
        0x04 => "invalidPayloadLength",
        _ => "reserved",
    }
}

/// Header NACK codes after which the sender closes the socket (DG-004).
pub fn header_nack_closes(code: u8) -> bool {
    matches!(code, 0x00 | 0x04)
}

/// Diagnostic message negative acknowledge codes (0x8003).
pub fn diag_nack_name(code: u8) -> &'static str {
    match code {
        0x02 => "invalidSourceAddress",
        0x03 => "unknownTargetAddress",
        0x04 => "diagnosticMessageTooLarge",
        0x05 => "outOfMemory",
        0x06 => "targetUnreachable",
        0x07 => "unknownNetwork",
        0x08 => "transportProtocolError",
        _ => "reserved",
    }
}

/// UDS negative response codes (ISO 14229-1:2020 Annex A.1); the table
/// lives with the dissector (`radeau_proto::doip::uds_nrc_name`).
pub fn nrc_name(nrc: u8) -> &'static str {
    radeau_proto::doip::uds_nrc_name(nrc).unwrap_or("reserved")
}

/// Services whose second byte is a sub-function, so bit 7 of that byte is the
/// suppressPosRspMsgIndicationBit (DG-015). ReadDTCInformation (0x19) has a
/// sub-function but does not support the bit, and the services without a
/// sub-function (0x22, 0x2E, 0x34, …) carry data there: neither is treated
/// as suppressed whatever bit 7 holds.
pub fn sid_has_suppress_bit(sid: u8) -> bool {
    matches!(
        sid,
        0x10 | 0x11 | 0x27 | 0x28 | 0x29 | 0x2C | 0x31 | 0x3E | 0x83 | 0x85 | 0x86 | 0x87
    )
}

/// True when this request asks the server to suppress its positive response.
pub fn suppresses_positive_response(request: &[u8]) -> bool {
    request.len() >= 2 && sid_has_suppress_bit(request[0]) && request[1] & 0x80 != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    // DG-015
    fn dg_015_suppress_bit_only_for_sub_function_services() {
        assert!(suppresses_positive_response(&[0x3E, 0x80]));
        assert!(!suppresses_positive_response(&[0x3E, 0x00]));
        assert!(suppresses_positive_response(&[0x31, 0x81, 0x02, 0x03]));
        // 0x22 F1 90: 0xF1 has bit 7 set, but ReadDataByIdentifier has no sub-function.
        assert!(!suppresses_positive_response(&[0x22, 0xF1, 0x90]));
        assert!(!suppresses_positive_response(&[0x19, 0x82, 0xFF]));
        assert!(!suppresses_positive_response(&[0x3E]));
    }

    #[test]
    // DG-003
    fn dg_003_retryable_routing_codes() {
        assert!(routing_code_retryable(0x01));
        assert!(routing_code_retryable(0x03));
        for code in [0x00, 0x02, 0x04, 0x05, 0x06, 0x07, 0x10, 0x11] {
            assert!(!routing_code_retryable(code));
        }
        assert_eq!(routing_code_name(0x07), "deniedTlsRequired");
    }

    #[test]
    // DG-013
    fn dg_013_nrc_names() {
        assert_eq!(nrc_name(0x78), "requestCorrectlyReceivedResponsePending");
        assert_eq!(nrc_name(0x31), "requestOutOfRange");
        assert_eq!(nrc_name(0xF3), "vehicleManufacturerSpecific");
    }
}

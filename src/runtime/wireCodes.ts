/**
 * Wire-level code tables — the byte-for-byte mirror of
 * `crates/radeau-engine/src/codes.rs` (SRS_protocols.md §2b). `wireCodes.test.ts` reads
 * the Rust file and pins both sides; keep every constant on one line in the
 * form `export const NAME = N;` with the same names as the Rust side.
 */

// Protocol class (`p` column).
export const PROTO_SOMEIP = 0;
export const PROTO_SD = 1;
export const PROTO_GPTP = 2;
export const PROTO_ARP = 3;
export const PROTO_UDP = 4;
export const PROTO_TCP = 5;
export const PROTO_ICMP = 6;
export const PROTO_IPV6 = 7;
export const PROTO_IPV4_OTHER = 8;
export const PROTO_OTHER = 9;
export const PROTO_DOIP = 10;
export const PROTO_MALFORMED = 11;
export const PROTO_ICMPV6 = 12;
export const PROTO_IGMP = 13;
export const PROTO_DHCP = 14;
export const PROTO_DNS = 15;
export const PROTO_NTP = 16;
export const PROTO_SSDP = 17;
export const PROTO_PTP = 18;
export const PROTO_LLDP = 19;
export const PROTO_AVTP = 20;
export const PROTO_MACSEC = 21;
export const PROTO_EAPOL = 22;
export const PROTO_HTTP = 23;
export const PROTO_TLS = 24;
export const PROTO_SSH = 25;
export const PROTO_SCTP = 26;
export const PROTO_TFTP = 27;
export const PROTO_SNMP = 28;
/** CN-010: classical CAN and CAN FD rows (`ty` says which). */
export const PROTO_CAN = 29;
export const PROTO_LIN = 30;
export const PROTO_CLASS_COUNT = 31;

// `ty` when `p === PROTO_CAN`: the kind, plus the FD flags.
export const CAN_TY_DATA = 0;
export const CAN_TY_REMOTE = 1;
export const CAN_TY_ERROR = 2;
export const CAN_TY_KIND_MASK = 15;
export const CAN_TY_FLAG_FD = 16;
export const CAN_TY_FLAG_BRS = 32;
export const CAN_TY_FLAG_ESI = 64;
/** Bit of `sv` set for a 29-bit identifier (`sv << 16 | m`). */
export const CAN_SV_EXTENDED = 32768;

export const DHCP_TY_V6_OFFSET = 100;

export const DNS_TY_QUERY = 0;
export const DNS_TY_RESPONSE = 1;
export const DNS_TY_MDNS_QUERY = 2;
export const DNS_TY_MDNS_RESPONSE = 3;
export const DNS_TY_LLMNR_QUERY = 4;
export const DNS_TY_LLMNR_RESPONSE = 5;

export const SSDP_TY_MSEARCH = 0;
export const SSDP_TY_NOTIFY = 1;
export const SSDP_TY_RESPONSE = 2;

export const HTTP_TY_REQUEST = 0;
export const HTTP_TY_RESPONSE = 1;

export const SSH_TY_BANNER = 0;
export const SSH_TY_PACKET = 1;

// Direction (`d` column).
export const DIR_TX = 0;
export const DIR_RX = 1;
export const DIR_UNKNOWN = 2;

// SOME/IP message types (`ty` when `p === PROTO_SOMEIP`).
export const SOMEIP_TY_NOTIFICATION = 0;
export const SOMEIP_TY_REQUEST = 1;
export const SOMEIP_TY_REQUEST_NO_RETURN = 2;
export const SOMEIP_TY_RESPONSE = 3;
export const SOMEIP_TY_ERROR = 4;
export const SOMEIP_TY_OTHER = 255;
// Flags over a known type (SP-033 TP segment + More, SP-020 type/method-id
// mismatch, SP-034 over TCP); the type is `ty & SOMEIP_TY_BASE_MASK`.
export const SOMEIP_TY_BASE_MASK = 15;
export const SOMEIP_TY_FLAG_MORE = 16;
export const SOMEIP_TY_FLAG_TP = 32;
export const SOMEIP_TY_FLAG_MISMATCH = 64;
export const SOMEIP_TY_FLAG_TCP = 128;

// SOME/IP-SD message types (`ty` when `p === PROTO_SD`).
export const SD_TY_OFFER = 0;
export const SD_TY_FIND = 1;
export const SD_TY_STOP_OFFER = 2;
export const SD_TY_SUBSCRIBE = 3;
export const SD_TY_STOP_SUBSCRIBE = 4;
export const SD_TY_SUBSCRIBE_ACK = 5;
export const SD_TY_SUBSCRIBE_NACK = 6;
export const SD_TY_EMPTY = 7;
export const SD_TY_OTHER = 255;

// gPTP message types (`ty` when `p === PROTO_GPTP`).
export const GPTP_TY_SYNC = 0;
export const GPTP_TY_FOLLOW_UP = 1;
export const GPTP_TY_PDELAY_REQ = 2;
export const GPTP_TY_PDELAY_RESP = 3;
export const GPTP_TY_PDELAY_RESP_FOLLOW_UP = 4;
export const GPTP_TY_ANNOUNCE = 5;
export const GPTP_TY_SIGNALING = 6;
export const GPTP_TY_OTHER = 255;

// DoIP payload types (`ty` when `p === PROTO_DOIP`).
export const DOIP_TY_HEADER_NACK = 0;
export const DOIP_TY_VEHICLE_ID_REQ = 1;
export const DOIP_TY_VEHICLE_ID_REQ_EID = 2;
export const DOIP_TY_VEHICLE_ID_REQ_VIN = 3;
export const DOIP_TY_VEHICLE_ANNOUNCE = 4;
export const DOIP_TY_ROUTING_ACT_REQ = 5;
export const DOIP_TY_ROUTING_ACT_RES = 6;
export const DOIP_TY_ALIVE_REQ = 7;
export const DOIP_TY_ALIVE_RES = 8;
export const DOIP_TY_ENTITY_STATUS_REQ = 9;
export const DOIP_TY_ENTITY_STATUS_RES = 10;
export const DOIP_TY_POWER_MODE_REQ = 11;
export const DOIP_TY_POWER_MODE_RES = 12;
export const DOIP_TY_DIAG = 13;
export const DOIP_TY_DIAG_ACK = 14;
export const DOIP_TY_DIAG_NACK = 15;
export const DOIP_TY_OTHER = 255;

// ARP operations (`ty` when `p === PROTO_ARP`).
export const ARP_TY_REQUEST = 0;
export const ARP_TY_REPLY = 1;
export const ARP_TY_OTHER = 255;

// `s` column sentinel: the session endpoint table is full.
export const ENDPOINT_OVERFLOW = 255;
export const ENDPOINT_MAX_INDEX = 254;

/** Protocol column tokens (SRS_visual_ui.md §5.2), indexed by PROTO_*. */
export const PROTO_LABELS: readonly string[] = [
  "SOME/IP",
  "SD",
  "gPTP",
  "ARP",
  "UDP",
  "TCP",
  "ICMP",
  "IPv6",
  "IPv4",
  "Other",
  "DoIP",
  "Malformed",
  "ICMPv6",
  "IGMP",
  "DHCP",
  "DNS",
  "NTP",
  "SSDP",
  "PTP",
  "LLDP",
  "AVTP",
  "MACsec",
  "EAPOL",
  "HTTP",
  "TLS",
  "SSH",
  "SCTP",
  "TFTP",
  "SNMP",
  "CAN",
  "LIN",
];

/** The Protocol column of a row: CAN FD rows share CAN's class. */
export function rowProtocol(p: number, ty: number): string {
  return p === PROTO_CAN && (ty & CAN_TY_FLAG_FD) !== 0 ? "CAN FD" : protoLabel(p);
}

export function protoLabel(p: number): string {
  return PROTO_LABELS[p] ?? `Unknown (${p})`;
}

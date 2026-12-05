//! Reduced capture forwarding (CP-031): rules that drop chosen streams or cut
//! chosen bulk streams to their headers before the relay sends them, so a
//! busy network can be followed over a slower link. A cut packet keeps its
//! length on the wire, so RadEAU still shows true sizes and data rates.
//!
//! One rule per line, action first, then match terms that must all hold:
//!
//! ```text
//! drop    udp dport 50000          # leave this stream out entirely
//! headers avtp                     # keep Ethernet/VLAN + AVTP header
//! headers udp greater 1000         # keep L2..L4 + SOME/IP header of big UDP frames
//! keep 128 host 10.0.0.7           # keep the first 128 bytes
//! ```
//!
//! Terms: `udp`, `tcp`, `proto N`, `avtp`, `ether N` (EtherType, `0x22f0` or
//! decimal), `vlan N`, `host A`, `src A`, `dst A` (address or prefix such as
//! `10.0.0.0/24`, IPv4 or IPv6), `port N`, `sport N`, `dport N`, `greater N`
//! (length on the wire at least N). The first rule that matches decides;
//! packets no rule matches are forwarded whole. `#` starts a comment.

use std::net::IpAddr;

/// What a matching rule does with the packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Not sent at all; counted.
    Drop,
    /// Cut after the last header the relay understands (see [`headers_len`]).
    Headers,
    /// Cut to this many bytes.
    Keep(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Net {
    addr: IpAddr,
    prefix: u8,
}

impl Net {
    fn parse(text: &str) -> Result<Self, String> {
        let (addr, prefix) = match text.split_once('/') {
            Some((a, p)) => (a, Some(p)),
            None => (text, None),
        };
        let addr: IpAddr = addr
            .parse()
            .map_err(|_| format!("'{text}' is not an IP address or prefix"))?;
        let max = if addr.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix {
            Some(p) => p
                .parse::<u8>()
                .ok()
                .filter(|p| *p <= max)
                .ok_or_else(|| format!("'{text}': prefix length must be 0..{max}"))?,
            None => max,
        };
        Ok(Self { addr, prefix })
    }

    fn contains(&self, ip: IpAddr) -> bool {
        match (self.addr, ip) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => {
                let mask = u32::MAX
                    .checked_shl(32 - u32::from(self.prefix))
                    .unwrap_or(0);
                u32::from(net) & mask == u32::from(ip) & mask
            }
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                let mask = u128::MAX
                    .checked_shl(128 - u32::from(self.prefix))
                    .unwrap_or(0);
                u128::from(net) & mask == u128::from(ip) & mask
            }
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Term {
    Proto(u8),
    Ether(u16),
    Vlan(u16),
    Host(Net),
    Src(Net),
    Dst(Net),
    Port(u16),
    Sport(u16),
    Dport(u16),
    Greater(u32),
}

/// One parsed rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub text: String,
    pub action: Action,
    terms: Vec<Term>,
}

fn number<T: TryFrom<u64>>(word: Option<&str>, what: &str) -> Result<T, String> {
    let word = word.ok_or_else(|| format!("'{what}' needs a number"))?;
    let value = if let Some(hex) = word.strip_prefix("0x").or_else(|| word.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16)
    } else {
        word.parse::<u64>()
    }
    .map_err(|_| format!("'{what} {word}': not a number"))?;
    T::try_from(value).map_err(|_| format!("'{what} {word}': out of range"))
}

impl Rule {
    pub fn parse(line: &str) -> Result<Self, String> {
        let text = line.split('#').next().unwrap_or_default().trim();
        let mut words = text.split_whitespace();
        let action = match words.next() {
            Some("drop") => Action::Drop,
            Some("headers") => Action::Headers,
            Some("keep") => {
                let n: u32 = number(words.next(), "keep")?;
                if n == 0 {
                    return Err("'keep 0' would send nothing: use 'drop'".into());
                }
                Action::Keep(n)
            }
            Some(other) => {
                return Err(format!(
                    "'{other}': a rule starts with drop, headers or keep N"
                ))
            }
            None => return Err("empty rule".into()),
        };
        let mut terms = Vec::new();
        while let Some(word) = words.next() {
            let net = |w: Option<&str>| {
                Net::parse(w.ok_or_else(|| format!("'{word}' needs an address"))?)
            };
            terms.push(match word {
                "udp" => Term::Proto(17),
                "tcp" => Term::Proto(6),
                "proto" => Term::Proto(number(words.next(), word)?),
                "avtp" => Term::Ether(0x22f0),
                "ether" => Term::Ether(number(words.next(), word)?),
                "vlan" => {
                    let id: u16 = number(words.next(), word)?;
                    if id > 4095 {
                        return Err(format!("'vlan {id}': VLAN ids are 0..4095"));
                    }
                    Term::Vlan(id)
                }
                "host" => Term::Host(net(words.next())?),
                "src" => Term::Src(net(words.next())?),
                "dst" => Term::Dst(net(words.next())?),
                "port" => Term::Port(number(words.next(), word)?),
                "sport" => Term::Sport(number(words.next(), word)?),
                "dport" => Term::Dport(number(words.next(), word)?),
                "greater" => Term::Greater(number(words.next(), word)?),
                other => {
                    return Err(format!(
                        "unknown term '{other}' (udp, tcp, proto, avtp, ether, vlan, host, src, dst, port, sport, dport, greater)"
                    ))
                }
            });
        }
        if terms.is_empty() {
            return Err(format!(
                "'{text}' matches every packet: add at least one term"
            ));
        }
        Ok(Self {
            text: text.to_string(),
            action,
            terms,
        })
    }

    fn matches(&self, p: &Parsed, orig_len: u32) -> bool {
        self.terms.iter().all(|t| match *t {
            Term::Proto(n) => p.proto == Some(n),
            Term::Ether(e) => p.ether_type == e,
            Term::Vlan(v) => p.vlans[..p.vlan_count].contains(&v),
            Term::Host(net) => {
                p.src.is_some_and(|a| net.contains(a)) || p.dst.is_some_and(|a| net.contains(a))
            }
            Term::Src(net) => p.src.is_some_and(|a| net.contains(a)),
            Term::Dst(net) => p.dst.is_some_and(|a| net.contains(a)),
            Term::Port(n) => p.sport == Some(n) || p.dport == Some(n),
            Term::Sport(n) => p.sport == Some(n),
            Term::Dport(n) => p.dport == Some(n),
            Term::Greater(n) => orig_len >= n,
        })
    }
}

/// Parses every non-empty, non-comment line; errors name the line.
pub fn parse_rules<S: AsRef<str>>(lines: &[S]) -> Result<Vec<Rule>, String> {
    let mut rules = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let line = line.as_ref();
        if line.split('#').next().unwrap_or_default().trim().is_empty() {
            continue;
        }
        rules.push(Rule::parse(line).map_err(|e| format!("rule {}: {e}", i + 1))?);
    }
    Ok(rules)
}

/// What the relay learned from a frame's headers.
#[derive(Debug, Default, Clone, Copy)]
struct Parsed {
    vlans: [u16; 2],
    vlan_count: usize,
    ether_type: u16,
    src: Option<IpAddr>,
    dst: Option<IpAddr>,
    proto: Option<u8>,
    sport: Option<u16>,
    dport: Option<u16>,
    /// End of the last header understood.
    headers_end: usize,
}

const SOMEIP_HEADER: usize = 16;
const AVTP_HEADER: usize = 24;
const PTP_HEADER: usize = 34;

fn be16(d: &[u8], at: usize) -> Option<u16> {
    d.get(at..at + 2).map(|b| u16::from_be_bytes([b[0], b[1]]))
}

/// A SOME/IP header at `at`: protocol version 1 and a length that covers at
/// least the rest of the header. Cheap, and wrong only in the safe direction
/// (a few extra bytes kept).
fn someip_at(d: &[u8], at: usize, orig_after: usize) -> bool {
    let Some(h) = d.get(at..at + SOMEIP_HEADER) else {
        return false;
    };
    let length = u32::from_be_bytes([h[4], h[5], h[6], h[7]]) as usize;
    h[12] == 1 && length >= 8 && length <= orig_after.saturating_sub(8)
}

fn parse(d: &[u8], orig_len: u32) -> Parsed {
    let mut p = Parsed::default();
    let Some(mut ether_type) = be16(d, 12) else {
        p.headers_end = d.len();
        return p;
    };
    let mut at = 14;
    while matches!(ether_type, 0x8100 | 0x88a8 | 0x9100) {
        let (Some(tci), Some(inner)) = (be16(d, at), be16(d, at + 2)) else {
            break;
        };
        if p.vlan_count < 2 {
            p.vlans[p.vlan_count] = tci & 0x0fff;
            p.vlan_count += 1;
        }
        ether_type = inner;
        at += 4;
    }
    p.ether_type = ether_type;
    p.headers_end = at;
    let orig = orig_len as usize;
    let l4 = match ether_type {
        0x0800 => {
            let Some(ip) = d.get(at..at + 20) else {
                return p;
            };
            let ihl = usize::from(ip[0] & 0x0f) * 4;
            p.src = Some(IpAddr::from([ip[12], ip[13], ip[14], ip[15]]));
            p.dst = Some(IpAddr::from([ip[16], ip[17], ip[18], ip[19]]));
            p.proto = Some(ip[9]);
            p.headers_end = at + ihl.max(20);
            let fragment_offset = u16::from_be_bytes([ip[6], ip[7]]) & 0x1fff;
            (fragment_offset == 0).then_some((ip[9], at + ihl.max(20)))
        }
        0x86dd => {
            let Some(ip) = d.get(at..at + 40) else {
                return p;
            };
            let src: [u8; 16] = ip[8..24].try_into().expect("16 bytes");
            let dst: [u8; 16] = ip[24..40].try_into().expect("16 bytes");
            p.src = Some(IpAddr::from(src));
            p.dst = Some(IpAddr::from(dst));
            let mut next = ip[6];
            let mut off = at + 40;
            let mut first_fragment = true;
            // Hop-by-hop, routing, fragment and destination options.
            for _ in 0..4 {
                match next {
                    0 | 43 | 60 => {
                        let Some(h) = d.get(off..off + 2) else { break };
                        next = h[0];
                        off += (usize::from(h[1]) + 1) * 8;
                    }
                    44 => {
                        let Some(h) = d.get(off..off + 4) else { break };
                        next = h[0];
                        first_fragment = u16::from_be_bytes([h[2], h[3]]) >> 3 == 0;
                        off += 8;
                    }
                    _ => break,
                }
            }
            p.proto = Some(next);
            p.headers_end = off;
            first_fragment.then_some((next, off))
        }
        0x22f0 => {
            p.headers_end = at + AVTP_HEADER;
            None
        }
        0x88f7 => {
            p.headers_end = at + PTP_HEADER;
            None
        }
        _ => None,
    };
    if let Some((proto, off)) = l4 {
        match proto {
            17 => {
                p.sport = be16(d, off);
                p.dport = be16(d, off + 2);
                p.headers_end = off + 8;
                if someip_at(d, off + 8, orig.saturating_sub(off + 8)) {
                    p.headers_end += SOMEIP_HEADER;
                }
            }
            6 => {
                p.sport = be16(d, off);
                p.dport = be16(d, off + 2);
                let data_off = d.get(off + 12).map_or(20, |b| usize::from(b >> 4) * 4);
                p.headers_end = off + data_off.max(20);
                let payload = p.headers_end;
                if someip_at(d, payload, orig.saturating_sub(payload)) {
                    p.headers_end += SOMEIP_HEADER;
                }
            }
            _ => {}
        }
    }
    p
}

/// Bytes [`Action::Headers`] keeps of a frame: Ethernet and VLAN tags, IPv4 or
/// IPv6 (with extension headers), UDP or TCP, plus a SOME/IP header when one
/// follows; for AVTP the 24-byte stream header, for PTP its 34-byte header.
pub fn headers_len(frame: &[u8], orig_len: u32) -> usize {
    parse(frame, orig_len).headers_end.min(frame.len())
}

/// The decision for one packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Send this many bytes (all of them when no rule matched).
    Send {
        len: usize,
        rule: Option<usize>,
    },
    Drop {
        rule: usize,
    },
}

/// Applies the first matching rule to a frame (`orig_len` = length on the wire).
pub fn decide(rules: &[Rule], frame: &[u8], orig_len: u32) -> Verdict {
    if rules.is_empty() {
        return Verdict::Send {
            len: frame.len(),
            rule: None,
        };
    }
    let p = parse(frame, orig_len);
    for (i, rule) in rules.iter().enumerate() {
        if rule.matches(&p, orig_len) {
            return match rule.action {
                Action::Drop => Verdict::Drop { rule: i },
                Action::Headers => Verdict::Send {
                    len: p.headers_end.min(frame.len()),
                    rule: Some(i),
                },
                Action::Keep(n) => Verdict::Send {
                    len: (n as usize).min(frame.len()),
                    rule: Some(i),
                },
            };
        }
    }
    Verdict::Send {
        len: frame.len(),
        rule: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eth(ether_type: u16, vlan: Option<u16>) -> Vec<u8> {
        let mut f = vec![0x02, 0, 0, 0, 0, 2, 0x02, 0, 0, 0, 0, 1];
        if let Some(v) = vlan {
            f.extend_from_slice(&0x8100u16.to_be_bytes());
            f.extend_from_slice(&v.to_be_bytes());
        }
        f.extend_from_slice(&ether_type.to_be_bytes());
        f
    }

    fn udp4(vlan: Option<u16>, src: [u8; 4], dst: [u8; 4], dport: u16, payload: &[u8]) -> Vec<u8> {
        let mut f = eth(0x0800, vlan);
        let total = (20 + 8 + payload.len()) as u16;
        f.extend_from_slice(&[
            0x45,
            0,
            (total >> 8) as u8,
            total as u8,
            0,
            0,
            0x40,
            0,
            64,
            17,
            0,
            0,
        ]);
        f.extend_from_slice(&src);
        f.extend_from_slice(&dst);
        f.extend_from_slice(&40000u16.to_be_bytes());
        f.extend_from_slice(&dport.to_be_bytes());
        f.extend_from_slice(&((8 + payload.len()) as u16).to_be_bytes());
        f.extend_from_slice(&[0, 0]);
        f.extend_from_slice(payload);
        f
    }

    fn someip(payload_len: usize) -> Vec<u8> {
        let mut h = vec![0x12, 0x34, 0x80, 0x01];
        h.extend_from_slice(&((8 + payload_len) as u32).to_be_bytes());
        h.extend_from_slice(&[0, 1, 0, 1, 1, 1, 2, 0]);
        h.extend(std::iter::repeat_n(0xCC, payload_len));
        h
    }

    // CP-031: the rule language, including its errors.
    #[test]
    fn cp031_rules_parse_and_errors_name_the_line() {
        let rules = parse_rules(&[
            "drop udp dport 50000",
            "",
            "# a comment",
            "headers avtp vlan 20",
            "keep 128 host 10.0.0.0/24 greater 1000  # big ones",
            "headers src fd00::/8",
        ])
        .unwrap();
        assert_eq!(rules.len(), 4);
        assert_eq!(rules[0].action, Action::Drop);
        assert_eq!(rules[2].action, Action::Keep(128));
        assert_eq!(rules[2].text, "keep 128 host 10.0.0.0/24 greater 1000");
        for (bad, why) in [
            ("send udp", "starts with drop"),
            ("drop", "matches every packet"),
            ("drop udp dport", "needs a number"),
            ("drop dport 70000", "out of range"),
            ("drop vlan 5000", "0..4095"),
            ("keep 0 udp", "use 'drop'"),
            ("drop host 10.0.0.0/33", "prefix length"),
            ("drop color red", "unknown term"),
        ] {
            let e = parse_rules(&["drop tcp", bad]).unwrap_err();
            assert!(e.starts_with("rule 2: ") && e.contains(why), "{bad}: {e}");
        }
    }

    // CP-031: first match wins; drop, headers and keep cut as specified.
    #[test]
    fn cp031_first_matching_rule_decides() {
        let rules = parse_rules(&[
            "drop udp dport 50000",
            "headers udp greater 1000",
            "keep 20 avtp",
        ])
        .unwrap();
        let video = udp4(Some(10), [10, 0, 0, 1], [10, 0, 0, 2], 50000, &[0; 1400]);
        assert_eq!(
            decide(&rules, &video, video.len() as u32),
            Verdict::Drop { rule: 0 }
        );

        let bulk = udp4(Some(10), [10, 0, 0, 1], [10, 0, 0, 2], 30501, &someip(1200));
        // 14 + 4 VLAN + 20 IPv4 + 8 UDP + 16 SOME/IP
        assert_eq!(
            decide(&rules, &bulk, bulk.len() as u32),
            Verdict::Send {
                len: 62,
                rule: Some(1)
            }
        );
        let small = udp4(None, [10, 0, 0, 1], [10, 0, 0, 2], 30501, &someip(8));
        assert_eq!(
            decide(&rules, &small, small.len() as u32),
            Verdict::Send {
                len: small.len(),
                rule: None
            }
        );
        let mut avtp = eth(0x22f0, None);
        avtp.extend_from_slice(&[0; 800]);
        assert_eq!(
            decide(&rules, &avtp, avtp.len() as u32),
            Verdict::Send {
                len: 20,
                rule: Some(2)
            }
        );
        // An already-cut frame is never "cut" longer than it is.
        assert_eq!(
            decide(&rules, &bulk[..40], 1500),
            Verdict::Send {
                len: 40,
                rule: Some(1)
            }
        );
    }

    // CP-031: header lengths for each understood stack.
    #[test]
    fn cp031_headers_cover_each_understood_stack() {
        // Not SOME/IP: UDP header is the end.
        let plain = udp4(None, [1, 1, 1, 1], [2, 2, 2, 2], 9, &[0xFF; 300]);
        assert_eq!(headers_len(&plain, plain.len() as u32), 42);
        // AVTP: Ethernet + VLAN + 24.
        let mut avtp = eth(0x22f0, Some(3));
        avtp.extend_from_slice(&[0; 400]);
        assert_eq!(headers_len(&avtp, avtp.len() as u32), 18 + 24);
        // IPv6 with a hop-by-hop header, then UDP.
        let mut v6 = eth(0x86dd, None);
        v6.extend_from_slice(&[0x60, 0, 0, 0, 0, 0, 0, 64]);
        v6[14 + 6] = 0; // next header: hop-by-hop
        v6.extend_from_slice(&[0xfd; 16]);
        v6.extend_from_slice(&[0xfd; 16]);
        v6.extend_from_slice(&[17, 0, 0, 0, 0, 0, 0, 0]); // hop-by-hop, 8 bytes, next UDP
        v6.extend_from_slice(&[0x9c, 0x40, 0x75, 0x30, 0, 8, 0, 0]);
        v6.extend_from_slice(&[0xEE; 500]);
        assert_eq!(headers_len(&v6, v6.len() as u32), 14 + 40 + 8 + 8);
        let rules = parse_rules(&["drop src fd00::/8 dport 30000"]).unwrap();
        assert_eq!(
            decide(&rules, &v6, v6.len() as u32),
            Verdict::Drop { rule: 0 }
        );
        // A non-first IPv4 fragment has no UDP header to match or keep.
        let mut frag = udp4(None, [1, 1, 1, 1], [2, 2, 2, 2], 9, &[0; 100]);
        frag[20] = 0x00;
        frag[21] = 0x10;
        assert_eq!(headers_len(&frag, frag.len() as u32), 34);
        assert_eq!(
            decide(
                &parse_rules(&["drop dport 9"]).unwrap(),
                &frag,
                frag.len() as u32
            ),
            Verdict::Send {
                len: frag.len(),
                rule: None
            }
        );
        // Truncated junk never panics.
        for n in 0..plain.len() {
            let _ = headers_len(&plain[..n], 1500);
        }
    }
}

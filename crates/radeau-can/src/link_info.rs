//! CN-043: what the kernel says about a CAN interface, read from the reply to
//! a netlink `RTM_GETLINK`. Read only: nothing here changes an interface.

/// Settings of one interface. A virtual interface has none of them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LinkInfo {
    pub bitrate: Option<u32>,
    /// The data phase of CAN FD.
    pub data_bitrate: Option<u32>,
    pub listen_only: bool,
}

const RTM_NEWLINK: u16 = 16;
const IFLA_LINKINFO: u16 = 18;
const IFLA_INFO_DATA: u16 = 2;
const IFLA_CAN_BITTIMING: u16 = 1;
const IFLA_CAN_CTRLMODE: u16 = 5;
const IFLA_CAN_DATA_BITTIMING: u16 = 9;
const CTRLMODE_LISTENONLY: u32 = 0x02;
/// `nlmsghdr` and `ifinfomsg` before the first attribute.
const HEADERS: usize = 32;

/// The attributes packed in `bytes`: type and value, 4-byte aligned.
fn attributes(mut bytes: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    std::iter::from_fn(move || {
        let &[l0, l1, t0, t1] = bytes.first_chunk::<4>()?;
        let len = usize::from(u16::from_ne_bytes([l0, l1]));
        let value = bytes.get(4..len)?;
        bytes = bytes.get((len + 3) & !3..).unwrap_or_default();
        // The top two bits are flags (nested, network order).
        Some((u16::from_ne_bytes([t0, t1]) & 0x3FFF, value))
    })
}

fn find(bytes: &[u8], kind: u16) -> Option<&[u8]> {
    attributes(bytes).find(|(k, _)| *k == kind).map(|(_, v)| v)
}

fn word(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(*bytes.get(at..)?.first_chunk::<4>()?))
}

/// The settings in a `RTM_NEWLINK` reply; empty when it holds none.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn parse(reply: &[u8]) -> LinkInfo {
    let mut info = LinkInfo::default();
    let kind = reply.get(4..6).map(|b| u16::from_ne_bytes([b[0], b[1]]));
    let len = word(reply, 0).map_or(0, |n| n as usize);
    if kind != Some(RTM_NEWLINK) {
        return info;
    }
    let Some(data) = reply
        .get(HEADERS..len)
        .and_then(|a| find(a, IFLA_LINKINFO))
        .and_then(|a| find(a, IFLA_INFO_DATA))
    else {
        return info;
    };
    let rate = |kind| find(data, kind).and_then(|v| word(v, 0)).filter(|&r| r > 0);
    info.bitrate = rate(IFLA_CAN_BITTIMING);
    info.data_bitrate = rate(IFLA_CAN_DATA_BITTIMING);
    info.listen_only = find(data, IFLA_CAN_CTRLMODE)
        .and_then(|v| word(v, 4))
        .is_some_and(|flags| flags & CTRLMODE_LISTENONLY != 0);
    info
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attr(kind: u16, value: &[u8]) -> Vec<u8> {
        let mut out = (u16::try_from(value.len() + 4).unwrap())
            .to_ne_bytes()
            .to_vec();
        out.extend_from_slice(&kind.to_ne_bytes());
        out.extend_from_slice(value);
        out.resize(out.len().next_multiple_of(4), 0);
        out
    }

    fn reply(attributes: &[u8]) -> Vec<u8> {
        let mut out = vec![0; HEADERS];
        out.extend_from_slice(attributes);
        let len = u32::try_from(out.len()).unwrap();
        out[0..4].copy_from_slice(&len.to_ne_bytes());
        out[4..6].copy_from_slice(&RTM_NEWLINK.to_ne_bytes());
        out
    }

    fn words(values: &[u32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_ne_bytes()).collect()
    }

    #[test]
    fn cn_043_bit_rates_and_listen_only_are_read() {
        let data = [
            attr(
                IFLA_CAN_BITTIMING,
                &words(&[500_000, 875, 0, 0, 0, 0, 0, 0]),
            ),
            attr(IFLA_CAN_CTRLMODE, &words(&[0, CTRLMODE_LISTENONLY])),
            attr(
                IFLA_CAN_DATA_BITTIMING,
                &words(&[2_000_000, 0, 0, 0, 0, 0, 0, 0]),
            ),
        ]
        .concat();
        let linkinfo = [attr(1, b"can\0"), attr(IFLA_INFO_DATA, &data)].concat();
        // The kernel marks nested attributes with the top bit.
        let all = [attr(3, b"can0\0"), attr(IFLA_LINKINFO | 0x8000, &linkinfo)].concat();
        assert_eq!(
            parse(&reply(&all)),
            LinkInfo {
                bitrate: Some(500_000),
                data_bitrate: Some(2_000_000),
                listen_only: true,
            }
        );
    }

    #[test]
    fn cn_043_a_virtual_interface_and_a_cut_reply_have_no_settings() {
        let linkinfo = attr(IFLA_LINKINFO, &attr(1, b"vcan\0"));
        assert_eq!(parse(&reply(&linkinfo)), LinkInfo::default());
        let full = reply(&linkinfo);
        for cut in 0..full.len() {
            assert_eq!(parse(&full[..cut]), LinkInfo::default());
        }
    }
}

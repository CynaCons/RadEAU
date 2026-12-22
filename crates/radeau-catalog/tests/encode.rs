//! CN-040: what `encode_scaled` writes, `decode_scaled` reads back, for every
//! signal of the committed DBC files.
use radeau_catalog::{decode_scaled, encode_scaled, from_dbc_bytes};

const CHASSIS: &[u8] = include_bytes!("../../../fixtures/can/vehicle-chassis.dbc");
const POWERTRAIN: &[u8] = include_bytes!("../../../fixtures/can/vehicle-powertrain-fd.dbc");

#[test]
fn cn_040_every_dbc_signal_reads_back_what_was_written() {
    for bytes in [CHASSIS, POWERTRAIN] {
        let (db, _) = from_dbc_bytes("db", bytes).expect("dbc");
        for message in &db.messages {
            for signal in &message.signals {
                let mut data = vec![0xA5; usize::from(message.length)];
                // The selector values that select this signal, outermost first.
                let mut chain = vec![signal];
                while let Some(mux) = &chain[chain.len() - 1].mux {
                    chain.push(&mux.selector);
                }
                for pair in chain.windows(2).rev() {
                    let value = pair[0].mux.as_ref().expect("muxed").ranges[0].0;
                    let selector = pair[1];
                    let physical = value as f64 * selector.factor + selector.offset;
                    assert!(encode_scaled(selector, physical, &mut data));
                }
                // Three raw steps above the offset fit every width over 2 bits.
                let wide = signal.bits.expect("bit slice").bit_len > 2;
                let physical = if wide { 3.0 } else { 0.0 } * signal.factor + signal.offset;
                assert!(
                    encode_scaled(signal, physical, &mut data),
                    "{}",
                    signal.name
                );
                let back = decode_scaled(signal, &data).expect("selected");
                assert!(
                    (back - physical).abs() <= signal.factor.abs(),
                    "{}.{}: {back} for {physical}",
                    message.name,
                    signal.name
                );
            }
        }
    }
}

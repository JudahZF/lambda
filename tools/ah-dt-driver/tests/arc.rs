//! Dante ARC replies from a capture of Dante Controller and a DT168
//! (29 November 2026), and the routes built from receive subscriptions.

use std::collections::HashMap;

use ah_dt_driver::arc::{
    RX_CHANNELS, RxChannel, list_request, routes, rx_channels, tx_channels, tx_labels,
};

fn hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

#[test]
fn a_list_request_is_as_dante_controller_sent_it() {
    assert_eq!(
        list_request(5, RX_CHANNELS, 1),
        hex("27290010000530000000000100010000")
    );
    assert_eq!(
        list_request(6, ah_dt_driver::arc::TX_LABELS, 1),
        hex("27290010000620100000000100010020")
    );
}

#[test]
fn the_dt_channel_lists_decode() {
    let tx = hex(concat!(
        "272900cc000420000001101000010107008c009c00020107008c009f00030107008c00a2",
        "00040107008c00a500050107008c00a800060107008c00ab00070107008c00ae00080107",
        "008c00b100090107008c00b4000a0107008c00b7000b0107008c00ba000c0107008c00bd",
        "000d0107008c00c0000e0107008c00c3000f0107008c00c600100107008c00c90000bb80",
        "010100180400001800180004303100303200303300303400303500303600303700303800",
        "303900313000313100313200313300313400313500313600"
    ));
    let (all, channels) = tx_channels(&tx).unwrap();
    assert_eq!((all, channels.len()), (16, 16));
    assert_eq!(channels[0], (1, "01".into()));
    assert_eq!(channels[15], (16, "16".into()));

    let labels = hex(concat!(
        "27290192000620100001200d00010001010c00020002011400030003011e00040004012b",
        "0005000501300006000601390007000701430008000801510009000e0160000a000f016e",
        "000b0010017d000c00090188000d000a018d"
    ));
    // The label strings sit at offset 0x10c; pad the gap with zeros.
    let mut labels = labels;
    labels.resize(0x10c, 0);
    labels.extend(b"Kick In\0Snare Top\0Snare Bottom\0Hats\0Rack Tom\0Floor Tom\0");
    labels.extend(b"Overhead Left\0Overhead Right\0Rack Tom Trig\0Floor Tom Trig\0");
    labels.extend(b"Snare Trig\0Bass\0Moog\0");
    let labels = tx_labels(&labels).unwrap();
    assert_eq!(labels.len(), 13);
    assert_eq!(labels[0], (1, "Kick In".into()));
    assert_eq!(labels[8], (14, "Rack Tom Trig".into()));
    assert_eq!(labels[12], (10, "Moog".into()));

    let rx = hex(concat!(
        "272900d900053000000108080001000e00ac0000000000bc000000000000000000020",
        "00e00ac0000000000c400000000000000000003000e00ac0000000000c70000000000",
        "0000000004000e00ac0000000000ca00000000000000000005000e00ac0000000000c",
        "d00000000000000000006000e00ac0000000000d000000000000000000007000e00ac",
        "0000000000d300000000000000000008000e00ac0000000000d60000000000000000",
        "0000bb800101001804000018001800044b69636b20496e003032003033003034003035",
        "00303600303700303800"
    ));
    let (all, channels) = rx_channels(&rx).unwrap();
    assert_eq!((all, channels.len()), (8, 8));
    assert_eq!(
        channels[0],
        RxChannel {
            number: 1,
            name: "Kick In".into(),
            source: None,
        }
    );
}

#[test]
fn routes_follow_subscriptions_by_default_name_or_label() {
    let names = HashMap::from([
        ("01".to_owned(), 1),
        ("Kick In".to_owned(), 1),
        ("02".to_owned(), 2),
    ]);
    let rx = |number, source: Option<(&str, &str)>| RxChannel {
        number,
        name: format!("{number:02}"),
        source: source.map(|(channel, device)| (channel.into(), device.into())),
    };
    let dvs = [
        rx(1, Some(("Kick In", "WB-DT168"))),
        rx(2, Some(("02", "WB-DT168"))),
        rx(3, Some(("02", "Other-Box"))),
        rx(4, None),
    ];
    let found = routes("WB-DT168", &names, [("Judahs-DVS", &dvs[..])]);
    let pairs: Vec<(u16, u16)> = found
        .iter()
        .map(|route| (route.input, route.channel))
        .collect();
    assert_eq!(pairs, [(1, 1), (2, 2)]);
}

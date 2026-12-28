//! Offline interoperability with future D-Bus header extensions. No bus or socket.
#![cfg(target_os = "linux")]

use zbus::{
    message::{Flags, Header, PrimaryHeader, Type},
    zvariant::{serialized::Context, to_bytes, Value, LE},
};

#[test]
fn extension_fields_do_not_discard_known_neighbors() {
    let primary = PrimaryHeader::new(Type::Signal, 0);
    let fields = vec![
        (2u8, Value::from("org.example.Drawing")),
        (64, Value::from(2u32)),
        (65, Value::from("extension")),
        (3, Value::from("Changed")),
    ];
    let data = to_bytes(Context::new_dbus(LE, 0), &(primary, fields)).unwrap();
    let (header, consumed): (Header<'_>, _) = data.deserialize().unwrap();
    assert_eq!(consumed, data.len());
    assert_eq!(header.interface().unwrap().as_str(), "org.example.Drawing");
    assert_eq!(header.member().unwrap().as_str(), "Changed");
}

#[test]
fn extension_flags_preserve_known_flags() {
    let context = Context::new_dbus(LE, 0);
    let flags = Flags::NoReplyExpected | Flags::AllowInteractiveAuth;
    let data = to_bytes(context, &(b'l', 1u8, flags.bits() | 0x80, 1u8, 0u32, 1u32)).unwrap();
    let (primary, consumed): (PrimaryHeader, _) = data.deserialize().unwrap();
    assert_eq!(consumed, data.len());
    assert_eq!(primary.flags(), flags);
}

#[test]
fn reserved_code_and_wrong_known_types_still_fail() {
    for code in [0u8, 2, 3] {
        let header = (
            PrimaryHeader::new(Type::Signal, 0),
            vec![(code, Value::from(2u32))],
        );
        let data = to_bytes(Context::new_dbus(LE, 0), &header).unwrap();
        assert!(data.deserialize::<Header<'_>>().is_err());
    }
}

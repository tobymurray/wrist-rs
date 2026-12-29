use std::path::Path;

use micropb::{DecodeError, MessageEncode};
use prost_reflect::{DescriptorPool, DynamicMessage};
use wrist_sync_proto::{
    decode, encode, ErrorCode, FromWatch, FromWatch_, Hello, Reply, Reply_, ToWatch, ToWatch_,
    TooShort,
};

fn hex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

fn pool() -> DescriptorPool {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let fdset =
        protox::compile([root.join("proto/wrist_sync.proto")], [root.join("proto")]).unwrap();
    DescriptorPool::from_file_descriptor_set(fdset).unwrap()
}

fn reencoded<M: micropb::MessageDecode + MessageEncode + Default>(bytes: &[u8]) -> Vec<u8> {
    let message: M = decode(bytes).unwrap();
    let mut out = vec![0; bytes.len() + 16];
    let n = encode(&message, &mut out).unwrap();
    out.truncate(n);
    out
}

#[test]
fn vectors_agree_with_the_schema_and_with_this_crate() {
    let pool = pool();
    let file: serde_json::Value =
        serde_json::from_str(include_str!("../vectors/messages.json")).unwrap();
    for case in file["messages"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let ty = case["type"].as_str().unwrap();
        let bytes = hex(case["hex"].as_str().unwrap());

        let desc = pool.get_message_by_name(ty).unwrap();
        let from_bytes = DynamicMessage::decode(desc.clone(), bytes.as_slice()).unwrap();
        let from_json = DynamicMessage::deserialize(desc, &case["json"]).unwrap();
        assert_eq!(from_bytes, from_json, "{name}: hex and json differ");

        let again = match ty {
            "wrist.sync.v2.ToWatch" => reencoded::<ToWatch>(&bytes),
            "wrist.sync.v2.FromWatch" => reencoded::<FromWatch>(&bytes),
            _ => panic!("{name}: unknown type {ty}"),
        };
        assert_eq!(again, bytes, "{name}: this crate encodes it differently");
    }
}

#[test]
fn hello_decodes_to_its_fields() {
    let message: ToWatch =
        decode(&hex("0801121a0a0c4761646765746272696467651206302e38392e3018022002")).unwrap();
    assert_eq!(message.id, 1);
    let Some(ToWatch_::Request::Hello(hello)) = message.request else { panic!("{message:?}") };
    assert_eq!((hello.client.as_str(), hello.client_version.as_str()), ("Gadgetbridge", "0.89.0"));
    assert_eq!((hello.protocol_min, hello.protocol_max), (2, 2));
}

#[test]
fn an_unknown_request_keeps_its_id_and_has_no_request() {
    // id 3, then field 99 (length-delimited) holding "x": a request from a newer client.
    let message: ToWatch = decode(&[0x08, 0x03, 0x9A, 0x06, 0x01, b'x']).unwrap();
    assert_eq!(message, ToWatch { id: 3, request: None });
}

#[test]
fn an_error_names_its_code() {
    let message: FromWatch = decode(&hex("0a0608037a020801")).unwrap();
    let Some(FromWatch_::Kind::Reply(Reply { to: 3, body: Some(Reply_::Body::Error(error)) })) =
        message.kind
    else {
        panic!("{message:?}")
    };
    assert_eq!(error.code, ErrorCode::Unsupported);
}

#[test]
fn a_string_takes_its_stated_bound_and_no_more() {
    let string = |len: u8| [&[0x0A, len][..], &vec![b'a'; len.into()]].concat();
    assert_eq!(decode::<Hello>(&string(64)).map(|h| h.client.len()), Ok(64));
    assert_eq!(decode::<Hello>(&string(65)), Err(DecodeError::Capacity));
}

#[test]
fn encode_refuses_a_short_buffer() {
    let message =
        ToWatch { id: 2, request: Some(ToWatch_::Request::Ping(wrist_sync_proto::Ping {})) };
    let mut out = [0; 3];
    assert_eq!(encode(&message, &mut out), Err(TooShort));
    let mut out = [0; 4];
    assert_eq!(encode(&message, &mut out), Ok(4));
    assert_eq!(out, [0x08, 0x02, 0x1A, 0x00]);
}

#[test]
fn the_watch_names_the_schemas_requests_and_events() {
    use wrist_sync_proto::link::{Incoming, Phone, Serves, Watch};
    let (mut phone, mut watch) = (
        Phone::new(Hello { protocol_max: 2, ..Hello::default() }, 0, 1),
        Watch::new("0.7.0".try_into().unwrap(), Serves { files: true }),
    );
    let mut value = [0; 64];
    let sent = Ok::<(), std::convert::Infallible>(());
    let mut sending = true;
    for _ in 0..4096 {
        sending = phone
            .transmit(&mut value, |f| sent.map(|()| watch.receive(0, f, |d| panic!("{d:?}"))))
            .unwrap()
            || watch
                .transmit(&mut value, |f| sent.map(|()| phone.receive(f, |d| panic!("{d:?}"))))
                .unwrap();
        if !sending {
            break;
        }
    }
    assert!(!sending);
    let Some(Incoming::Reply { body: Reply_::Body::Hello(reply), .. }) = phone.next_incoming()
    else {
        panic!()
    };
    let pool = pool();
    let numbers = |message: &str, oneof: &str| -> Vec<u32> {
        let desc = pool.get_message_by_name(message).unwrap();
        let oneof = desc.oneofs().find(|o| o.name() == oneof).unwrap();
        oneof.fields().map(|f| f.number()).collect()
    };
    assert_eq!(reply.requests[..], numbers("wrist.sync.v2.ToWatch", "request"));
    // It sends no `FilesChanged`.
    let events: Vec<_> =
        numbers("wrist.sync.v2.Event", "body").into_iter().filter(|&n| n != 1).collect();
    assert_eq!(reply.events[..], events);
}

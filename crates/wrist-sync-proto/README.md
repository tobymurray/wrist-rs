# wrist-sync-proto

The protocol a phone speaks to a [wrist-rs](https://github.com/tobymurray/wrist-rs) watch to sync
with it: protobuf messages from one schema, [`proto/wrist_sync.proto`](proto/wrist_sync.proto),
and the frames that carry them over a BLE GATT service. `no_std`, no allocation.

```rust
use wrist_sync_proto::link::{Incoming, Phone, Request, Serves, Watch};
use wrist_sync_proto::{Hello, Ping, Pong, Reply_, ToWatch_, PROTOCOL};

// A watch per connection, and a phone per `Hello`, whose two numbers a client draws at random. A
// value is at most 20 bytes, as at the default ATT MTU.
let mut phone = Phone::new(Hello { protocol_min: PROTOCOL, protocol_max: PROTOCOL, ..Hello::default() }, 40_961, 3_141_592_653);
let mut watch = Watch::new("0.7.0".try_into().unwrap(), Serves::default());
let mut value = [0; 20];

let id = phone.request(ToWatch_::Request::Ping(Ping {})).unwrap();
let mut write = |frame: &[u8]| -> Result<(), ()> {
    watch.receive(0, frame, |discarded| eprintln!("{discarded:?}"));
    Ok(())
};
while phone.transmit(&mut value, &mut write).unwrap() {}

let Some(Request::Ping(to)) = watch.next_request() else { unreachable!() };
watch.reply(to, Ok(Pong {})).unwrap();
let mut notify = |frame: &[u8]| -> Result<(), ()> {
    phone.receive(frame, |discarded| eprintln!("{discarded:?}"));
    Ok(())
};
while watch.transmit(&mut value, &mut notify).unwrap() {}

assert!(matches!(phone.next_incoming(), Some(Incoming::Reply { to, .. }) if to == phone.hello()));
assert_eq!(phone.next_incoming(), Some(Incoming::Reply { to: id, body: Reply_::Body::Pong(Pong {}) }));
```

The GATT service, its characteristics and the frame layout are in the crate documentation. The
schema's rules, for growing without breaking older peers and for a client's session, are at the top
of the `.proto` file.

Clients in other languages generate their code from the `.proto` file and check it against
[`vectors/`](vectors/): messages as Google's `protoc` encodes them beside their protobuf JSON,
frames as a sender makes them and a receiver takes them, and what each end does when another program
takes a connection over.

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT), at your
option.

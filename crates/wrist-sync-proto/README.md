# wrist-sync-proto

The protocol a phone speaks to a [wrist-rs](https://github.com/tobymurray/wrist-rs) watch to sync
with it: protobuf messages from one schema, [`proto/wrist_sync.proto`](proto/wrist_sync.proto),
and the frames that carry them over a BLE GATT service. `no_std`, no allocation.

```rust
use wrist_sync_proto::link::{Incoming, Phone, Watch};
use wrist_sync_proto::{Ping, Pong, Reply_, ToWatch_};

// One of each per connection; a value is at most 20 bytes, as at the default ATT MTU.
let (mut phone, mut watch) = (Phone::new(), Watch::new());
let mut value = [0; 20];

let id = phone.request(ToWatch_::Request::Ping(Ping {})).unwrap();
while let Some(n) = phone.poll_transmit(&mut value).unwrap() {
    watch.receive(&value[..n], |discarded| eprintln!("{discarded:?}"));
}

let request = watch.next_request().unwrap();
assert_eq!(request.body, ToWatch_::Request::Ping(Ping {}));
watch.reply(request.id, Reply_::Body::Pong(Pong {})).unwrap();
while let Some(n) = watch.poll_transmit(&mut value).unwrap() {
    phone.receive(&value[..n], |discarded| eprintln!("{discarded:?}"));
}

assert_eq!(phone.next_incoming(), Some(Incoming::Reply { to: id, body: Reply_::Body::Pong(Pong {}) }));
```

The GATT service, its characteristics and the frame layout are in the crate documentation. The
schema's rules for growing without breaking older peers are at the top of the `.proto` file.

Clients in other languages generate their code from the `.proto` file and check it against
[`vectors/`](vectors/): messages as Google's `protoc` encodes them beside their protobuf JSON, and
frames as a sender makes them and a receiver takes them. Their ends keep the rules
`link::Phone` and `link::Watch` keep, stated on each.

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT), at your
option.

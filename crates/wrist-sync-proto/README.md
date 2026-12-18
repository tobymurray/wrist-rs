# wrist-sync-proto

The protocol a phone speaks to a [wrist-rs](https://github.com/tobymurray/wrist-rs) watch to sync
with it: protobuf messages from one schema, [`proto/wrist_sync.proto`](proto/wrist_sync.proto),
and the frames that carry them over a BLE GATT service. `no_std`, no allocation.

```rust
use wrist_sync_proto::frame::{Received, Receiver, Sender};
use wrist_sync_proto::{decode, encode, Hello, ToWatch, ToWatch_, PROTOCOL};

// The phone's first request.
let hello = Hello { protocol_min: PROTOCOL, protocol_max: PROTOCOL, ..Hello::default() };
let request = ToWatch { id: 1, request: Some(ToWatch_::Request::Hello(hello)) };
let mut message = [0; 64];
let len = encode(&request, &mut message).unwrap();

// Split into frames of at most 20 bytes, as for a 23-byte ATT MTU.
let mut writes = Vec::new();
for frame in Sender::default().frames(&message[..len], 20).unwrap() {
    let mut write = [0; 20];
    let n = frame.write(&mut write).unwrap();
    writes.push(write[..n].to_vec());
}

// The watch takes the writes, one doubled, and decodes the message once.
let mut receiver = Receiver::<256>::new();
let mut got = Vec::new();
for write in writes.iter().chain(writes.first()) {
    receiver.receive(write, |r| {
        if let Received::Message(m) = r {
            got.push(decode::<ToWatch>(m).unwrap());
        }
    });
}
assert_eq!(got, [request]);
```

The GATT service, its characteristics and the frame layout are in the crate documentation. The
schema's rules for growing without breaking older peers are at the top of the `.proto` file.

Clients in other languages generate their code from the `.proto` file and check it against
[`vectors/`](vectors/): messages as Google's `protoc` encodes them beside their protobuf JSON, and
frames as a sender makes them and a receiver takes them.

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT), at your
option.

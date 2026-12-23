//! `src/generated.rs` is committed so building needs no protobuf compiler, and must equal
//! `micropb-gen`'s output for the schema, with each field's bound taken from its comment;
//! `WRIST_SYNC_PROTO_BLESS=1` rewrites it.

use std::path::Path;

use prost::Message as _;
use prost_types::field_descriptor_proto::{Label, Type};
use prost_types::{DescriptorProto, FileDescriptorSet};

/// Field numbers within descriptors, for source locations: a file's messages, a message's fields
/// and its nested messages.
const MESSAGE_TYPE: i32 = 4;
const FIELD: i32 = 2;
const NESTED_TYPE: i32 = 3;

/// A field's bound, from the last sentence of its comment.
#[derive(Debug, PartialEq)]
enum Bound {
    Bytes(u32),
    Items(u32),
    ItemsOfBytes(u32, u32),
}

fn number(digits: &str) -> Option<u32> {
    let n = digits.parse().ok()?;
    (digits.bytes().all(|b| b.is_ascii_digit()) && n > 0).then_some(n)
}

fn bound(comment: &str) -> Option<Bound> {
    let comment = comment.split_whitespace().collect::<Vec<_>>().join(" ");
    let last = comment.rsplit_once(". ").map_or(comment.as_str(), |(_, last)| last);
    let rest = last.strip_prefix("At most ")?.strip_suffix('.')?;
    if let Some((items, bytes)) = rest.split_once(" items of at most ") {
        return Some(Bound::ItemsOfBytes(number(items)?, number(bytes.strip_suffix(" bytes")?)?));
    }
    if let Some(n) = rest.strip_suffix(" bytes") {
        return Some(Bound::Bytes(number(n)?));
    }
    Some(Bound::Items(number(rest.strip_suffix(" items")?)?))
}

fn visit(
    message: &DescriptorProto,
    scope: &str,
    path: &[i32],
    comment: &dyn Fn(&[i32]) -> String,
    out: &mut Vec<(String, micropb_gen::Config)>,
) {
    let scope = format!("{scope}.{}", message.name());
    for (f, field) in message.field.iter().enumerate() {
        let name = format!("{scope}.{}", field.name());
        let here = [path, &[FIELD, i32::try_from(f).unwrap()]].concat();
        let text = (
            field.label() == Label::Repeated,
            matches!(field.r#type(), Type::String | Type::Bytes),
        );
        let config = match (text, bound(&comment(&here))) {
            ((true, false), Some(Bound::Items(n))) => micropb_gen::Config::new().max_len(n),
            ((false, true), Some(Bound::Bytes(n))) => micropb_gen::Config::new().max_bytes(n),
            ((true, true), Some(Bound::ItemsOfBytes(n, m))) => {
                micropb_gen::Config::new().max_len(n).max_bytes(m)
            }
            ((false, false), None) => continue,
            (_, found) => {
                panic!("{name}: its comment must end with the bound its type needs, not {found:?}")
            }
        };
        out.push((name, config));
    }
    for (n, nested) in message.nested_type.iter().enumerate() {
        let here = [path, &[NESTED_TYPE, i32::try_from(n).unwrap()]].concat();
        visit(nested, &scope, &here, comment, out);
    }
}

/// Every field's bound, from the sentence that ends its comment.
fn bounds(fdset: &FileDescriptorSet) -> Vec<(String, micropb_gen::Config)> {
    let file = &fdset.file[0];
    let info = file.source_code_info.as_ref().expect("source info");
    let comment = |path: &[i32]| {
        info.location
            .iter()
            .find(|l| l.path == path)
            .and_then(|l| l.leading_comments.clone())
            .unwrap_or_default()
    };
    let mut out = Vec::new();
    for (m, message) in file.message_type.iter().enumerate() {
        let path = [MESSAGE_TYPE, i32::try_from(m).unwrap()];
        visit(message, &format!(".{}", file.package()), &path, &comment, &mut out);
    }
    out
}

#[test]
fn a_bound_is_the_last_sentence_and_nothing_else() {
    assert_eq!(bound("Name. At most 64 bytes."), Some(Bound::Bytes(64)));
    assert_eq!(
        bound("Tags. At most 8 items of at most 16 bytes.\n"),
        Some(Bound::ItemsOfBytes(8, 16))
    );
    assert_eq!(bound("At most 3 items."), Some(Bound::Items(3)));
    for wrong in [
        "Not At most 64 bytes.",
        "At most +64 bytes.",
        "At most 0 bytes.",
        "At most 64 bytes. Or so.",
        "at most 64 bytes.",
    ] {
        assert_eq!(bound(wrong), None, "{wrong}");
    }
}

#[test]
fn a_nested_message_states_its_bounds_too() {
    let dir = std::env::temp_dir().join(format!("wrist-sync-proto-nested-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let schema = "syntax = \"proto3\";\npackage p;\nmessage Outer {\n  message Inner {\n    // Tags. At most 3 items of at most 8 bytes.\n    repeated string tags = 1;\n  }\n  Inner inner = 1;\n}\n";
    std::fs::write(dir.join("t.proto"), schema).unwrap();
    let fdset = protox::compile([dir.join("t.proto")], [&dir]).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    let found: Vec<String> = bounds(&fdset).into_iter().map(|(path, _)| path).collect();
    assert_eq!(found, [".p.Outer.Inner.tags"]);
}

#[test]
fn the_schema_states_the_limits_the_crate_keeps() {
    use wrist_sync_proto::link::{MAX_MESSAGE, QUEUE};
    let schema = include_str!("../proto/wrist_sync.proto");
    assert!(schema.contains(&format!("No message encodes to more than {MAX_MESSAGE} bytes.")));
    assert!(schema.contains(&format!("A phone has at most {QUEUE} requests unanswered.")));
}

#[test]
fn generated_code_matches_the_schema() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let fdset = protox::compile([root.join("proto/wrist_sync.proto")], [root.join("proto")])
        .expect("schema compiles");

    let scratch = std::env::temp_dir().join(format!("wrist-sync-proto-{}", std::process::id()));
    std::fs::create_dir_all(&scratch).unwrap();
    let fdset_path = scratch.join("wrist_sync.fdset");
    std::fs::write(&fdset_path, fdset.encode_to_vec()).unwrap();

    let mut generator = micropb_gen::Generator::new();
    generator.use_container_heapless();
    for (path, config) in bounds(&fdset) {
        generator.configure(&path, config);
    }
    let out_path = scratch.join("generated.rs");
    generator.compile_fdset_file(&fdset_path, &out_path).expect("micropb-gen");
    let generated = format!(
        "// @generated by micropb-gen from proto/wrist_sync.proto; see tests/generated.rs.\n\n{}",
        std::fs::read_to_string(&out_path).unwrap()
    );
    std::fs::remove_dir_all(&scratch).ok();

    let committed_path = root.join("src/generated.rs");
    if std::env::var_os("WRIST_SYNC_PROTO_BLESS").is_some() {
        std::fs::write(&committed_path, &generated).unwrap();
        return;
    }
    let committed = std::fs::read_to_string(&committed_path).unwrap_or_default();
    assert!(
        committed == generated,
        "src/generated.rs is stale; run WRIST_SYNC_PROTO_BLESS=1 cargo test -p wrist-sync-proto --test generated"
    );
}

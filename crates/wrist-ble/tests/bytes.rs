//! Bytes held inline compare and print as the slice they hold.

use wrist_ble::Bytes;

#[test]
fn bytes_are_their_slice() {
    let held = |b: &[u8]| Bytes::<4>::new(b).unwrap();
    assert_eq!(held(&[1, 2]), held(&[1, 2]));
    assert_ne!(held(&[1, 2]), held(&[1, 3]));
    assert_ne!(held(&[1]), held(&[1, 0]), "the length counts");
    assert_eq!(format!("{:?}", held(&[1, 2])), "[1, 2]");
}

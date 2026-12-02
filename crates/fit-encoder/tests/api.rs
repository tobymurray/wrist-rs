//! The public API as another crate sees it.

#[test]
fn a_glob_import_adds_no_methods_to_numbers() {
    #[allow(unused_imports, reason = "what it brings in is under test")]
    use fit_encoder::*;
    assert!(3u8.le(&4));
    assert!(1.5f64.le(&2.0));
}

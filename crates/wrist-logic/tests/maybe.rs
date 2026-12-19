use core::num::NonZeroU8;

use wrist_logic::maybe::Maybe;

#[test]
fn empty_is_a_zero_tag_where_options_niche_is_not() {
    let tag = |m: &Maybe<Option<NonZeroU8>>| unsafe { *core::ptr::from_ref(m).cast::<u8>() };
    assert_eq!(tag(&Maybe::Empty), 0);
    assert_ne!(tag(&Maybe::Full(None)), 0);
}

#[test]
fn it_reads_and_empties_as_an_option_does() {
    let mut m = Maybe::Full(3u8);
    assert_eq!((m.get(), m.as_ref()), (Some(3), Some(&3)));
    if let Some(v) = m.as_mut() {
        *v = 4;
    }
    assert_eq!(m.take(), Some(4));
    assert_eq!(m, Maybe::Empty);
    assert_eq!((m.get(), m.as_ref()), (None, None));
    assert_eq!(m.as_mut(), None);
    assert_eq!(m.take(), None);
}

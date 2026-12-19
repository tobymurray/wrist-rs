//! An `Option` for statics whose empty state is all zero bytes, so a static of it sits in `.bss`
//! where `Option`'s niche would put it in `.data`, and in flash.

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Maybe<T> {
    Empty = 0,
    Full(T),
}

impl<T> Maybe<T> {
    #[must_use]
    pub fn get(self) -> Option<T> {
        match self {
            Self::Empty => None,
            Self::Full(v) => Some(v),
        }
    }

    #[must_use]
    pub const fn as_ref(&self) -> Option<&T> {
        match self {
            Self::Empty => None,
            Self::Full(v) => Some(v),
        }
    }

    pub fn as_mut(&mut self) -> Option<&mut T> {
        match self {
            Self::Empty => None,
            Self::Full(v) => Some(v),
        }
    }

    pub fn take(&mut self) -> Option<T> {
        core::mem::replace(self, Self::Empty).get()
    }
}

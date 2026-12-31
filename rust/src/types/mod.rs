// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! Data shared by modules and by events. From whatsmeow `types/` (MPL-2.0).
//! All times are Unix seconds unless the name ends in `_ms`. An unknown time is 0.

macro_rules! text_enum {
    ($(#[$meta:meta])* pub enum $name:ident { $($variant:ident = $text:literal,)* }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub enum $name {
            $($variant,)*
            /// A value this version does not know.
            Other(Box<str>),
        }

        impl $name {
            pub fn as_str(&self) -> &str {
                match self {
                    $(Self::$variant => $text,)*
                    Self::Other(text) => text,
                }
            }
        }

        impl From<&str> for $name {
            fn from(text: &str) -> Self {
                match text {
                    $($text => Self::$variant,)*
                    other => Self::Other(other.into()),
                }
            }
        }

        impl From<$name> for $crate::binary::AttrValue {
            fn from(value: $name) -> Self {
                Self::Text(match value {
                    $($name::$variant => $text.into(),)*
                    $name::Other(text) => String::from(text).into(),
                })
            }
        }
    };
}

mod group;
mod message;
mod user;

pub use group::*;
pub use message::*;
pub use user::*;

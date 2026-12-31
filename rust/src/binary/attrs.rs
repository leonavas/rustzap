// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::borrow::Cow;

use super::{BinaryError, Jid};

/// Protocol tokens are borrowed from the static table; everything else is owned.
pub type Text = Cow<'static, str>;

#[derive(Clone, PartialEq, Eq)]
pub enum AttrValue {
    Text(Text),
    Jid(Jid),
}

macro_rules! attr_from {
    ($($ty:ty: $value:ident => $make:expr;)*) => {$(
        impl From<$ty> for AttrValue {
            fn from($value: $ty) -> Self {
                $make
            }
        }
    )*};
}

attr_from! {
    &'static str: v => Self::Text(Cow::Borrowed(v));
    String: v => Self::Text(Cow::Owned(v));
    Text: v => Self::Text(v);
    Jid: v => Self::Jid(v);
    &Jid: v => Self::Jid(v.clone());
    i64: v => Self::Text(Cow::Owned(v.to_string()));
    u64: v => Self::Text(Cow::Owned(v.to_string()));
    i32: v => Self::Text(Cow::Owned(v.to_string()));
    u32: v => Self::Text(Cow::Owned(v.to_string()));
    usize: v => Self::Text(Cow::Owned(v.to_string()));
    bool: v => Self::Text(Cow::Borrowed(if v { "true" } else { "false" }));
}

/// Attributes in wire order; of a repeated one the last counts. Empty text is not sent, as in whatsmeow.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Attrs(pub(super) Vec<(Text, AttrValue)>);

impl Attrs {
    pub fn get(&self, key: &str) -> Option<&AttrValue> {
        self.0.iter().rfind(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn set(&mut self, key: impl Into<Text>, value: impl Into<AttrValue>) {
        self.set_value(key.into(), value.into());
    }

    fn set_value(&mut self, key: Text, value: AttrValue) {
        match self.0.iter_mut().rfind(|(k, _)| *k == key) {
            Some(slot) => slot.1 = value,
            None => self.0.push((key, value)),
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &AttrValue)> {
        self.0.iter().map(|(k, v)| (&**k, v))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn text(&self, key: &str) -> Option<&str> {
        match self.get(key)? {
            AttrValue::Text(text) => Some(text),
            AttrValue::Jid(_) => None,
        }
    }

    pub fn jid(&self, key: &str) -> Option<&Jid> {
        match self.get(key)? {
            AttrValue::Jid(jid) => Some(jid),
            AttrValue::Text(_) => None,
        }
    }

    pub fn reader(&self) -> AttrReader<'_> {
        AttrReader { attrs: self, error: None }
    }
}

/// Reads many attributes and reports the first problem at the end, with `finish`.
/// `opt_*` accept a missing attribute; the others record it as an error and give a default.
pub struct AttrReader<'a> {
    attrs: &'a Attrs,
    error: Option<BinaryError>,
}

impl<'a> AttrReader<'a> {
    fn fail(&mut self, error: BinaryError) {
        self.error.get_or_insert(error);
    }

    pub fn finish(self) -> Result<(), BinaryError> {
        self.error.map_or(Ok(()), Err)
    }

    pub fn ok(&self) -> bool {
        self.error.is_none()
    }

    pub fn opt_text(&mut self, key: &'static str) -> Option<&'a str> {
        match self.attrs.get(key)? {
            AttrValue::Text(text) => Some(text),
            AttrValue::Jid(_) => {
                self.fail(BinaryError::InvalidAttr(key));
                None
            }
        }
    }

    pub fn text(&mut self, key: &'static str) -> &'a str {
        if self.attrs.get(key).is_none() {
            self.fail(BinaryError::MissingAttr(key));
        }
        self.opt_text(key).unwrap_or_default()
    }

    pub fn opt_jid(&mut self, key: &'static str) -> Option<Jid> {
        match self.attrs.get(key)? {
            AttrValue::Jid(jid) => Some(jid.clone()),
            AttrValue::Text(_) => {
                self.fail(BinaryError::InvalidAttr(key));
                None
            }
        }
    }

    /// `None` here always means an error was recorded.
    pub fn jid(&mut self, key: &'static str) -> Option<Jid> {
        if self.attrs.get(key).is_none() {
            self.fail(BinaryError::MissingAttr(key));
        }
        self.opt_jid(key)
    }

    pub fn opt_int(&mut self, key: &'static str) -> Option<i64> {
        let parsed = self.opt_text(key)?.parse().ok();
        if parsed.is_none() {
            self.fail(BinaryError::InvalidAttr(key));
        }
        parsed
    }

    pub fn int(&mut self, key: &'static str) -> i64 {
        if self.attrs.get(key).is_none() {
            self.fail(BinaryError::MissingAttr(key));
        }
        self.opt_int(key).unwrap_or_default()
    }

    pub fn uint(&mut self, key: &'static str) -> u64 {
        let parsed = self.text(key).parse();
        parsed.unwrap_or_else(|_| {
            self.fail(BinaryError::InvalidAttr(key));
            0
        })
    }

    pub fn opt_bool(&mut self, key: &'static str) -> bool {
        match self.opt_text(key) {
            Some("true" | "1") => true,
            None | Some("false" | "0") => false,
            Some(_) => {
                self.fail(BinaryError::InvalidAttr(key));
                false
            }
        }
    }
}

// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::any::Any;
use std::fmt;

const VARINT: u8 = 0;
const FIXED64: u8 = 1;
const BYTES: u8 = 2;
const FIXED32: u8 = 5;

const MAX_DEPTH: u32 = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeError {
    Truncated,
    InvalidVarint,
    InvalidTag,
    UnsupportedWireType(u8),
    TooDeep,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => f.write_str("protobuf truncated"),
            Self::InvalidVarint => f.write_str("invalid protobuf varint"),
            Self::InvalidTag => f.write_str("invalid protobuf tag"),
            Self::UnsupportedWireType(t) => write!(f, "unsupported protobuf wire type {t}"),
            Self::TooDeep => f.write_str("protobuf nested too deep"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// A protobuf message. Fields outside the pruned schema stay in `unknown` and go back on encode.
pub trait Message: Any {
    fn numbers(&self) -> &'static [u32];
    fn field(&self, number: u32) -> Option<&dyn Field>;
    fn field_mut(&mut self, number: u32) -> Option<&mut dyn Field>;
    fn unknown(&self) -> &[u8];
    fn unknown_mut(&mut self) -> &mut Vec<u8>;
    fn as_any(&self) -> &dyn Any;
}

pub trait Field {
    fn is_set(&self) -> bool;
    fn as_message(&self) -> Option<&dyn Message>;
    fn encode(&self, number: u32, out: &mut Vec<u8>);
    /// Returns false when the wire type does not match; the caller keeps the raw field as unknown.
    fn merge(&mut self, value: Value<'_>, depth: u32) -> Result<bool, DecodeError>;
}

#[derive(Clone, Copy)]
pub enum Value<'a> {
    Varint(u64),
    Fixed64(u64),
    Fixed32(u32),
    Bytes(&'a [u8]),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Fixed32(pub u32);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Sfixed32(pub i32);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Packed<T>(pub Vec<T>);

pub fn decode<M: Message + Default>(data: &[u8]) -> Result<M, DecodeError> {
    let mut message = M::default();
    merge_into(&mut message, data, 0)?;
    Ok(message)
}

pub fn encode(message: &dyn Message) -> Vec<u8> {
    let mut out = Vec::new();
    encode_into(message, &mut out);
    out
}

pub fn encode_into(message: &dyn Message, out: &mut Vec<u8>) {
    for &number in message.numbers() {
        if let Some(field) = message.field(number) {
            field.encode(number, out);
        }
    }
    out.extend_from_slice(message.unknown());
}

fn merge_into(message: &mut dyn Message, data: &[u8], depth: u32) -> Result<(), DecodeError> {
    if depth > MAX_DEPTH {
        return Err(DecodeError::TooDeep);
    }
    let mut reader = Reader { data, pos: 0 };
    while reader.pos < data.len() {
        let start = reader.pos;
        let (number, value) = reader.field()?;
        let known = match message.field_mut(number) {
            Some(field) => field.merge(value, depth)?,
            None => false,
        };
        if !known {
            message.unknown_mut().extend_from_slice(&data[start..reader.pos]);
        }
    }
    Ok(())
}

/// Walks the raw fields of a message without a schema.
pub struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub fn position(&self) -> usize {
        self.pos
    }

    pub fn is_done(&self) -> bool {
        self.pos >= self.data.len()
    }

    pub fn field(&mut self) -> Result<(u32, Value<'a>), DecodeError> {
        let tag = u32::try_from(self.varint()?).map_err(|_| DecodeError::InvalidTag)?;
        let number = tag >> 3;
        if number == 0 {
            return Err(DecodeError::InvalidTag);
        }
        let value = match (tag & 7) as u8 {
            VARINT => Value::Varint(self.varint()?),
            FIXED64 => {
                let raw = self.take(8)?;
                let mut bytes = [0; 8];
                bytes.copy_from_slice(raw);
                Value::Fixed64(u64::from_le_bytes(bytes))
            }
            BYTES => {
                let len = usize::try_from(self.varint()?).map_err(|_| DecodeError::Truncated)?;
                Value::Bytes(self.take(len)?)
            }
            FIXED32 => {
                let raw = self.take(4)?;
                Value::Fixed32(u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
            }
            other => return Err(DecodeError::UnsupportedWireType(other)),
        };
        Ok((number, value))
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], DecodeError> {
        let end = self.pos.checked_add(len).ok_or(DecodeError::Truncated)?;
        let slice = self.data.get(self.pos..end).ok_or(DecodeError::Truncated)?;
        self.pos = end;
        Ok(slice)
    }

    fn varint(&mut self) -> Result<u64, DecodeError> {
        let mut value = 0u64;
        for shift in (0..70).step_by(7) {
            let byte = *self.data.get(self.pos).ok_or(DecodeError::Truncated)?;
            self.pos += 1;
            if shift == 63 && byte > 1 {
                return Err(DecodeError::InvalidVarint);
            }
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(DecodeError::InvalidVarint)
    }
}

pub fn put_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn put_tag(out: &mut Vec<u8>, number: u32, wire: u8) {
    put_varint(out, u64::from(number) << 3 | u64::from(wire));
}

pub fn put_varint_field(out: &mut Vec<u8>, number: u32, value: u64) {
    put_tag(out, number, VARINT);
    put_varint(out, value);
}

pub fn put_bytes_field(out: &mut Vec<u8>, number: u32, value: &[u8]) {
    put_tag(out, number, BYTES);
    put_varint(out, value.len() as u64);
    out.extend_from_slice(value);
}

fn put_message(out: &mut Vec<u8>, number: u32, message: &dyn Message) {
    put_tag(out, number, BYTES);
    let start = out.len();
    out.push(0);
    encode_into(message, out);
    let len = out.len() - start - 1;
    if len < 0x80 {
        out[start] = len as u8;
        return;
    }
    let mut prefix = Vec::with_capacity(5);
    put_varint(&mut prefix, len as u64);
    out.splice(start..start + 1, prefix);
}

trait Scalar: Copy {
    fn from_varint(value: u64) -> Self;
    fn to_varint(self) -> u64;
}

macro_rules! scalar {
    ($($ty:ty: $from:expr, $to:expr;)*) => {$(
        impl Scalar for $ty {
            fn from_varint(value: u64) -> Self {
                $from(value)
            }
            fn to_varint(self) -> u64 {
                $to(self)
            }
        }

        impl Field for Option<$ty> {
            fn is_set(&self) -> bool {
                self.is_some()
            }
            fn as_message(&self) -> Option<&dyn Message> {
                None
            }
            fn encode(&self, number: u32, out: &mut Vec<u8>) {
                if let Some(value) = *self {
                    put_varint_field(out, number, value.to_varint());
                }
            }
            fn merge(&mut self, value: Value<'_>, _: u32) -> Result<bool, DecodeError> {
                let Value::Varint(value) = value else { return Ok(false) };
                *self = Some(<$ty>::from_varint(value));
                Ok(true)
            }
        }

        impl Field for Vec<$ty> {
            fn is_set(&self) -> bool {
                !self.is_empty()
            }
            fn as_message(&self) -> Option<&dyn Message> {
                None
            }
            fn encode(&self, number: u32, out: &mut Vec<u8>) {
                for value in self {
                    put_varint_field(out, number, value.to_varint());
                }
            }
            fn merge(&mut self, value: Value<'_>, _: u32) -> Result<bool, DecodeError> {
                merge_repeated(self, value)
            }
        }
    )*};
}

scalar! {
    u32: |v| v as u32, |v| u64::from(v);
    u64: |v| v, |v| v;
    i32: |v| v as i32, |v| i64::from(v) as u64;
    i64: |v| v as i64, |v| v as u64;
    bool: |v| v != 0, |v| u64::from(v);
}

fn merge_repeated<T: Scalar>(list: &mut Vec<T>, value: Value<'_>) -> Result<bool, DecodeError> {
    match value {
        Value::Varint(value) => list.push(T::from_varint(value)),
        Value::Bytes(data) => {
            let mut reader = Reader::new(data);
            while !reader.is_done() {
                list.push(T::from_varint(reader.varint()?));
            }
        }
        _ => return Ok(false),
    }
    Ok(true)
}

impl Field for Packed<u32> {
    fn is_set(&self) -> bool {
        !self.0.is_empty()
    }
    fn as_message(&self) -> Option<&dyn Message> {
        None
    }
    fn encode(&self, number: u32, out: &mut Vec<u8>) {
        if !self.0.is_empty() {
            let mut body = Vec::with_capacity(self.0.len());
            for &value in &self.0 {
                put_varint(&mut body, u64::from(value));
            }
            put_bytes_field(out, number, &body);
        }
    }
    fn merge(&mut self, value: Value<'_>, _: u32) -> Result<bool, DecodeError> {
        merge_repeated(&mut self.0, value)
    }
}

macro_rules! fixed {
    ($($ty:ty, $wire:expr, $value:ident: $from:expr, $to:expr;)*) => {$(
        impl Field for Option<$ty> {
            fn is_set(&self) -> bool {
                self.is_some()
            }
            fn as_message(&self) -> Option<&dyn Message> {
                None
            }
            fn encode(&self, number: u32, out: &mut Vec<u8>) {
                if let Some(value) = *self {
                    put_tag(out, number, $wire);
                    out.extend_from_slice(&$to(value));
                }
            }
            fn merge(&mut self, value: Value<'_>, _: u32) -> Result<bool, DecodeError> {
                let Value::$value(value) = value else { return Ok(false) };
                *self = Some($from(value));
                Ok(true)
            }
        }
    )*};
}

fixed! {
    f32, FIXED32, Fixed32: f32::from_bits, f32::to_le_bytes;
    f64, FIXED64, Fixed64: f64::from_bits, f64::to_le_bytes;
    Fixed32, FIXED32, Fixed32: Fixed32, |v: Fixed32| v.0.to_le_bytes();
    Sfixed32, FIXED32, Fixed32: |v| Sfixed32(v as i32), |v: Sfixed32| v.0.to_le_bytes();
}

trait Blob: Sized {
    fn from_bytes(data: &[u8]) -> Self;
    fn bytes(&self) -> &[u8];
}

impl Blob for String {
    fn from_bytes(data: &[u8]) -> Self {
        String::from_utf8_lossy(data).into_owned()
    }
    fn bytes(&self) -> &[u8] {
        self.as_bytes()
    }
}

impl Blob for Vec<u8> {
    fn from_bytes(data: &[u8]) -> Self {
        data.to_vec()
    }
    fn bytes(&self) -> &[u8] {
        self
    }
}

macro_rules! blob {
    ($($ty:ty),*) => {$(
        impl Field for Option<$ty> {
            fn is_set(&self) -> bool {
                self.is_some()
            }
            fn as_message(&self) -> Option<&dyn Message> {
                None
            }
            fn encode(&self, number: u32, out: &mut Vec<u8>) {
                if let Some(value) = self {
                    put_bytes_field(out, number, value.bytes());
                }
            }
            fn merge(&mut self, value: Value<'_>, _: u32) -> Result<bool, DecodeError> {
                let Value::Bytes(value) = value else { return Ok(false) };
                *self = Some(<$ty>::from_bytes(value));
                Ok(true)
            }
        }

        impl Field for Vec<$ty> {
            fn is_set(&self) -> bool {
                !self.is_empty()
            }
            fn as_message(&self) -> Option<&dyn Message> {
                None
            }
            fn encode(&self, number: u32, out: &mut Vec<u8>) {
                for value in self {
                    put_bytes_field(out, number, value.bytes());
                }
            }
            fn merge(&mut self, value: Value<'_>, _: u32) -> Result<bool, DecodeError> {
                let Value::Bytes(value) = value else { return Ok(false) };
                self.push(<$ty>::from_bytes(value));
                Ok(true)
            }
        }
    )*};
}

blob!(String, Vec<u8>);

impl<M: Message + Default> Field for Option<Box<M>> {
    fn is_set(&self) -> bool {
        self.is_some()
    }
    fn as_message(&self) -> Option<&dyn Message> {
        self.as_deref().map(|m| m as &dyn Message)
    }
    fn encode(&self, number: u32, out: &mut Vec<u8>) {
        if let Some(message) = self {
            put_message(out, number, &**message);
        }
    }
    fn merge(&mut self, value: Value<'_>, depth: u32) -> Result<bool, DecodeError> {
        let Value::Bytes(value) = value else { return Ok(false) };
        merge_into(&mut **self.get_or_insert_default(), value, depth + 1)?;
        Ok(true)
    }
}

impl<M: Message + Default> Field for Vec<M> {
    fn is_set(&self) -> bool {
        !self.is_empty()
    }
    fn as_message(&self) -> Option<&dyn Message> {
        None
    }
    fn encode(&self, number: u32, out: &mut Vec<u8>) {
        for message in self {
            put_message(out, number, message);
        }
    }
    fn merge(&mut self, value: Value<'_>, depth: u32) -> Result<bool, DecodeError> {
        let Value::Bytes(value) = value else { return Ok(false) };
        self.push(M::default());
        if let Some(message) = self.last_mut() {
            merge_into(message, value, depth + 1)?;
        }
        Ok(true)
    }
}

/// Defines a protobuf message: `message! { pub struct Name { 1 => field: Option<String>, } }`.
macro_rules! message {
    (pub struct $name:ident { $($number:literal => $field:ident: $ty:ty,)* }) => {
        #[derive(Clone, Default)]
        pub struct $name {
            $(pub $field: $ty,)*
            pub unknown: Vec<u8>,
        }

        /// The name only: contents are private.
        impl std::fmt::Debug for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(stringify!($name))
            }
        }

        impl $crate::proto::wire::Message for $name {
            fn numbers(&self) -> &'static [u32] {
                &[$($number),*]
            }
            fn field(&self, number: u32) -> Option<&dyn $crate::proto::wire::Field> {
                match number {
                    $($number => Some(&self.$field),)*
                    _ => None,
                }
            }
            fn field_mut(&mut self, number: u32) -> Option<&mut dyn $crate::proto::wire::Field> {
                match number {
                    $($number => Some(&mut self.$field),)*
                    _ => None,
                }
            }
            fn unknown(&self) -> &[u8] {
                &self.unknown
            }
            fn unknown_mut(&mut self) -> &mut Vec<u8> {
                &mut self.unknown
            }
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }
        }
    };
}

macro_rules! constants {
    (pub enum $name:ident { $($value:ident = $number:literal,)* }) => {
        pub struct $name;

        #[allow(non_upper_case_globals)]
        impl $name {
            $(pub const $value: i32 = $number;)*
        }
    };
}

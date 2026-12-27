//! Reads vani's JSON the way Swift's `JSONDecoder` does, for the replies whose strictness differs by
//! field. It has no Swift file of its own: Foundation did this there.

use std::borrow::Cow;
use std::fmt;

use serde::de::{DeserializeOwned, Error as _};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value};
use time::OffsetDateTime;

/// JSON text without its UTF-8 byte order mark, which JSONSerialization skips and serde_json refuses.
pub(crate) fn without_byte_order_mark(json: &[u8]) -> &[u8] {
    json.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(json)
}

/// Why a reply did not decode: where, as a path of keys and positions, and the kind of
/// mismatch. Never the value found there, which may be a secret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WireError(String);

impl WireError {
    const WRONG_TYPE: &'static str = " has the wrong type";
    const MISSING: &'static str = " is missing";
    const NULL: &'static str = " is missing a value";
    const NOT_A_TIME: &'static str = " is not an RFC 3339 time";
    const ROOT: &'static str = "the reply";
    const REFUSED: &'static str = "refused: ";

    /// A value of the right type that says something it may not (Swift's `dataCorrupted`). It names no
    /// place, so a reply refused this way is reported as unreadable.
    pub(crate) fn refused(why: &str) -> Self {
        Self(format!("{}{why}", Self::REFUSED))
    }

    fn at(place: &str, what: &str) -> Self {
        Self(format!("{place}{what}"))
    }

    /// Whether `message` names the place it is about and what is wrong there. A text that is no time is
    /// Swift's `dataCorrupted`, which says none.
    pub(crate) fn says_place(message: &str) -> bool {
        [Self::WRONG_TYPE, Self::MISSING, Self::NULL]
            .iter()
            .any(|s| message.ends_with(s))
    }

    /// An error from the value at `place`: one that already names a place inside it keeps that
    /// place, under `place`; any other is a value of the wrong type.
    pub(crate) fn under(place: &str, inner: &str) -> Self {
        if place.is_empty() || inner.starts_with(Self::REFUSED) {
            return Self(inner.to_owned());
        }
        if let Some(rest) = inner.strip_prefix(Self::ROOT) {
            return Self(format!("{place}{rest}"));
        }
        if Self::says_place(inner) || inner.ends_with(Self::NOT_A_TIME) {
            let dot = if inner.starts_with('[') { "" } else { "." };
            return Self(format!("{place}{dot}{inner}"));
        }
        Self::at(place, Self::WRONG_TYPE)
    }
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for WireError {}

/// `v` with every whole float that fits an `i64` written as an integer: serde refuses 2.0 for an `i64`,
/// and `JSONDecoder` reads it as 2. A float field reads an integer all the same.
pub(crate) fn whole_numbers(v: &Value) -> Cow<'_, Value> {
    fn whole(v: &Value) -> Option<i64> {
        let f = v.as_f64().filter(|_| v.is_f64())?;
        // 2^63 is the first f64 out of range.
        let fits = f.fract() == 0.0 && f >= i64::MIN as f64 && f < -(i64::MIN as f64);
        fits.then_some(f as i64)
    }
    fn any(v: &Value) -> bool {
        match v {
            Value::Array(a) => a.iter().any(any),
            Value::Object(o) => o.values().any(any),
            _ => whole(v).is_some(),
        }
    }
    fn rewrite(v: &mut Value) {
        match v {
            Value::Array(a) => a.iter_mut().for_each(rewrite),
            Value::Object(o) => o.values_mut().for_each(rewrite),
            _ => {
                if let Some(n) = whole(v) {
                    *v = n.into();
                }
            }
        }
    }
    if !any(v) {
        return Cow::Borrowed(v);
    }
    let mut owned = v.clone();
    rewrite(&mut owned);
    Cow::Owned(owned)
}

/// One JSON object as vani wrote it, read key by key. Unknown keys are tolerated. A key that is
/// absent, null, or of the wrong type is three different things: `required` refuses all three,
/// `optional` refuses only the last, `lenient` none. As in Swift, an integer may
/// be written 2.0, but never 1.9, true or "2".
pub(crate) struct WireObject(Map<String, Value>);

impl WireObject {
    pub(crate) fn new(map: Map<String, Value>) -> Self {
        Self(map)
    }

    /// The value as it was written, null included.
    pub(crate) fn value(&self, key: &str) -> Option<&Value> {
        self.0.get(key)
    }

    /// The key is present, null or not.
    pub(crate) fn contains(&self, key: &str) -> bool {
        self.0.contains_key(key)
    }

    /// The key is present and not null.
    pub(crate) fn contains_value(&self, key: &str) -> bool {
        self.0.get(key).is_some_and(|v| !v.is_null())
    }

    fn present(&self, key: &str) -> Result<&Value, WireError> {
        match self.0.get(key) {
            None => Err(WireError::at(key, WireError::MISSING)),
            Some(Value::Null) => Err(WireError::at(key, WireError::NULL)),
            Some(v) => Ok(v),
        }
    }

    fn read<T: DeserializeOwned>(place: &str, v: &Value) -> Result<T, WireError> {
        serde_path_to_error::deserialize(whole_numbers(v).as_ref()).map_err(|e| {
            let inside = crate::vani_process::place(e.path());
            match crate::vani_process::describe(&inside, e.inner()) {
                Some(message) => WireError::under(place, &message),
                None => WireError::under(place, &e.inner().to_string()),
            }
        })
    }

    fn read_date(place: &str, v: &Value) -> Result<OffsetDateTime, WireError> {
        let s = v
            .as_str()
            .ok_or_else(|| WireError::at(place, WireError::WRONG_TYPE))?;
        crate::jobs::rfc3339::parse(s).ok_or_else(|| WireError::at(place, WireError::NOT_A_TIME))
    }

    fn read_list<T: DeserializeOwned>(place: &str, v: &Value) -> Result<Vec<T>, WireError> {
        let items = v
            .as_array()
            .ok_or_else(|| WireError::at(place, WireError::WRONG_TYPE))?;
        items
            .iter()
            .enumerate()
            .map(|(i, item)| {
                let place = format!("{place}[{i}]");
                if item.is_null() {
                    Err(WireError::at(&place, WireError::NULL))
                } else {
                    Self::read(&place, item)
                }
            })
            .collect()
    }

    pub(crate) fn required<T: DeserializeOwned>(&self, key: &str) -> Result<T, WireError> {
        Self::read(key, self.present(key)?)
    }

    pub(crate) fn optional<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>, WireError> {
        if self.contains_value(key) {
            self.required(key).map(Some)
        } else {
            Ok(None)
        }
    }

    pub(crate) fn lenient<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        self.required(key).ok()
    }

    pub(crate) fn required_date(&self, key: &str) -> Result<OffsetDateTime, WireError> {
        Self::read_date(key, self.present(key)?)
    }

    pub(crate) fn optional_date(&self, key: &str) -> Result<Option<OffsetDateTime>, WireError> {
        if self.contains_value(key) {
            self.required_date(key).map(Some)
        } else {
            Ok(None)
        }
    }

    pub(crate) fn lenient_date(&self, key: &str) -> Option<OffsetDateTime> {
        self.required_date(key).ok()
    }

    /// `lenient` for a text, with an empty one read as none.
    pub(crate) fn lenient_text(&self, key: &str) -> Option<String> {
        self.lenient::<String>(key).filter(|s| !s.is_empty())
    }

    /// `lenient` for a count: a negative one is no count.
    pub(crate) fn lenient_count(&self, key: &str) -> Option<i64> {
        self.lenient::<i64>(key).filter(|n| *n >= 0)
    }

    /// `lenient` for a price: one that is negative is no price.
    pub(crate) fn lenient_money(&self, key: &str) -> Option<f64> {
        self.lenient_finite(key).filter(|v| *v >= 0.0)
    }

    /// `lenient` for a score.
    pub(crate) fn lenient_finite(&self, key: &str) -> Option<f64> {
        self.lenient::<f64>(key).filter(|v| v.is_finite())
    }

    /// A list, whose errors name the position they were found at.
    pub(crate) fn required_list<T: DeserializeOwned>(
        &self,
        key: &str,
    ) -> Result<Vec<T>, WireError> {
        Self::read_list(key, self.present(key)?)
    }

    pub(crate) fn optional_list<T: DeserializeOwned>(
        &self,
        key: &str,
    ) -> Result<Option<Vec<T>>, WireError> {
        if self.contains_value(key) {
            self.required_list(key).map(Some)
        } else {
            Ok(None)
        }
    }
}

/// A type read from one JSON object. `wire_struct!` gives it its `Deserialize`.
pub(crate) trait WireStruct: Sized {
    /// What JSON that is not an object reads as; `None` refuses it.
    fn not_an_object() -> Option<Self> {
        None
    }

    fn from_wire(c: &WireObject) -> Result<Self, WireError>;
}

pub(crate) fn read_wire_struct<'de, T: WireStruct, D: Deserializer<'de>>(
    d: D,
) -> Result<T, D::Error> {
    match Value::deserialize(d)? {
        Value::Object(map) => T::from_wire(&WireObject::new(map)).map_err(D::Error::custom),
        _ => T::not_an_object()
            .ok_or_else(|| D::Error::custom(WireError::at(WireError::ROOT, WireError::WRONG_TYPE))),
    }
}

/// Reads `d` as an object and builds a `T` from it, for a type that writes its own `Deserialize`.
pub(crate) fn read_object<'de, D: Deserializer<'de>, T>(
    d: D,
    build: impl FnOnce(&WireObject) -> Result<T, WireError>,
) -> Result<T, D::Error> {
    match Value::deserialize(d)? {
        Value::Object(map) => build(&WireObject::new(map)).map_err(D::Error::custom),
        _ => Err(D::Error::custom(WireError::at(
            WireError::ROOT,
            WireError::WRONG_TYPE,
        ))),
    }
}

macro_rules! wire_struct {
    ($t:ty) => {
        impl<'de> serde::Deserialize<'de> for $t {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                $crate::wire::read_wire_struct(d)
            }
        }
    };
}
pub(crate) use wire_struct;

#[cfg(test)]
mod tests;

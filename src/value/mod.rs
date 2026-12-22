mod de;
mod from;
mod se;

use std::collections::BTreeMap;
use std::ops::Index;
use std::str::FromStr;

use crate::Number;

#[derive(Clone, Default, Eq, PartialEq, Hash)]
pub enum Value {
    #[default]
    Null,
    Bool(bool),
    Number(Number),
    String(String),
    Array(Vec<Value>),
    Object(BTreeMap<String, Value>),
}

impl std::fmt::Debug for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Null => write!(f, "null"),
            Self::Bool(bool) => write!(f, "{bool}"),
            Self::Number(number) => write!(f, "{number}"),
            Self::String(string) => write!(f, "{string:?}"),
            Self::Array(array) => f.debug_list().entries(array).finish(),
            Self::Object(object) => f.debug_map().entries(object).finish(),
        }
    }
}

impl Value {
    #[must_use]
    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    #[must_use]
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_number(&self) -> Option<&Number> {
        match self {
            Value::Number(n) => Some(n),
            _ => None,
        }
    }

    /// The value as an `i64`, if it is an integer in range.
    #[must_use]
    pub fn as_i64(&self) -> Option<i64> {
        self.as_number()?.as_i64()
    }

    /// The value as a `u64`, if it is an integer in range.
    #[must_use]
    pub fn as_u64(&self) -> Option<u64> {
        self.as_number()?.as_u64()
    }

    /// The value as an `f64`, if it is a number. Integers above 2^53 round to
    /// the nearest `f64`.
    #[must_use]
    pub fn as_f64(&self) -> Option<f64> {
        self.as_number()?.as_f64()
    }

    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_array(&self) -> Option<&Vec<Value>> {
        match self {
            Value::Array(array) => Some(array),
            _ => None,
        }
    }

    pub fn as_array_mut(&mut self) -> Option<&mut Vec<Value>> {
        match self {
            Value::Array(array) => Some(array),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_object(&self) -> Option<&BTreeMap<String, Value>> {
        match self {
            Value::Object(object) => Some(object),
            _ => None,
        }
    }

    pub fn as_object_mut(&mut self) -> Option<&mut BTreeMap<String, Value>> {
        match self {
            Value::Object(object) => Some(object),
            _ => None,
        }
    }

    /// Looks up `key` if this is an object.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.as_object()?.get(key)
    }

    /// Looks up `key` for modification if this is an object.
    pub fn get_mut(&mut self, key: &str) -> Option<&mut Value> {
        self.as_object_mut()?.get_mut(key)
    }

    /// Looks up a nested value by JSON Pointer
    /// ([RFC 6901](https://datatracker.ietf.org/doc/html/rfc6901)).
    ///
    /// Each `/` starts an object key or an array position. In a key, `~1`
    /// stands for `/` and `~0` for `~`. The empty pointer is the value itself.
    ///
    /// ```
    /// let value: serde_rison::Value = "(filters:!((key:status)))".parse().unwrap();
    /// let key = value.pointer("/filters/0/key").unwrap();
    /// assert_eq!(key.as_str(), Some("status"));
    /// ```
    #[must_use]
    pub fn pointer(&self, pointer: &str) -> Option<&Value> {
        if pointer.is_empty() {
            return Some(self);
        }

        let mut target = self;
        for token in pointer.strip_prefix('/')?.split('/') {
            target = match target {
                // `~1` goes first, so that `~01` ends up as `~1` and not `/`.
                Value::Object(object) => {
                    object.get(&token.replace("~1", "/").replace("~0", "~"))?
                }
                Value::Array(array) => array.get(parse_position(token)?)?,
                _ => return None,
            };
        }
        Some(target)
    }

    /// Takes the value out and leaves [`Value::Null`] in its place.
    #[expect(
        clippy::return_self_not_must_use,
        reason = "callers may only want to clear the value"
    )]
    pub fn take(&mut self) -> Value {
        std::mem::take(self)
    }
}

/// RFC 6901 array positions have no sign and no leading zeros, both of which
/// `usize::from_str` accepts.
fn parse_position(token: &str) -> Option<usize> {
    if token.starts_with('+') || (token.starts_with('0') && token.len() > 1) {
        return None;
    }
    token.parse().ok()
}

static NULL: Value = Value::Null;

/// Looks up an object key. Like serde_json, this gives [`Value::Null`] if the
/// key is missing or the value is not an object. Use [`Value::get`] to tell a
/// missing key from a stored null.
///
/// ```
/// let value: serde_rison::Value = "(time:(from:now-15m),ids:!(7,8))".parse().unwrap();
/// assert_eq!(value["time"]["from"].as_str(), Some("now-15m"));
/// assert_eq!(value["ids"][1].as_u64(), Some(8));
/// assert!(value["time"]["to"].is_null());
/// ```
impl Index<&str> for Value {
    type Output = Value;

    fn index(&self, key: &str) -> &Value {
        self.get(key).unwrap_or(&NULL)
    }
}

/// Same as indexing with a `&str`.
impl Index<&String> for Value {
    type Output = Value;

    fn index(&self, key: &String) -> &Value {
        &self[key.as_str()]
    }
}

/// Looks up an array element. Gives [`Value::Null`] if the position is out of
/// bounds or the value is not an array.
impl Index<usize> for Value {
    type Output = Value;

    fn index(&self, position: usize) -> &Value {
        self.as_array()
            .and_then(|array| array.get(position))
            .unwrap_or(&NULL)
    }
}

/// Parses RISON, like [`from_str`](crate::from_str).
impl FromStr for Value {
    type Err = crate::Error;

    fn from_str(s: &str) -> crate::Result<Self> {
        crate::from_str(s)
    }
}

/// Formats the value as RISON.
impl std::fmt::Display for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let rison = crate::to_string(self).map_err(|_| std::fmt::Error)?;
        f.write_str(&rison)
    }
}

#[cfg(feature = "json")]
impl From<Value> for serde_json::Value {
    fn from(value: Value) -> Self {
        match value {
            Value::Null => Self::Null,
            Value::Bool(b) => Self::Bool(b),
            Value::Number(n) => Self::Number(n.into()),
            Value::String(s) => Self::String(s),
            Value::Array(arr) => Self::Array(arr.into_iter().map(Into::into).collect()),
            Value::Object(map) => {
                Self::Object(map.into_iter().map(|(k, v)| (k, v.into())).collect())
            }
        }
    }
}

#[cfg(feature = "json")]
impl TryFrom<serde_json::Value> for Value {
    type Error = crate::Error;

    /// Fails only for numbers outside the f64 range.
    fn try_from(value: serde_json::Value) -> crate::Result<Self> {
        Ok(match value {
            serde_json::Value::Null => Self::Null,
            serde_json::Value::Bool(b) => Self::Bool(b),
            serde_json::Value::Number(n) => Self::Number(n.try_into()?),
            serde_json::Value::String(s) => Self::String(s),
            serde_json::Value::Array(arr) => Self::Array(
                arr.into_iter()
                    .map(Value::try_from)
                    .collect::<crate::Result<_>>()?,
            ),
            serde_json::Value::Object(map) => Self::Object(
                map.into_iter()
                    .map(|(k, v)| Ok((k, Value::try_from(v)?)))
                    .collect::<crate::Result<_>>()?,
            ),
        })
    }
}

pub fn from_value<T>(value: Value) -> crate::Result<T>
where
    T: serde::de::DeserializeOwned,
{
    T::deserialize(value)
}

/// Converts any serializable value into a [`Value`]. The result is what
/// [`from_str`](crate::from_str) would return for the output of
/// [`to_string`](crate::to_string), with two exceptions:
///
/// - An integer that fits neither `u64` nor `i64` is an error. In text it would
///   become a rounded `f64`. Map keys can be any integer, because they become
///   strings.
/// - There is no limit on nesting. A deep enough value can overflow the stack.
pub fn to_value<T>(value: &T) -> crate::Result<Value>
where
    T: ?Sized + serde::Serialize,
{
    value.serialize(se::ValueSerializer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Serialize;

    #[test]
    fn to_value_matches_text_roundtrip() {
        #[derive(Serialize)]
        struct S {
            name: &'static str,
            ids: BTreeMap<u32, bool>,
            ratio: f64,
            missing: Option<u8>,
        }

        let value = to_value(&S {
            name: "a b",
            ids: BTreeMap::from([(1, true)]),
            ratio: 1.0,
            missing: None,
        })
        .unwrap();

        assert_eq!(value.get("name").and_then(Value::as_str), Some("a b"));
        assert_eq!(
            value
                .get("ids")
                .and_then(|ids| ids.get("1"))
                .and_then(Value::as_bool),
            Some(true)
        );
        assert!(
            value
                .get("ratio")
                .and_then(Value::as_number)
                .unwrap()
                .is_f64()
        );
        assert!(value.get("missing").unwrap().is_null());
        assert_eq!(
            value.to_string(),
            "(ids:('1':!t),missing:!n,name:'a b',ratio:1.0)"
        );
        assert_eq!(crate::from_str::<Value>(&value.to_string()).unwrap(), value);
    }

    #[test]
    fn to_value_matches_text_for_every_shape() {
        #[derive(Serialize, PartialEq, Eq, PartialOrd, Ord)]
        enum Key {
            Alpha,
        }

        #[derive(Serialize)]
        struct Unit;

        #[derive(Serialize)]
        struct Newtype(u32);

        #[derive(Serialize)]
        struct Pair(u32, char);

        #[derive(Serialize)]
        enum E {
            Unit,
            Newtype(Newtype),
            Tuple(u32, Unit),
            Empty(),
            Struct { a: Option<bool> },
        }

        struct Bytes;

        impl Serialize for Bytes {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_bytes(b"ab")
            }
        }

        struct RepeatedKey;

        impl Serialize for RepeatedKey {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_map([("a", 1), ("a", 2)])
            }
        }

        fn check<T: ?Sized + Serialize>(input: &T) {
            let text = crate::to_string(input).unwrap();
            let expected: Value = crate::from_str(&text).unwrap();
            let value = to_value(input).unwrap();
            assert_eq!(value, expected, "{text}");

            // `==` treats 0.0 and -0.0 as equal.
            assert_eq!(value.to_string(), expected.to_string());
        }

        check(&(Unit, Newtype(1), Pair(2, '!'), (), Some("12")));
        check(&[
            E::Unit,
            E::Newtype(Newtype(1)),
            E::Tuple(1, Unit),
            E::Empty(),
            E::Struct { a: Some(true) },
        ]);
        check(&(0.1_f32, f32::NAN, 1.0_f64, -0.0_f64, f64::INFINITY));
        check(&(i128::from(i64::MIN), i128::from(u64::MAX), 0_u128));
        check(&BTreeMap::from([(-1_i128, 1), (i128::MAX, 2)]));
        check(&BTreeMap::from([(true, 1), (false, 2)]));
        check(&BTreeMap::from([('\'', 1), ('1', 2)]));
        check(&BTreeMap::from([("", 1), ("a b", 2), ("it's", 3)]));
        check(&BTreeMap::from([(Key::Alpha, 1)]));
        check(&(Bytes, RepeatedKey));

        assert!(to_value(&BTreeMap::from([((1, 2), 3)])).is_err());
        assert!(to_value(&BTreeMap::from([(None::<u32>, 1)])).is_err());
    }

    #[test]
    fn to_value_rejects_integers_it_would_round() {
        for err in [
            to_value(&u128::MAX).unwrap_err(),
            to_value(&(u128::from(u64::MAX) + 1)).unwrap_err(),
            to_value(&(i128::from(i64::MIN) - 1)).unwrap_err(),
        ] {
            assert_eq!(err.to_string(), "number out of range");
            assert!(err.is_data());
        }
    }

    #[test]
    fn to_value_has_no_nesting_limit() {
        let mut value = Value::Null;
        for _ in 0..200 {
            value = Value::Array(vec![value]);
        }
        assert_eq!(to_value(&value).unwrap(), value);
    }

    #[test]
    fn accessors_return_none_for_other_variants() {
        let value = Value::Array(vec![Value::Null]);
        assert_eq!(value.as_array().map(Vec::len), Some(1));
        assert!(value.as_object().is_none());
        assert!(value.get("a").is_none());
        assert!(value.as_str().is_none());
        assert!(value.as_bool().is_none());
        assert!(value.as_number().is_none());
        assert!(!value.is_null());
    }

    #[test]
    fn number_accessors() {
        let value: Value = "!(1,-1,2.5,'1',18446744073709551615)".parse().unwrap();

        assert_eq!(value[0].as_u64(), Some(1));
        assert_eq!(value[0].as_i64(), Some(1));
        assert_eq!(value[0].as_f64(), Some(1.0));
        assert_eq!(value[1].as_i64(), Some(-1));
        assert_eq!(value[1].as_u64(), None);
        assert_eq!(value[2].as_f64(), Some(2.5));
        assert_eq!(value[2].as_i64(), None);
        assert_eq!(value[3].as_f64(), None);
        assert_eq!(value[4].as_u64(), Some(u64::MAX));
        assert_eq!(value[4].as_i64(), None);
    }

    #[test]
    fn index_gives_null_for_anything_missing() {
        let value: Value = "(a:!(1))".parse().unwrap();

        assert_eq!(value["a"][0], Value::from(1));
        assert_eq!(value[&String::from("a")], value["a"]);
        assert!(value["a"][1].is_null());
        assert!(value["a"]["b"].is_null());
        assert!(value["b"]["c"][3].is_null());
        assert!(value[0].is_null());
    }

    #[test]
    fn pointer_follows_rfc_6901() {
        // The document and the pointers from section 5 of the RFC.
        let value: Value = "(foo:!(bar,baz),'':0,'a/b':1,'c%d':2,'e^f':3,'g|h':4,\
                            'i\\j':5,'k\"l':6,' ':7,'m~n':8)"
            .parse()
            .unwrap();

        assert_eq!(value.pointer(""), Some(&value));
        assert_eq!(value.pointer("/foo"), Some(&value["foo"]));
        assert_eq!(value.pointer("/foo/0"), Some(&Value::from("bar")));
        for (pointer, expected) in [
            ("/", 0),
            ("/a~1b", 1),
            ("/c%d", 2),
            ("/e^f", 3),
            ("/g|h", 4),
            ("/i\\j", 5),
            ("/k\"l", 6),
            ("/ ", 7),
            ("/m~0n", 8),
        ] {
            assert_eq!(
                value.pointer(pointer),
                Some(&Value::from(expected)),
                "{pointer:?}"
            );
        }

        for pointer in [
            "foo", "/foo/2", "/foo/-", "/foo/-1", "/foo/+1", "/foo/01", "/foo/", "/foo/0/x", "/x",
        ] {
            assert_eq!(value.pointer(pointer), None, "{pointer:?}");
        }

        let value = Value::from(BTreeMap::from([("~1".to_owned(), 1)]));
        assert_eq!(value.pointer("/~01"), Some(&Value::from(1)));
    }

    #[test]
    fn values_can_be_changed_in_place() {
        let mut value: Value = "(a:!(1),b:x)".parse().unwrap();

        value
            .get_mut("a")
            .and_then(Value::as_array_mut)
            .unwrap()
            .push(Value::from(2));
        assert_eq!(value.get_mut("b").unwrap().take(), Value::from("x"));
        value
            .as_object_mut()
            .unwrap()
            .insert("c".to_owned(), Value::from(true));

        assert_eq!(value.to_string(), "(a:!(1,2),b:!n,c:!t)");
        assert!(value.as_array_mut().is_none());
        assert!(value["a"].clone().as_object_mut().is_none());
        assert!(value["a"].clone().get_mut("x").is_none());
    }
}

#[cfg(all(test, feature = "json"))]
mod json_tests {
    use super::*;
    use crate::number::N;

    #[test]
    fn null() {
        let v = Value::try_from(serde_json::Value::Null).unwrap();
        assert_eq!(v, Value::Null);
    }

    #[test]
    fn bools() {
        let t = Value::try_from(serde_json::Value::Bool(true)).unwrap();
        let f = Value::try_from(serde_json::Value::Bool(false)).unwrap();
        assert_eq!(t, Value::Bool(true));
        assert_eq!(f, Value::Bool(false));
    }

    #[test]
    fn positive_integer() {
        let v = Value::try_from(serde_json::json!(42)).unwrap();
        assert_eq!(v, Value::Number(Number { n: N::PosInt(42) }));
    }

    #[test]
    fn negative_integer() {
        let v = Value::try_from(serde_json::json!(-7)).unwrap();
        assert_eq!(v, Value::Number(Number { n: N::NegInt(-7) }));
    }

    #[test]
    fn float() {
        let v = Value::try_from(serde_json::json!(2.5)).unwrap();
        assert!(matches!(v, Value::Number(n) if n.as_f64() == Some(2.5)));
    }

    #[test]
    fn string() {
        let v = Value::try_from(serde_json::json!("hello")).unwrap();
        assert_eq!(v, Value::String("hello".into()));
    }

    #[test]
    fn empty_array() {
        let v = Value::try_from(serde_json::json!([])).unwrap();
        assert_eq!(v, Value::Array(vec![]));
    }

    #[test]
    fn mixed_array() {
        let v = Value::try_from(serde_json::json!([1, "two", null, false])).unwrap();
        let Value::Array(arr) = v else {
            panic!("expected array")
        };
        assert_eq!(arr.len(), 4);
        assert_eq!(arr[1], Value::String("two".into()));
        assert_eq!(arr[2], Value::Null);
        assert_eq!(arr[3], Value::Bool(false));
    }

    #[test]
    fn object() {
        let v = Value::try_from(serde_json::json!({"a": 1, "b": "two"})).unwrap();
        let Value::Object(map) = v else {
            panic!("expected object")
        };
        assert_eq!(map.len(), 2);
        assert_eq!(map["b"], Value::String("two".into()));
    }

    #[test]
    fn nested_structure() {
        let v = Value::try_from(serde_json::json!({
            "filters": [{"key": "status", "value": "open"}],
            "time": {"from": "now-30m", "to": "now"}
        }))
        .unwrap();
        let Value::Object(map) = v else {
            panic!("expected object")
        };
        let Value::Array(filters) = &map["filters"] else {
            panic!("expected array")
        };
        let Value::Object(filter) = &filters[0] else {
            panic!("expected object")
        };
        assert_eq!(filter["key"], Value::String("status".into()));
    }

    #[test]
    fn into_json() {
        let json = serde_json::json!({"a": [1, -2, 2.5, null, true, "x"], "b": {}});
        let rison = Value::try_from(json.clone()).unwrap();
        assert_eq!(serde_json::Value::from(rison), json);
    }

    #[test]
    fn roundtrip_serialize() {
        let json = serde_json::json!({
            "filters": [],
            "refreshInterval": {"pause": true, "value": 60000},
            "time": {"from": "2024-01-01T00:00:00Z", "to": "2024-01-01T01:00:00Z"}
        });
        let rison_value = Value::try_from(json).unwrap();
        let rison_str = crate::to_string(&rison_value).unwrap();

        assert!(rison_str.starts_with('('));
        assert!(rison_str.ends_with(')'));
        assert!(rison_str.contains("filters:!()"));
        assert!(rison_str.contains("pause:!t"));
        assert!(rison_str.contains("value:60000"));
    }
}

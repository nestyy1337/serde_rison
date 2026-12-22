use std::collections::BTreeMap;

use crate::Number;
use crate::value::Value;

macro_rules! impl_from_integer {
    ($($ty:ty),*) => {
        $(
            impl From<$ty> for Value {
                fn from(v: $ty) -> Self {
                    Value::Number(v.into())
                }
            }
        )*
    };
}

impl_from_integer!(u8, u16, u32, u64, usize, i8, i16, i32, i64, isize);

/// NaN and infinities become [`Value::Null`], as they do in
/// [`to_string`](crate::to_string).
///
/// There is no `From<f32>`. Widening `0.1_f32` gives 0.10000000149011612,
/// while [`to_value`](crate::to_value) gives 0.1.
impl From<f64> for Value {
    fn from(v: f64) -> Self {
        Number::from_f64(v).map_or(Value::Null, Value::Number)
    }
}

impl From<Number> for Value {
    fn from(v: Number) -> Self {
        Value::Number(v)
    }
}

impl From<bool> for Value {
    fn from(v: bool) -> Self {
        Value::Bool(v)
    }
}

impl From<&str> for Value {
    fn from(v: &str) -> Self {
        Value::String(v.to_owned())
    }
}

impl From<String> for Value {
    fn from(v: String) -> Self {
        Value::String(v)
    }
}

/// `None` becomes [`Value::Null`].
impl<T: Into<Value>> From<Option<T>> for Value {
    fn from(v: Option<T>) -> Self {
        v.map_or(Value::Null, Into::into)
    }
}

impl<T: Into<Value>> From<Vec<T>> for Value {
    fn from(v: Vec<T>) -> Self {
        Value::Array(v.into_iter().map(Into::into).collect())
    }
}

impl<T: Into<Value>> From<BTreeMap<String, T>> for Value {
    fn from(v: BTreeMap<String, T>) -> Self {
        Value::Object(v.into_iter().map(|(k, v)| (k, v.into())).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `From` has to give what `to_value` gives for the same input.
    fn assert_matches_to_value<T>(input: T)
    where
        T: Clone + serde::Serialize + Into<Value>,
    {
        let expected = crate::to_value(&input).unwrap();
        assert_eq!(input.into(), expected);
    }

    #[test]
    fn from_agrees_with_to_value() {
        assert_matches_to_value(u64::MAX);
        assert_matches_to_value(i64::MIN);
        assert_matches_to_value(7_i8);
        assert_matches_to_value(1.0);
        assert_matches_to_value(f64::NAN);
        assert_matches_to_value(f64::INFINITY);
        assert_matches_to_value(true);
        assert_matches_to_value("12");
        assert_matches_to_value(String::from("a b"));
        assert_matches_to_value(Number::from(3_u8));
        assert_matches_to_value(None::<bool>);
        assert_matches_to_value(vec![Some("a"), None]);
        assert_matches_to_value(BTreeMap::from([("a".to_owned(), vec![1, 2])]));
        assert_eq!(Value::default(), Value::Null);
    }
}

use std::collections::BTreeMap;

use serde::{Serialize, Serializer, ser};

use crate::error::{Error, ErrorCode};
use crate::number::Number;
use crate::ser::key_to_string;
use crate::value::Value;

impl Serialize for Value {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Self::Null => serializer.serialize_unit(),
            Self::Bool(bool) => serializer.serialize_bool(*bool),
            Self::Number(number) => number.serialize(serializer),
            Self::String(string) => serializer.serialize_str(string),
            Self::Array(array) => array.serialize(serializer),
            Self::Object(object) => object.serialize(serializer),
        }
    }
}

/// Builds a [`Value`] for [`to_value`](crate::to_value).
pub(crate) struct ValueSerializer;

macro_rules! serialize_integer {
    ($($method:ident($ty:ty),)*) => {
        $(
            fn $method(self, v: $ty) -> Result<Value, Error> {
                Ok(Value::Number(v.into()))
            }
        )*
    };
}

impl Serializer for ValueSerializer {
    type Ok = Value;
    type Error = Error;

    type SerializeSeq = ArrayBuilder;
    type SerializeTuple = ArrayBuilder;
    type SerializeTupleStruct = ArrayBuilder;
    type SerializeTupleVariant = ArrayBuilder;
    type SerializeMap = ObjectBuilder;
    type SerializeStruct = ObjectBuilder;
    type SerializeStructVariant = ObjectBuilder;

    fn serialize_bool(self, v: bool) -> Result<Value, Error> {
        Ok(Value::Bool(v))
    }

    serialize_integer! {
        serialize_i8(i8),
        serialize_i16(i16),
        serialize_i32(i32),
        serialize_i64(i64),
        serialize_u8(u8),
        serialize_u16(u16),
        serialize_u32(u32),
        serialize_u64(u64),
    }

    fn serialize_i128(self, v: i128) -> Result<Value, Error> {
        if let Ok(v) = u64::try_from(v) {
            self.serialize_u64(v)
        } else if let Ok(v) = i64::try_from(v) {
            self.serialize_i64(v)
        } else {
            Err(Error::data(ErrorCode::NumberOutOfRange))
        }
    }

    fn serialize_u128(self, v: u128) -> Result<Value, Error> {
        match u64::try_from(v) {
            Ok(v) => self.serialize_u64(v),
            Err(_) => Err(Error::data(ErrorCode::NumberOutOfRange)),
        }
    }

    /// Goes through text, so that `0.1_f32` becomes 0.1. Widening it to f64
    /// would give 0.10000000149011612.
    fn serialize_f32(self, v: f32) -> Result<Value, Error> {
        crate::from_str(&crate::to_string(&v)?)
    }

    fn serialize_f64(self, v: f64) -> Result<Value, Error> {
        Ok(Number::from_f64(v).map_or(Value::Null, Value::Number))
    }

    fn serialize_char(self, v: char) -> Result<Value, Error> {
        Ok(Value::String(v.to_string()))
    }

    fn serialize_str(self, v: &str) -> Result<Value, Error> {
        Ok(Value::String(v.to_owned()))
    }

    fn serialize_bytes(self, v: &[u8]) -> Result<Value, Error> {
        let bytes = v.iter().map(|&byte| Value::Number(byte.into()));
        Ok(Value::Array(bytes.collect()))
    }

    fn serialize_none(self) -> Result<Value, Error> {
        Ok(Value::Null)
    }

    fn serialize_some<T>(self, value: &T) -> Result<Value, Error>
    where
        T: ?Sized + Serialize,
    {
        value.serialize(self)
    }

    fn serialize_unit(self) -> Result<Value, Error> {
        Ok(Value::Null)
    }

    fn serialize_unit_struct(self, _name: &'static str) -> Result<Value, Error> {
        Ok(Value::Null)
    }

    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
    ) -> Result<Value, Error> {
        self.serialize_str(variant)
    }

    fn serialize_newtype_struct<T>(self, _name: &'static str, value: &T) -> Result<Value, Error>
    where
        T: ?Sized + Serialize,
    {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T>(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<Value, Error>
    where
        T: ?Sized + Serialize,
    {
        Ok(wrap_variant(Some(variant), value.serialize(self)?))
    }

    fn serialize_seq(self, _len: Option<usize>) -> Result<ArrayBuilder, Error> {
        Ok(ArrayBuilder::default())
    }

    fn serialize_tuple(self, _len: usize) -> Result<ArrayBuilder, Error> {
        Ok(ArrayBuilder::default())
    }

    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<ArrayBuilder, Error> {
        Ok(ArrayBuilder::default())
    }

    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        _len: usize,
    ) -> Result<ArrayBuilder, Error> {
        Ok(ArrayBuilder {
            variant: Some(variant),
            ..ArrayBuilder::default()
        })
    }

    fn serialize_map(self, _len: Option<usize>) -> Result<ObjectBuilder, Error> {
        Ok(ObjectBuilder::default())
    }

    fn serialize_struct(self, _name: &'static str, _len: usize) -> Result<ObjectBuilder, Error> {
        Ok(ObjectBuilder::default())
    }

    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        _len: usize,
    ) -> Result<ObjectBuilder, Error> {
        Ok(ObjectBuilder {
            variant: Some(variant),
            ..ObjectBuilder::default()
        })
    }
}

/// Every enum variant except a unit variant is a single-entry object,
/// `(Variant:value)`.
fn wrap_variant(variant: Option<&'static str>, value: Value) -> Value {
    match variant {
        Some(variant) => Value::Object(BTreeMap::from([(variant.to_owned(), value)])),
        None => value,
    }
}

#[derive(Default)]
pub(crate) struct ArrayBuilder {
    variant: Option<&'static str>,
    array: Vec<Value>,
}

macro_rules! impl_array_builder {
    ($($trait:ident::$method:ident,)*) => {
        $(
            impl ser::$trait for ArrayBuilder {
                type Ok = Value;
                type Error = Error;

                fn $method<T>(&mut self, value: &T) -> Result<(), Error>
                where
                    T: ?Sized + Serialize,
                {
                    self.array.push(value.serialize(ValueSerializer)?);
                    Ok(())
                }

                fn end(self) -> Result<Value, Error> {
                    Ok(wrap_variant(self.variant, Value::Array(self.array)))
                }
            }
        )*
    };
}

impl_array_builder! {
    SerializeSeq::serialize_element,
    SerializeTuple::serialize_element,
    SerializeTupleStruct::serialize_field,
    SerializeTupleVariant::serialize_field,
}

#[derive(Default)]
pub(crate) struct ObjectBuilder {
    variant: Option<&'static str>,
    object: BTreeMap<String, Value>,
    /// The key waiting for its value. Only maps use it.
    key: Option<String>,
}

impl ser::SerializeMap for ObjectBuilder {
    type Ok = Value;
    type Error = Error;

    fn serialize_key<T>(&mut self, key: &T) -> Result<(), Error>
    where
        T: ?Sized + Serialize,
    {
        self.key = Some(key_to_string(key)?);
        Ok(())
    }

    fn serialize_value<T>(&mut self, value: &T) -> Result<(), Error>
    where
        T: ?Sized + Serialize,
    {
        let key = self
            .key
            .take()
            .expect("serde calls serialize_key before serialize_value");
        self.object.insert(key, value.serialize(ValueSerializer)?);
        Ok(())
    }

    fn end(self) -> Result<Value, Error> {
        Ok(Value::Object(self.object))
    }
}

macro_rules! impl_struct_builder {
    ($($trait:ident,)*) => {
        $(
            impl ser::$trait for ObjectBuilder {
                type Ok = Value;
                type Error = Error;

                fn serialize_field<T>(&mut self, key: &'static str, value: &T) -> Result<(), Error>
                where
                    T: ?Sized + Serialize,
                {
                    let value = value.serialize(ValueSerializer)?;
                    self.object.insert(key.to_owned(), value);
                    Ok(())
                }

                fn end(self) -> Result<Value, Error> {
                    Ok(wrap_variant(self.variant, Value::Object(self.object)))
                }
            }
        )*
    };
}

impl_struct_builder! {
    SerializeStruct,
    SerializeStructVariant,
}

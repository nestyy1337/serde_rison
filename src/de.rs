use serde::Deserialize;
use serde::de::{
    DeserializeSeed, EnumAccess, Expected, MapAccess, SeqAccess, Unexpected, VariantAccess, Visitor,
};

use serde::forward_to_deserialize_any;

use std::borrow::Cow;
use std::collections::BTreeMap;

use crate::error::{Error, ErrorCode};
use crate::map_key::MapKeyDeserializer;
use crate::{Result, Value};

/// Deserializes RISON from bytes, such as a percent-decoded query parameter.
///
/// Fails with a syntax error at the first byte that is not valid UTF-8.
///
/// ```
/// let ids: Vec<u32> = serde_rison::from_slice(b"!(1,2)").unwrap();
/// assert_eq!(ids, [1, 2]);
/// ```
pub fn from_slice<'de, T: Deserialize<'de>>(input: &'de [u8]) -> Result<T> {
    let input = std::str::from_utf8(input)
        .map_err(|e| Error::syntax(ErrorCode::InvalidUtf8, e.valid_up_to()))?;
    from_str(input)
}

pub fn from_str<'de, T: Deserialize<'de>>(input: &'de str) -> Result<T> {
    let mut deserializer = Deserializer::new(input);
    let t = T::deserialize(&mut deserializer).map_err(|e| e.fix_offset(deserializer.index))?;
    deserializer.end()?;
    Ok(t)
}

/// Deserializes O-RISON, an object without its outer parentheses.
///
/// ```
/// use std::collections::BTreeMap;
///
/// let map: BTreeMap<String, u32> = serde_rison::from_str_object("start:10,count:5").unwrap();
/// assert_eq!(map["start"], 10);
/// ```
pub fn from_str_object<'de, T: Deserialize<'de>>(input: &'de str) -> Result<T> {
    from_str_bare(input, Container::Object)
}

/// Deserializes A-RISON, an array without its outer `!(` and `)`.
///
/// ```
/// let items: Vec<&str> = serde_rison::from_str_array("item1,item2").unwrap();
/// assert_eq!(items, ["item1", "item2"]);
/// ```
pub fn from_str_array<'de, T: Deserialize<'de>>(input: &'de str) -> Result<T> {
    from_str_bare(input, Container::Array)
}

fn from_str_bare<'de, T: Deserialize<'de>>(input: &'de str, container: Container) -> Result<T> {
    let mut deserializer = Deserializer::new(input);
    // The missing brackets still count as a level, so the nesting limit is the
    // same as for `from_str`.
    deserializer.descend()?;

    let bare = BareDeserializer {
        de: &mut deserializer,
        container,
    };
    let t = T::deserialize(bare).map_err(|e| e.fix_offset(deserializer.index))?;

    // A target that never reads its input skips the checks in `BareDeserializer`.
    deserializer.end()?;
    Ok(t)
}

/// Error for an object that does not have exactly one key, read as an enum.
fn not_single_key(_: &Value) -> Error {
    serde::de::Error::invalid_value(Unexpected::Map, &"map with a single key")
}

/// Maximum nesting of objects, arrays and enum wrappers. Deeper input is
/// rejected instead of overflowing the stack.
const RECURSION_LIMIT: u8 = 128;

pub struct Deserializer<'de> {
    input: &'de str,
    index: usize,
    remaining_depth: u8,
}

impl<'de> Deserializer<'de> {
    #[must_use]
    pub fn new(input: &'de str) -> Self {
        Self {
            input,
            index: 0,
            remaining_depth: RECURSION_LIMIT,
        }
    }

    fn descend(&mut self) -> Result<()> {
        self.remaining_depth = self
            .remaining_depth
            .checked_sub(1)
            .ok_or_else(|| self.error(ErrorCode::RecursionLimitExceeded))?;
        Ok(())
    }

    fn ascend(&mut self) {
        self.remaining_depth += 1;
    }

    fn peek(&self) -> Option<char> {
        self.input[self.index..].chars().next()
    }

    fn error(&self, code: ErrorCode) -> Error {
        Error::syntax(code, self.index)
    }

    /// Error describing whatever is at the cursor.
    fn peek_error(&self) -> Error {
        match self.peek() {
            Some(c) => self.error(ErrorCode::UnexpectedChar(c)),
            None => self.error(ErrorCode::EofWhileParsing),
        }
    }

    /// Error for the value at `start`, which does not fit the target type.
    /// `describe` words it like [`from_value`](crate::from_value) does.
    ///
    /// Reads the whole value first, because a malformed value should be
    /// reported as a syntax error even when its type is wrong too.
    fn data_error(&mut self, start: usize, describe: impl FnOnce(&Value) -> Error) -> Error {
        self.index = start;

        match Value::deserialize(&mut *self) {
            // `!true` starts with the value `!t`, but is not valid RISON.
            Ok(_) if !matches!(self.peek(), None | Some(',' | ')')) => {
                self.error(ErrorCode::TrailingCharacters)
            }
            Ok(value) => describe(&value).fix_offset(start),
            Err(err) => err,
        }
    }

    fn invalid_type(&mut self, expected: &dyn Expected) -> Error {
        self.data_error(self.index, |value| {
            serde::de::Error::invalid_type(value.unexpected(), expected)
        })
    }

    fn consume(&mut self, expected: char) -> Result<()> {
        match self.peek() {
            Some(c) if c == expected => {
                self.index += c.len_utf8();
                Ok(())
            }
            Some(_) => Err(self.error(ErrorCode::ExpectedChar(expected))),
            None => Err(self.error(ErrorCode::EofWhileParsing)),
        }
    }

    /// Checks that the whole input has been consumed. Call this after
    /// deserializing a value to reject trailing characters, as
    /// [`from_str`] does.
    pub fn end(&self) -> Result<()> {
        match self.peek() {
            None => Ok(()),
            Some(_) => Err(self.error(ErrorCode::TrailingCharacters)),
        }
    }

    fn scan_number(&mut self) -> Result<NumberToken<'de>> {
        let start = self.index;

        if self.peek() == Some('-') {
            self.index += 1;
        }

        let integer_start = self.index;

        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.index += 1;
        }

        if self.index == integer_start {
            return Err(self.error(ErrorCode::InvalidNumber));
        }

        let mut is_float = false;
        if self.peek() == Some('.') {
            is_float = true;
            self.index += 1;
            let fraction_start = self.index;

            while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                self.index += 1;
            }

            if self.index == fraction_start {
                return Err(self.error(ErrorCode::InvalidNumber));
            }
        }

        if matches!(self.peek(), Some('E' | 'e')) {
            is_float = true;
            self.index += 1;

            if self.peek() == Some('-') {
                self.index += 1;
            }

            let exponent_start = self.index;
            while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                self.index += 1;
            }

            if self.index == exponent_start {
                return Err(self.error(ErrorCode::InvalidNumber));
            }
        }

        match self.peek() {
            None | Some(',' | ')' | ':') => {}
            Some(_) => return Err(self.error(ErrorCode::InvalidNumber)),
        }

        let token = &self.input[start..self.index];
        Ok(if is_float {
            NumberToken::Float(token)
        } else {
            NumberToken::Integer(token)
        })
    }

    fn parse_object<V>(&mut self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        let start = self.index;
        self.descend()?;
        self.consume('(')?;
        let value = visitor.visit_map(RisonMapAccess {
            de: self,
            first: true,
            end: Some(')'),
        })?;

        // A visitor may stop early, as serde does when it reads an enum from a map.
        if self.peek() != Some(')') {
            self.ascend();
            return Err(self.data_error(start, |value| {
                let len = value.as_object().map_or(0, BTreeMap::len);
                serde::de::Error::invalid_length(len, &"fewer elements in map")
            }));
        }

        self.consume(')')?;
        self.ascend();
        Ok(value)
    }

    fn parse_array<V>(&mut self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        let start = self.index;
        self.descend()?;
        self.consume('!')?;
        self.consume('(')?;
        let value = visitor.visit_seq(RisonSeqAccess {
            de: self,
            first: true,
            end: Some(')'),
        })?;

        // Fixed-length targets such as tuples stop reading once they are full.
        if self.peek() != Some(')') {
            self.ascend();
            return Err(self.data_error(start, |value| {
                let len = value.as_array().map_or(0, Vec::len);
                serde::de::Error::invalid_length(len, &"fewer elements in array")
            }));
        }

        self.consume(')')?;
        self.ascend();
        Ok(value)
    }

    fn parse_quoted(&mut self) -> Result<Cow<'de, str>> {
        self.consume('\'')?;
        let start = self.index;

        // Borrow from the input until the first escape forces a copy.
        loop {
            match self.peek() {
                Some('\'') => {
                    let s = &self.input[start..self.index];
                    self.index += 1;
                    return Ok(Cow::Borrowed(s));
                }
                Some('!') => break,
                Some(c) => self.index += c.len_utf8(),
                None => return Err(self.error(ErrorCode::EofWhileParsing)),
            }
        }

        let mut buf = self.input[start..self.index].to_owned();
        loop {
            match self.peek() {
                Some('\'') => {
                    self.index += 1;
                    return Ok(Cow::Owned(buf));
                }
                Some('!') => {
                    self.index += 1;
                    match self.peek() {
                        Some(c @ ('!' | '\'')) => {
                            buf.push(c);
                            self.index += 1;
                        }
                        Some(c) => return Err(self.error(ErrorCode::InvalidEscape(c))),
                        None => return Err(self.error(ErrorCode::EofWhileParsing)),
                    }
                }
                Some(c) => {
                    buf.push(c);
                    self.index += c.len_utf8();
                }
                None => return Err(self.error(ErrorCode::EofWhileParsing)),
            }
        }
    }

    fn parse_quoted_string<V>(&mut self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        match self.parse_quoted()? {
            Cow::Borrowed(s) => visitor.visit_borrowed_str(s),
            Cow::Owned(s) => visitor.visit_string(s),
        }
    }

    /// Reads an unquoted string. Characters outside the RISON id set (space
    /// and `'!:(),*@$`) end it and need quoting.
    fn parse_unquoted(&mut self) -> Result<&'de str> {
        let start = self.index;
        while let Some(c) = self.peek().filter(|&c| !is_reserved(c)) {
            self.index += c.len_utf8();
        }
        if self.index == start {
            return Err(self.peek_error());
        }
        Ok(&self.input[start..self.index])
    }

    /// Object keys are strings. Unquoted keys may look like numbers, as in
    /// `(1:a)`, and are still read as text.
    pub(crate) fn parse_key(&mut self) -> Result<Cow<'de, str>> {
        match self.peek() {
            Some('\'') => self.parse_quoted(),
            Some(c) if c.is_ascii_digit() || c == '-' => match self.scan_number()? {
                NumberToken::Integer(token) | NumberToken::Float(token) => Ok(Cow::Borrowed(token)),
            },
            _ => self.parse_unquoted().map(Cow::Borrowed),
        }
    }

    fn parse_bang<V>(&mut self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        // peek past the '!'
        let next = self.input[self.index + 1..].chars().next();
        match next {
            Some('(') => self.parse_array(visitor),
            Some('t') => {
                self.index += 2;
                visitor.visit_bool(true)
            }
            Some('f') => {
                self.index += 2;
                visitor.visit_bool(false)
            }
            Some('n') => {
                self.index += 2;
                visitor.visit_unit()
            }
            _ => {
                self.index += 1;
                Err(self.peek_error())
            }
        }
    }

    fn parse_number<V>(&mut self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        let start = self.index;
        let token = match self.scan_number()? {
            NumberToken::Integer(token) => {
                if let Ok(value) = token.parse::<u64>() {
                    return visitor.visit_u64(value);
                }

                if let Ok(value) = token.parse::<i64>() {
                    return visitor.visit_i64(value);
                }

                token
            }
            NumberToken::Float(token) => token,
        };

        let value: f64 = token
            .parse()
            .map_err(|_| Error::syntax(ErrorCode::InvalidNumber, start))?;
        if !value.is_finite() {
            return Err(Error::syntax(ErrorCode::NumberOutOfRange, start));
        }
        visitor.visit_f64(value)
    }
}

/// 128-bit targets parse integer tokens at full width instead of going
/// through u64/i64/f64. Float tokens are handed over as f64 for the visitor
/// to reject.
macro_rules! deserialize_wide_integer {
    ($de_method:ident, $type:ident, $visit_method:ident) => {
        fn $de_method<V>(self, visitor: V) -> Result<V::Value>
        where
            V: Visitor<'de>,
        {
            if !self.peek().is_some_and(|c| c.is_ascii_digit() || c == '-') {
                return self.deserialize_any(visitor);
            }

            let start = self.index;
            match self.scan_number()? {
                NumberToken::Integer(token) => match token.parse::<$type>() {
                    Ok(value) => visitor.$visit_method(value),
                    Err(_) => Err(Error::syntax(ErrorCode::NumberOutOfRange, start)),
                },
                NumberToken::Float(_) => {
                    self.index = start;
                    self.parse_number(visitor)
                }
            }
        }
    };
}

fn is_reserved(c: char) -> bool {
    matches!(
        c,
        ' ' | '\'' | '!' | ':' | '(' | ')' | ',' | '*' | '@' | '$'
    )
}

enum NumberToken<'de> {
    Integer(&'de str),
    Float(&'de str),
}

macro_rules! deserialize_number {
    ($method:ident) => {
        fn $method<V>(self, visitor: V) -> Result<V::Value>
        where
            V: Visitor<'de>,
        {
            self.deserialize_any(visitor)
        }
    };
}

macro_rules! deserialize_float {
    ($de_method:ident, $type:ident, $visit_method:ident) => {
        fn $de_method<V>(self, visitor: V) -> Result<V::Value>
        where
            V: Visitor<'de>,
        {
            if !self.peek().is_some_and(|c| c.is_ascii_digit() || c == '-') {
                return self.deserialize_any(visitor);
            }

            let start = self.index;
            let token = match self.scan_number()? {
                NumberToken::Integer(token) | NumberToken::Float(token) => token,
            };

            let value: $type = token
                .parse()
                .map_err(|_| Error::syntax(ErrorCode::InvalidNumber, start))?;
            if !value.is_finite() {
                return Err(Error::syntax(ErrorCode::NumberOutOfRange, start));
            }
            visitor.$visit_method(value)
        }
    };
}

impl<'de> serde::de::Deserializer<'de> for &mut Deserializer<'de> {
    type Error = Error;

    fn deserialize_any<V>(self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        match self.peek() {
            Some('(') => self.parse_object(visitor),
            Some('!') => self.parse_bang(visitor),
            Some('\'') => self.parse_quoted_string(visitor),
            Some(c) if c.is_ascii_digit() || c == '-' => self.parse_number(visitor),
            Some(_) => visitor.visit_borrowed_str(self.parse_unquoted()?),
            None => Err(self.error(ErrorCode::EofWhileParsing)),
        }
    }

    fn deserialize_bool<V>(self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        self.deserialize_any(visitor)
    }

    deserialize_number!(deserialize_i8);
    deserialize_number!(deserialize_i16);
    deserialize_number!(deserialize_i32);
    deserialize_number!(deserialize_i64);
    deserialize_number!(deserialize_u8);
    deserialize_number!(deserialize_u16);
    deserialize_number!(deserialize_u32);
    deserialize_number!(deserialize_u64);

    deserialize_float!(deserialize_f32, f32, visit_f32);
    deserialize_float!(deserialize_f64, f64, visit_f64);

    deserialize_wide_integer!(deserialize_i128, i128, visit_i128);
    deserialize_wide_integer!(deserialize_u128, u128, visit_u128);

    fn deserialize_char<V>(self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        self.deserialize_str(visitor)
    }

    fn deserialize_str<V>(self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        self.deserialize_any(visitor)
    }

    fn deserialize_string<V>(self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        self.deserialize_str(visitor)
    }

    fn deserialize_bytes<V>(self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        self.deserialize_any(visitor)
    }

    fn deserialize_byte_buf<V>(self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        self.deserialize_bytes(visitor)
    }

    fn deserialize_option<V>(self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        match self.peek() {
            Some('!') if self.input[self.index + 1..].starts_with('n') => {
                self.index += 2;
                visitor.visit_none()
            }
            _ => visitor.visit_some(self),
        }
    }

    fn deserialize_unit<V>(self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        self.deserialize_any(visitor)
    }

    fn deserialize_unit_struct<V>(self, _name: &'static str, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        self.deserialize_unit(visitor)
    }

    fn deserialize_newtype_struct<V>(self, _name: &'static str, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_seq<V>(self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        if self.input[self.index..].starts_with("!(") {
            self.parse_array(visitor)
        } else {
            Err(self.invalid_type(&visitor))
        }
    }

    fn deserialize_tuple<V>(self, _len: usize, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        self.deserialize_seq(visitor)
    }

    fn deserialize_tuple_struct<V>(
        self,
        _name: &'static str,
        _len: usize,
        visitor: V,
    ) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        self.deserialize_seq(visitor)
    }

    fn deserialize_map<V>(self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        if self.peek() == Some('(') {
            self.parse_object(visitor)
        } else {
            Err(self.invalid_type(&visitor))
        }
    }

    fn deserialize_struct<V>(
        self,
        _name: &'static str,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        // An array fills the fields in order, as in `from_value` and serde_json.
        if self.input[self.index..].starts_with("!(") {
            self.parse_array(visitor)
        } else {
            self.deserialize_map(visitor)
        }
    }

    fn deserialize_enum<V>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        match self.peek() {
            Some('(') => {
                let start = self.index;
                if self.input[start..].starts_with("()") {
                    return Err(self.data_error(start, not_single_key));
                }

                self.descend()?;
                self.consume('(')?;
                let value = visitor.visit_enum(RisonEnumAccess {
                    de: self,
                    wrapped: true,
                })?;

                if self.peek() != Some(')') {
                    self.ascend();
                    return Err(self.data_error(start, not_single_key));
                }

                self.consume(')')?;
                self.ascend();
                Ok(value)
            }
            // `deserialize_identifier` would reject these too. Doing it here
            // gives the same message as `from_value`.
            Some(c) if c.is_ascii_digit() || matches!(c, '-' | '!') => {
                Err(self.invalid_type(&"string or map"))
            }
            _ => visitor.visit_enum(RisonEnumAccess {
                de: self,
                wrapped: false,
            }),
        }
    }

    fn deserialize_identifier<V>(self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        match self.peek() {
            // A derived variant identifier also accepts an integer as the
            // variant's index, so `1` would silently pick the second variant.
            Some(c) if c.is_ascii_digit() || c == '-' => Err(self.invalid_type(&visitor)),
            _ => self.deserialize_str(visitor),
        }
    }

    fn deserialize_ignored_any<V>(self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        self.deserialize_any(visitor)
    }
}

#[derive(Clone, Copy)]
enum Container {
    Object,
    Array,
}

/// Reads the outermost object or array of O-RISON or A-RISON, which has no
/// brackets and ends where the input ends.
struct BareDeserializer<'a, 'de> {
    de: &'a mut Deserializer<'de>,
    container: Container,
}

impl BareDeserializer<'_, '_> {
    /// Same as [`Deserializer::data_error`], for the whole input.
    fn data_error(self, describe: impl FnOnce(&Value) -> Error) -> Error {
        self.de.index = 0;

        match Value::deserialize(self) {
            Ok(value) => describe(&value).fix_offset(0),
            Err(err) => err,
        }
    }

    fn invalid_type(self, expected: &dyn Expected) -> Error {
        self.data_error(|value| serde::de::Error::invalid_type(value.unexpected(), expected))
    }
}

impl<'de> serde::de::Deserializer<'de> for BareDeserializer<'_, 'de> {
    type Error = Error;

    fn deserialize_any<V>(self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        let value = match self.container {
            Container::Object => visitor.visit_map(RisonMapAccess {
                de: &mut *self.de,
                first: true,
                end: None,
            }),
            Container::Array => visitor.visit_seq(RisonSeqAccess {
                de: &mut *self.de,
                first: true,
                end: None,
            }),
        }?;

        // The target may have stopped early, as in `parse_object` and
        // `parse_array`. `from_str_bare` would notice too late: the target
        // could already have failed to convert the entries it did read.
        if self.de.end().is_err() {
            return Err(self.data_error(|value| {
                let (len, expected) = match value {
                    Value::Array(array) => (array.len(), "fewer elements in array"),
                    _ => (
                        value.as_object().map_or(0, BTreeMap::len),
                        "fewer elements in map",
                    ),
                };
                serde::de::Error::invalid_length(len, &expected)
            }));
        }
        Ok(value)
    }

    fn deserialize_option<V>(self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        visitor.visit_some(self)
    }

    fn deserialize_newtype_struct<V>(self, _name: &'static str, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_enum<V>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        match self.container {
            Container::Object => {
                if self.de.input.is_empty() {
                    return Err(self.data_error(not_single_key));
                }

                let value = visitor.visit_enum(RisonEnumAccess {
                    de: &mut *self.de,
                    wrapped: true,
                })?;

                if self.de.end().is_err() {
                    return Err(self.data_error(not_single_key));
                }
                Ok(value)
            }
            Container::Array => Err(self.invalid_type(&"string or map")),
        }
    }

    fn deserialize_seq<V>(self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        match self.container {
            Container::Array => self.deserialize_any(visitor),
            Container::Object => Err(self.invalid_type(&visitor)),
        }
    }

    fn deserialize_tuple<V>(self, _len: usize, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        self.deserialize_seq(visitor)
    }

    fn deserialize_tuple_struct<V>(
        self,
        _name: &'static str,
        _len: usize,
        visitor: V,
    ) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        self.deserialize_seq(visitor)
    }

    fn deserialize_map<V>(self, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        match self.container {
            Container::Object => self.deserialize_any(visitor),
            Container::Array => Err(self.invalid_type(&visitor)),
        }
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf unit unit_struct struct identifier ignored_any
    }
}

struct RisonSeqAccess<'a, 'de> {
    de: &'a mut Deserializer<'de>,
    first: bool,
    /// The closing bracket, or `None` if the array ends with the input.
    end: Option<char>,
}

impl<'de> SeqAccess<'de> for RisonSeqAccess<'_, 'de> {
    type Error = Error;

    fn next_element_seed<T>(&mut self, seed: T) -> Result<Option<T::Value>>
    where
        T: DeserializeSeed<'de>,
    {
        if self.de.peek() == self.end {
            return Ok(None);
        }
        if !self.first {
            self.de.consume(',')?;
        }
        self.first = false;
        seed.deserialize(&mut *self.de).map(Some)
    }
}

struct RisonMapAccess<'a, 'de> {
    de: &'a mut Deserializer<'de>,
    first: bool,
    /// The closing bracket, or `None` if the object ends with the input.
    end: Option<char>,
}

impl<'de> MapAccess<'de> for RisonMapAccess<'_, 'de> {
    type Error = Error;

    fn next_key_seed<K>(&mut self, seed: K) -> Result<Option<K::Value>>
    where
        K: DeserializeSeed<'de>,
    {
        if self.de.peek() == self.end {
            return Ok(None);
        }
        if !self.first {
            self.de.consume(',')?;
        }
        self.first = false;
        let key = self.de.parse_key()?;
        seed.deserialize(MapKeyDeserializer::new(key)).map(Some)
    }

    fn next_value_seed<V>(&mut self, seed: V) -> Result<V::Value>
    where
        V: DeserializeSeed<'de>,
    {
        self.de.consume(':')?;
        seed.deserialize(&mut *self.de)
    }
}

/// A unit variant is a bare string, `Unit`. Every other variant is wrapped in
/// a single-entry object, `(Variant:value)`.
struct RisonEnumAccess<'a, 'de> {
    de: &'a mut Deserializer<'de>,
    wrapped: bool,
}

impl RisonEnumAccess<'_, '_> {
    fn expect_value(&mut self, expected: &'static str) -> Result<()> {
        if self.wrapped {
            self.de.consume(':')
        } else {
            Err(serde::de::Error::invalid_type(
                Unexpected::UnitVariant,
                &expected,
            ))
        }
    }
}

impl<'de> EnumAccess<'de> for RisonEnumAccess<'_, 'de> {
    type Error = Error;
    type Variant = Self;

    fn variant_seed<V>(self, seed: V) -> Result<(V::Value, Self::Variant)>
    where
        V: DeserializeSeed<'de>,
    {
        let val = if self.wrapped {
            let key = self.de.parse_key()?;
            seed.deserialize(MapKeyDeserializer::new(key))?
        } else {
            seed.deserialize(&mut *self.de)?
        };
        Ok((val, self))
    }
}

impl<'de> VariantAccess<'de> for RisonEnumAccess<'_, 'de> {
    type Error = Error;

    fn unit_variant(mut self) -> Result<()> {
        if self.wrapped {
            self.expect_value("unit variant")?;
            <()>::deserialize(&mut *self.de)
        } else {
            Ok(())
        }
    }

    fn newtype_variant_seed<T>(mut self, seed: T) -> Result<T::Value>
    where
        T: DeserializeSeed<'de>,
    {
        self.expect_value("newtype variant")?;
        seed.deserialize(&mut *self.de)
    }

    fn tuple_variant<V>(mut self, _len: usize, visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        self.expect_value("tuple variant")?;
        serde::de::Deserializer::deserialize_seq(&mut *self.de, visitor)
    }

    fn struct_variant<V>(mut self, _fields: &'static [&'static str], visitor: V) -> Result<V::Value>
    where
        V: Visitor<'de>,
    {
        self.expect_value("struct variant")?;
        serde::de::Deserializer::deserialize_map(&mut *self.de, visitor)
    }
}

#[cfg(test)]
mod tests {
    use crate::Value;

    use super::*;
    use serde::{Deserialize, Serialize};

    #[test]
    fn test_struct() {
        #[derive(Deserialize, Debug, PartialEq)]
        struct Test {
            int: u32,
            seq: Vec<String>,
            text: String,
        }

        let input = "(int:1,seq:!(a,b),text:'test with space')";
        let expected = Test {
            int: 1,
            seq: vec!["a".to_string(), "b".to_string()],
            text: "test with space".to_string(),
        };
        assert_eq!(from_str::<Test>(input).unwrap(), expected);
    }

    #[test]
    fn test_bare_containers() {
        use std::collections::BTreeMap;

        #[derive(Deserialize, Debug, PartialEq)]
        struct Page<'a> {
            q: &'a str,
            start: u32,
        }

        #[derive(Deserialize, Debug, PartialEq)]
        enum E {
            Unit,
            Newtype(u32),
        }

        #[derive(Deserialize, Debug, PartialEq)]
        struct Wrapper(Vec<u32>);

        let page = Page { q: "*", start: 10 };
        assert_eq!(from_str_object::<Page>("q:'*',start:10").unwrap(), page);
        assert_eq!(
            from_str_object::<Option<Page>>("q:'*',start:10").unwrap(),
            Some(page)
        );
        assert_eq!(from_str_object::<E>("Newtype:1").unwrap(), E::Newtype(1));
        assert_eq!(from_str_object::<E>("Unit:!n").unwrap(), E::Unit);
        assert!(
            from_str_object::<BTreeMap<String, u32>>("")
                .unwrap()
                .is_empty()
        );

        assert_eq!(
            from_str_array::<Wrapper>("1,2").unwrap(),
            Wrapper(vec![1, 2])
        );
        assert_eq!(from_str_array::<(u32, &str)>("1,a").unwrap(), (1, "a"));
        assert_eq!(from_str_array::<Vec<u32>>("").unwrap(), Vec::<u32>::new());
        assert_eq!(from_str_array::<Vec<&str>>("''").unwrap(), [""]);
    }

    #[test]
    fn test_bare_container_errors() {
        // Offsets refer to the input as given, without the implied brackets.
        for (input, message) in [
            ("a", "unexpected end of input at offset 1"),
            ("a:", "unexpected end of input at offset 2"),
            ("a:1,", "unexpected end of input at offset 4"),
            ("a:(b:1", "unexpected end of input at offset 6"),
            ("a:1)", "expected `,` at offset 3"),
            ("(a:1)", "unexpected character `(` at offset 0"),
        ] {
            let err = from_str_object::<Value>(input).unwrap_err();
            assert_eq!(err.to_string(), message, "{input:?}");
        }

        let err = from_str_array::<Vec<u32>>("1,x").unwrap_err();
        assert!(err.is_data());
        assert!(from_str_object::<Vec<u32>>("a:1").unwrap_err().is_data());
        assert!(from_str_array::<Value>("1,2)").is_err());
    }

    #[test]
    fn test_bare_surplus_entries_are_data_errors() {
        #[derive(Deserialize, Debug)]
        enum E {
            Unit,
        }

        let err = from_str_array::<(u32, u32)>("1,2,3").unwrap_err();
        assert!(err.is_data());
        assert_eq!(
            err.to_string(),
            "invalid length 3, expected fewer elements in array at offset 0"
        );
        for input in ["Unit:!n,b:1", ""] {
            let err = from_str_object::<E>(input).unwrap_err();
            assert!(err.is_data(), "{input:?}");
            assert_eq!(
                err.to_string(),
                "invalid value: map, expected map with a single key at offset 0",
                "{input:?}"
            );
        }

        // A malformed tail is still a syntax error.
        for input in ["1,2,", "1,2)", "1,2,3x"] {
            let err = from_str_array::<(u32, u32)>(input).unwrap_err();
            assert!(!err.is_data(), "{input:?}: {err}");
        }
        assert!(!from_str_object::<E>("Unit:!n,b").unwrap_err().is_data());
    }

    #[test]
    fn test_bare_container_of_the_wrong_type() {
        use std::collections::BTreeMap;

        #[derive(Deserialize, Debug)]
        enum E {
            Unit,
        }

        #[derive(Deserialize, Debug)]
        #[allow(dead_code)]
        struct Two(u32, u32);

        fn check<T: std::fmt::Debug>(result: Result<T>, message: &str) {
            assert_eq!(result.unwrap_err().to_string(), message);
        }

        check(
            from_str_array::<BTreeMap<String, u32>>("1,2"),
            "invalid type: sequence, expected a map at offset 0",
        );
        check(
            from_str_object::<Vec<u32>>("a:1"),
            "invalid type: map, expected a sequence at offset 0",
        );
        check(
            from_str_object::<(u32, u32)>("a:1"),
            "invalid type: map, expected a tuple of size 2 at offset 0",
        );

        check(
            from_str_array::<E>("Unit"),
            "invalid type: sequence, expected string or map at offset 0",
        );
        assert!(from_str_object::<E>("Unit:!n").is_ok());

        // If the container is malformed as well, that comes first.
        check(from_str_array::<E>("Unit,2x"), "invalid number at offset 6");
        check(
            from_str_array::<BTreeMap<String, u32>>("1,2x"),
            "invalid number at offset 3",
        );
        check(
            from_str_object::<Vec<u32>>("a:1,b:2x"),
            "invalid number at offset 7",
        );
        check(
            from_str_object::<(u32, u32)>("a:1,b:2x"),
            "invalid number at offset 7",
        );
        check(
            from_str_object::<Two>("a:1,b:2x"),
            "invalid number at offset 7",
        );
    }

    #[test]
    fn test_bare_containers_reject_unread_input() {
        #[derive(Debug)]
        struct ReadsNothing;

        impl<'de> Deserialize<'de> for ReadsNothing {
            fn deserialize<D>(_: D) -> std::result::Result<Self, D::Error>
            where
                D: serde::Deserializer<'de>,
            {
                Ok(ReadsNothing)
            }
        }

        let err = from_str_object::<ReadsNothing>("a:1").unwrap_err();
        assert_eq!(err.to_string(), "trailing characters at offset 0");
    }

    #[test]
    fn test_bare_containers_count_as_a_nesting_level() {
        let deepest = nested_arrays(usize::from(RECURSION_LIMIT) - 1);
        assert!(from_str_array::<Value>(&deepest).is_ok());

        let err = from_str_array::<Value>(&format!("!({deepest})")).unwrap_err();
        assert!(err.to_string().contains("recursion limit"), "{err}");
    }

    #[test]
    fn test_bare_surplus_entries_come_before_conversion_errors() {
        #[derive(Debug)]
        struct Ports;

        // Does what `#[serde(try_from = "...")]` does. The oldest serde_derive
        // that CI tests with does not have that attribute.
        impl<'de> Deserialize<'de> for Ports {
            fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
            where
                D: serde::Deserializer<'de>,
            {
                let (from, to) = <(u16, u16)>::deserialize(deserializer)?;
                if from <= to {
                    Ok(Ports)
                } else {
                    Err(serde::de::Error::custom("reversed range"))
                }
            }
        }

        for (input, message) in [
            ("80,20", "reversed range at offset 5"),
            (
                "80,20,30",
                "invalid length 3, expected fewer elements in array at offset 0",
            ),
            ("80,20,3x", "invalid number at offset 7"),
        ] {
            let err = from_str_array::<Ports>(input).unwrap_err();
            assert_eq!(err.to_string(), message, "{input:?}");
        }
    }

    #[test]
    fn test_bare_container_entries_of_the_wrong_shape() {
        // The first entry ends at a comma, the last one at the end of input.
        for (input, message) in [
            (
                "5,!(1)",
                "invalid type: integer `5`, expected an array of length 1 at offset 0",
            ),
            (
                "!(1),5",
                "invalid type: integer `5`, expected an array of length 1 at offset 5",
            ),
            (
                "!(1),!(1,2)",
                "invalid length 2, expected fewer elements in array at offset 5",
            ),
        ] {
            let err = from_str_array::<Vec<[u32; 1]>>(input).unwrap_err();
            assert!(err.is_data(), "{input:?}");
            assert_eq!(err.to_string(), message, "{input:?}");
        }
        let err = from_str_array::<Vec<[u32; 1]>>("!(1),!true").unwrap_err();
        assert_eq!(err.to_string(), "trailing characters at offset 7");
    }

    #[test]
    fn test_enum() {
        #[derive(Deserialize, Debug, PartialEq)]
        enum E {
            Unit,
            Newtype(u32),
            Tuple(u32, u32),
            Struct { a: u32 },
        }

        assert_eq!(from_str::<E>("Unit").unwrap(), E::Unit);
        assert_eq!(from_str::<E>("(Newtype:1)").unwrap(), E::Newtype(1));
        assert_eq!(from_str::<E>("(Tuple:!(1,2))").unwrap(), E::Tuple(1, 2));
        assert_eq!(from_str::<E>("(Struct:(a:1))").unwrap(), E::Struct { a: 1 });
    }

    #[test]
    fn test_primitives() {
        assert!(from_str::<bool>("!t").unwrap());
        assert!(!from_str::<bool>("!f").unwrap());
        assert_eq!(from_str::<u64>("42").unwrap(), 42);
        assert_eq!(from_str::<i64>("-7").unwrap(), -7);
        assert_eq!(from_str::<f64>("2.5").unwrap().to_bits(), 2.5f64.to_bits());
        assert_eq!(from_str::<String>("hello").unwrap(), "hello");
        assert_eq!(from_str::<String>("'hello world'").unwrap(), "hello world");
        assert_eq!(from_str::<Option<u32>>("!n").unwrap(), None);
        assert_eq!(from_str::<Option<u32>>("5").unwrap(), Some(5));
    }

    #[test]
    fn test_vec() {
        assert_eq!(from_str::<Vec<u32>>("!(1,2,3)").unwrap(), vec![1, 2, 3]);
    }

    #[test]
    fn test_escaped_bang() {
        assert_eq!(from_str::<String>("'bang!!'").unwrap(), "bang!");
    }

    #[test]
    fn test_escaped_quote() {
        assert_eq!(from_str::<String>("'it!'s here'").unwrap(), "it's here");
    }

    #[test]
    fn test_escaped_both() {
        assert_eq!(
            from_str::<String>("'it!'s a bang!!'").unwrap(),
            "it's a bang!"
        );
    }

    #[test]
    fn test_no_escapes_in_quoted() {
        assert_eq!(from_str::<String>("'hello world'").unwrap(), "hello world");
    }

    #[test]
    fn test_empty_string() {
        assert_eq!(from_str::<String>("''").unwrap(), "");
    }

    #[test]
    fn test_empty_object() {
        assert_eq!(
            from_str::<std::collections::BTreeMap<String, u32>>("()").unwrap(),
            std::collections::BTreeMap::new()
        );
    }

    #[test]
    fn test_empty_array() {
        let empty: Vec<u32> = vec![];
        assert_eq!(from_str::<Vec<u32>>("!()").unwrap(), empty);
    }

    #[test]
    fn test_nested_object() {
        #[derive(Deserialize, Debug, PartialEq)]
        struct Inner {
            b: u32,
        }
        #[derive(Deserialize, Debug, PartialEq)]
        struct Outer {
            a: Inner,
        }
        assert_eq!(
            from_str::<Outer>("(a:(b:1))").unwrap(),
            Outer { a: Inner { b: 1 } }
        );
    }

    #[test]
    fn test_nested_array() {
        assert_eq!(
            from_str::<Vec<Vec<u32>>>("!(!(1,2),!(3,4))").unwrap(),
            vec![vec![1, 2], vec![3, 4]]
        );
    }

    #[test]
    fn test_mixed_nesting() {
        #[derive(Deserialize, Debug, PartialEq)]
        struct Mixed {
            a: Vec<u32>,
            b: Inner,
        }
        #[derive(Deserialize, Debug, PartialEq)]
        struct Inner {
            c: u32,
        }
        assert_eq!(
            from_str::<Mixed>("(a:!(1,2),b:(c:3))").unwrap(),
            Mixed {
                a: vec![1, 2],
                b: Inner { c: 3 },
            }
        );
    }

    #[test]
    fn test_negative_float() {
        assert_eq!(
            from_str::<f64>("-2.5").unwrap().to_bits(),
            (-2.5f64).to_bits()
        );
    }

    #[test]
    fn test_zero() {
        assert_eq!(from_str::<u64>("0").unwrap(), 0);
        assert_eq!(from_str::<f64>("0.0").unwrap().to_bits(), 0.0f64.to_bits());
    }

    #[test]
    fn test_single_char_string() {
        assert_eq!(from_str::<String>("a").unwrap(), "a");
    }

    #[test]
    fn test_bool_in_struct() {
        #[derive(Deserialize, Debug, PartialEq)]
        struct Flags {
            a: bool,
            b: bool,
        }
        assert_eq!(
            from_str::<Flags>("(a:!t,b:!f)").unwrap(),
            Flags { a: true, b: false }
        );
    }

    #[test]
    fn test_null_option_in_struct() {
        #[derive(Deserialize, Debug, PartialEq)]
        struct Opt {
            a: Option<u32>,
            b: Option<u32>,
        }
        assert_eq!(
            from_str::<Opt>("(a:!n,b:5)").unwrap(),
            Opt {
                a: None,
                b: Some(5)
            }
        );
    }

    #[test]
    fn test_trailing_garbage() {
        assert!(from_str::<u32>("42abc").is_err());
    }

    #[test]
    fn test_unclosed_paren() {
        assert!(from_str::<std::collections::BTreeMap<String, u32>>("(a:1").is_err());
    }

    #[test]
    fn test_unclosed_quote() {
        assert!(from_str::<String>("'hello").is_err());
    }

    #[test]
    fn test_invalid_bang() {
        assert!(from_str::<bool>("!x").is_err());
    }

    #[test]
    fn test_empty_input() {
        assert!(from_str::<u32>("").is_err());
    }

    #[test]
    fn test_from_slice() {
        let borrowed: Vec<&str> = from_slice("!(a,'zażółć')".as_bytes()).unwrap();
        assert_eq!(borrowed, ["a", "zażółć"]);

        // `ż` takes two bytes, so counting characters would give offset 2.
        let err = from_slice::<Value>(b"'\xc5\xbc\xff'").unwrap_err();
        assert_eq!(err.to_string(), "invalid UTF-8 at offset 3");
        assert!(err.is_syntax());

        let err = from_slice::<Value>(b"!t)").unwrap_err();
        let expected = from_str::<Value>("!t)").unwrap_err();
        assert_eq!(err.to_string(), expected.to_string());
    }

    #[test]
    fn test_roundtrip_struct() {
        #[derive(Serialize, Deserialize, Debug, PartialEq)]
        struct Test {
            int: u32,
            seq: Vec<String>,
            text: String,
        }
        let original = Test {
            int: 42,
            seq: vec!["hello".into(), "world".into()],
            text: "it's a test!".into(),
        };
        let rison = crate::to_string(&original).unwrap();
        let back: Test = from_str(&rison).unwrap();
        assert_eq!(original, back);
    }

    #[test]
    fn test_roundtrip_enum() {
        #[derive(Serialize, Deserialize, Debug, PartialEq)]
        enum E {
            Unit,
            Newtype(u32),
            Tuple(u32, u32),
            Struct { a: u32 },
        }
        for val in [E::Unit, E::Newtype(7), E::Tuple(1, 2), E::Struct { a: 99 }] {
            let rison = crate::to_string(&val).unwrap();
            let back: E = from_str(&rison).unwrap();
            assert_eq!(val, back);
        }
    }

    #[test]
    fn test_exponent_into_value() {
        let val: Value = from_str("1e20").unwrap();
        assert_eq!(val, Value::Number(crate::Number::from_f64(1e20).unwrap()));
    }

    // Floats are compared by bit pattern, not by value: `-0.0 == 0.0` is true
    // and `NaN == NaN` is false, so `assert_eq!` on f64 hides exactly the bugs
    // these tests are looking for.
    fn assert_bits(input: &str, expected: f64) {
        let got: f64 =
            from_str(input).unwrap_or_else(|e| panic!("{input:?} failed to parse: {e:?}"));
        assert_eq!(
            got.to_bits(),
            expected.to_bits(),
            "{input:?}: got {got:e} ({:#018x}), want {expected:e} ({:#018x})",
            got.to_bits(),
            expected.to_bits()
        );
    }

    #[test]
    fn test_float_exponent_forms() {
        assert_bits("1e20", 1e20);
        assert_bits("1e-7", 1e-7);
        assert_bits("-1e20", -1e20);
        assert_bits("-1e-7", -1e-7);
        assert_bits("1.5e-10", 1.5e-10);
        assert_bits("-2.5e-7", -2.5e-7);
        assert_bits("1.5e10", 1.5e10);
        assert_bits("-1.5e10", -1.5e10);
        assert_bits("-1e3", -1e3);
        assert_bits("0e0", 0.0);

        // This crate currently accepts uppercase E as an extension. Canonical
        // RISON only permits lowercase e.
        assert_bits("1E20", 1e20);
        assert_bits("-1.5E-10", -1.5e-10);
    }

    #[test]
    fn test_float_zero_forms_keep_their_sign() {
        for input in ["-0.0", "-0e0", "-0e-0", "-0.0e0", "-0.0e-0"] {
            let value: f64 = from_str(input).unwrap();
            assert!(value.is_sign_negative(), "{input:?} lost its sign");
        }
    }

    #[test]
    fn test_float_landmarks() {
        assert_bits("5e-324", f64::from_bits(1)); // smallest subnormal
        assert_bits("2.2250738585072014e-308", f64::MIN_POSITIVE);
        assert_bits("1.7976931348623157e308", f64::MAX);
        assert_bits("0.1", f64::from_bits(0x3fb9_9999_9999_999a));

        // The two values that hung Java (CVE-2010-4476) and PHP (CVE-2010-4645);
        // they are adjacent doubles straddling the normal/subnormal boundary.
        assert_bits(
            "2.2250738585072012e-308",
            f64::from_bits(0x0010_0000_0000_0000),
        );
        assert_bits(
            "2.2250738585072011e-308",
            f64::from_bits(0x000f_ffff_ffff_ffff),
        );
    }

    #[test]
    fn test_float_shortest_roundtrip_aliases() {
        // The smallest subnormal owns a huge decimal interval, so five different
        // one-digit strings all name the same double. Only the shortest-and-nearest
        // is what a printer should emit.
        for input in ["3e-324", "4e-324", "5e-324", "6e-324", "7e-324"] {
            assert_bits(input, f64::from_bits(1));
        }
        assert_bits("2e-324", 0.0); // rounds down, ties-to-even
        assert_bits("8e-324", f64::from_bits(2)); // rounds up
    }

    #[test]
    fn test_float_rejects_malformed() {
        // rison forbids `+` in the exponent ("the e+ exponent format is forbidden")
        // and the spec also removes the uppercase `E` forms.
        for input in [
            "1e", "1e-", "1e+20", "1.0e", "1.0e-", "1.0e+20", ".5", "-.5", "1.", "1.e5", "1..0",
            "1.0.0", "1e2e3", "1.0e2e3", "+1", "-", "--1",
        ] {
            assert!(
                from_str::<f64>(input).is_err(),
                "{input:?} should be rejected, got {:?}",
                from_str::<f64>(input)
            );
        }
    }

    #[test]
    fn test_float_roundtrip_bit_exact() {
        for original in [
            0.0,
            -0.0,
            1.0,
            -2.5,
            0.1,
            1e20,
            1e-7,
            f64::MIN_POSITIVE,
            f64::from_bits(1),
            f64::MAX,
            f64::MIN,
            std::f64::consts::PI,
        ] {
            let rison = crate::to_string(&original).unwrap();
            let back: f64 = from_str(&rison).unwrap_or_else(|e| {
                panic!("{original:e} serialized to {rison:?}, which failed: {e:?}")
            });
            assert_eq!(
                back.to_bits(),
                original.to_bits(),
                "{original:e} -> {rison:?} -> {back:e}"
            );
        }
    }

    #[test]
    fn test_negative_zero_keeps_sign() {
        // `-0.0` and `0.0` compare equal but are different numbers:
        // 1.0 / -0.0 is -inf. The sign bit has to survive the round trip.
        let from_float: f64 = from_str("-0.0").unwrap();
        assert!(from_float.is_sign_negative(), "-0.0 lost its sign");

        // `-0` is a legal rison number and takes the integer path.
        let from_int: f64 = from_str("-0").unwrap();
        assert!(from_int.is_sign_negative(), "-0 lost its sign");
    }

    #[test]
    fn test_integer_boundaries() {
        assert_eq!(from_str::<u64>("18446744073709551615").unwrap(), u64::MAX);
        assert_eq!(from_str::<i64>("-9223372036854775808").unwrap(), i64::MIN);

        // Above u64::MAX there is no integer type left; rison's only number type
        // is a double, so it should degrade to f64 rather than error.
        assert_bits("18446744073709551616", 18_446_744_073_709_551_616.0);

        // Beyond 2^53 consecutive integers are not representable, so these two
        // distinct literals must land on the same double.
        assert_bits("9007199254740993", 9_007_199_254_740_992.0);
    }

    #[test]
    fn test_generic_number_representations() {
        use crate::Number;

        for (input, expected) in [
            ("0", Number::from(0_u64)),
            ("42", Number::from(42_u64)),
            ("-7", Number::from(-7_i64)),
            ("18446744073709551615", Number::from(u64::MAX)),
            ("-9223372036854775808", Number::from(i64::MIN)),
            ("1.0", Number::from_f64(1.0).unwrap()),
            ("1e2", Number::from_f64(100.0).unwrap()),
            (
                "18446744073709551616",
                Number::from_f64(18_446_744_073_709_551_616.0).unwrap(),
            ),
            (
                "-9223372036854775809",
                Number::from_f64(-9_223_372_036_854_775_808.0).unwrap(),
            ),
        ] {
            assert_eq!(from_str::<Number>(input).unwrap(), expected, "{input:?}");
            assert_eq!(
                from_str::<Value>(input).unwrap(),
                Value::Number(expected),
                "{input:?}"
            );
        }
    }

    #[test]
    fn test_float_targets_accept_integer_tokens() {
        for input in ["0", "-0", "42", "-42", "18446744073709551616"] {
            assert_eq!(
                from_str::<f32>(input).unwrap().to_bits(),
                input.parse::<f32>().unwrap().to_bits(),
                "{input:?}"
            );
            assert_eq!(
                from_str::<f64>(input).unwrap().to_bits(),
                input.parse::<f64>().unwrap().to_bits(),
                "{input:?}"
            );
        }
    }

    #[test]
    fn test_number_scanner_preserves_delimiters() {
        for (input, is_float) in [
            ("42", false),
            ("-7", false),
            ("1.5", true),
            ("1e2", true),
            ("1.5e-2", true),
            ("1E2", true),
        ] {
            for delimiter in ["", ",", ")", ":"] {
                let source = format!("{input}{delimiter}");
                let mut deserializer = Deserializer::new(&source);
                let (token, token_is_float) = match deserializer.scan_number().unwrap() {
                    NumberToken::Integer(token) => (token, false),
                    NumberToken::Float(token) => (token, true),
                };

                assert_eq!((token, token_is_float), (input, is_float));
                assert_eq!(&source[deserializer.index..], delimiter);
            }
        }
    }

    #[test]
    fn test_number_scanner_rejects_malformed() {
        for input in [
            "", "-", "--1", ".5", "-.5", "1.", "1e", "1e-", "1.0e", "1.0e-", "1e+2", "1.2-3",
            "1.2e3e4", "1..2", "1.0.0", "1e2e3",
        ] {
            assert!(
                Deserializer::new(input).scan_number().is_err(),
                "{input:?} should not produce a number token"
            );
        }
    }

    #[test]
    fn test_float_underflow_rounds_to_zero() {
        assert_bits("1e-400", 0.0);
        assert_bits("-1e-400", -0.0);
        assert_eq!(
            from_str::<f32>("1e-50").unwrap().to_bits(),
            0.0f32.to_bits()
        );
    }

    #[test]
    fn test_float_overflow_is_an_error() {
        use crate::Number;

        let nines = format!("{}.0", "9".repeat(400));
        let long_integer = "9".repeat(400);
        for input in ["1e999", "-1e999", nines.as_str(), long_integer.as_str()] {
            for err in [
                from_str::<f64>(input).unwrap_err(),
                from_str::<Number>(input).unwrap_err(),
                from_str::<Value>(input).unwrap_err(),
            ] {
                assert_eq!(
                    err.to_string(),
                    "number out of range at offset 0",
                    "{input:?}"
                );
                assert!(err.is_data());
            }
        }
        assert!(from_str::<f32>("1e39").is_err());
        assert!(from_str::<Value>("(a:!(1,1e999))").is_err());
    }

    #[test]
    fn test_float_inside_structure() {
        // The scan has to stop at the delimiter and hand the cursor back intact.
        #[derive(Deserialize, Debug, PartialEq)]
        struct S {
            a: f64,
            b: f64,
            c: Vec<f64>,
        }
        let got: S = from_str("(a:1e20,b:-2.5e-7,c:!(5e-324,1,0.5))").unwrap();
        assert_eq!(got.a.to_bits(), 1e20f64.to_bits());
        assert_eq!(got.b.to_bits(), (-2.5e-7f64).to_bits());
        assert_eq!(got.c[0].to_bits(), f64::from_bits(1).to_bits());
        assert_eq!(got.c[1].to_bits(), 1.0f64.to_bits());
        assert_eq!(got.c[2].to_bits(), 0.5f64.to_bits());
    }

    #[test]
    fn test_nonfinite_is_null() {
        // rison has no syntax for inf or NaN, so the serializer collapses them
        // to `!n`. That is lossy but mandated; this pins the behaviour.
        assert_eq!(crate::to_string(&f64::INFINITY).unwrap(), "!n");
        assert_eq!(crate::to_string(&f64::NEG_INFINITY).unwrap(), "!n");
        assert_eq!(crate::to_string(&f64::NAN).unwrap(), "!n");
    }

    #[test]
    fn test_error_offsets_and_categories() {
        use crate::error::Category;

        for (input, offset, category, message) in [
            (
                "(a:1",
                4,
                Category::Eof,
                "unexpected end of input at offset 4",
            ),
            ("(a:1;", 4, Category::Syntax, "invalid number at offset 4"),
            (
                "'it!x'",
                4,
                Category::Syntax,
                "invalid escape `!x` at offset 4",
            ),
            (
                "!x",
                1,
                Category::Syntax,
                "unexpected character `x` at offset 1",
            ),
            (
                "!(1,2))",
                6,
                Category::Syntax,
                "trailing characters at offset 6",
            ),
            (
                "(a:1,)",
                5,
                Category::Syntax,
                "unexpected character `)` at offset 5",
            ),
        ] {
            let err = from_str::<Value>(input).unwrap_err();
            assert_eq!(err.offset(), Some(offset), "{input:?}");
            assert_eq!(err.classify(), category, "{input:?}");
            assert_eq!(err.to_string(), message, "{input:?}");
        }
    }

    #[test]
    fn test_type_mismatch_reports_invalid_type() {
        #[derive(Deserialize, Debug)]
        #[allow(dead_code)]
        struct S {
            a: u32,
            b: f64,
        }

        let err = from_str::<S>("(a:x,b:1)").unwrap_err();
        assert!(err.is_data());
        assert_eq!(
            err.to_string(),
            "invalid type: string \"x\", expected u32 at offset 4"
        );

        let err = from_str::<S>("(a:1,b:!t)").unwrap_err();
        assert_eq!(
            err.to_string(),
            "invalid type: boolean `true`, expected f64 at offset 9"
        );
    }

    #[test]
    fn test_container_mismatch_is_a_data_error() {
        use std::collections::BTreeMap;

        #[derive(Deserialize, Debug)]
        #[allow(dead_code)]
        struct S {
            a: u32,
        }

        fn message<T: Deserialize<'static> + std::fmt::Debug>(input: &'static str) -> String {
            let err = from_str::<T>(input).unwrap_err();
            assert!(err.is_data(), "{input:?}: {err}");
            err.to_string()
        }

        assert_eq!(
            message::<Vec<u32>>("5"),
            "invalid type: integer `5`, expected a sequence at offset 0"
        );
        assert_eq!(
            message::<Vec<u32>>("!n"),
            "invalid type: unit value, expected a sequence at offset 0"
        );
        assert_eq!(
            message::<(u32, u32)>("(a:1)"),
            "invalid type: map, expected a tuple of size 2 at offset 0"
        );
        assert_eq!(
            message::<BTreeMap<String, u32>>("!(1)"),
            "invalid type: sequence, expected a map at offset 0"
        );
        assert_eq!(
            message::<S>("x"),
            "invalid type: string \"x\", expected struct S at offset 0"
        );
        assert_eq!(
            message::<BTreeMap<String, Vec<u32>>>("(a:!t,b:!(1))"),
            "invalid type: boolean `true`, expected a sequence at offset 3"
        );
    }

    #[test]
    fn test_container_mismatch_keeps_syntax_errors() {
        // The value is both malformed and of the wrong type. The syntax error
        // is the one the caller has to fix first.
        for (input, message) in [
            ("", "unexpected end of input at offset 0"),
            ("!x", "unexpected character `x` at offset 1"),
            ("'a", "unexpected end of input at offset 2"),
            ("(a:1", "unexpected end of input at offset 4"),
            ("1x", "invalid number at offset 1"),
            ("!true", "trailing characters at offset 2"),
            ("'a'b", "trailing characters at offset 3"),
        ] {
            let err = from_str::<Vec<u32>>(input).unwrap_err();
            assert_eq!(err.to_string(), message, "{input:?}");
            assert!(!err.is_data(), "{input:?}");
        }
    }

    fn nested_arrays(depth: usize) -> String {
        format!("{}{}", "!(".repeat(depth), ")".repeat(depth))
    }

    #[test]
    fn test_recursion_limit() {
        use serde::de::IgnoredAny;

        let at_limit = nested_arrays(usize::from(RECURSION_LIMIT));
        assert!(from_str::<Value>(&at_limit).is_ok());
        assert!(from_str::<IgnoredAny>(&at_limit).is_ok());

        for depth in [usize::from(RECURSION_LIMIT) + 1, 100_000] {
            let input = nested_arrays(depth);
            for err in [
                from_str::<Value>(&input).unwrap_err(),
                from_str::<IgnoredAny>(&input).unwrap_err(),
            ] {
                assert_eq!(
                    err.to_string(),
                    "recursion limit exceeded at offset 256",
                    "depth {depth}"
                );
            }
        }

        let objects = format!("{}1{}", "(a:".repeat(100_000), ")".repeat(100_000));
        assert!(from_str::<IgnoredAny>(&objects).is_err());
    }

    #[test]
    fn test_recursion_limit_in_enums() {
        #[derive(Deserialize, Debug)]
        #[allow(dead_code)]
        enum E {
            A(Box<E>),
            B,
        }

        let input = format!("{}B{}", "(A:".repeat(100_000), ")".repeat(100_000));
        let err = from_str::<E>(&input).unwrap_err();
        assert_eq!(err.to_string(), "recursion limit exceeded at offset 384");
    }

    #[test]
    fn test_object_keys_are_strings() {
        use std::collections::{BTreeMap, HashMap};

        let value: Value = from_str("(1:a,-2:b,1.5:c,'x y':d,'it!'s':e)").unwrap();
        let Value::Object(map) = value else {
            panic!("expected object")
        };
        let keys: Vec<&str> = map.keys().map(String::as_str).collect();
        assert_eq!(keys, ["-2", "1", "1.5", "it's", "x y"]);

        let map: HashMap<String, u32> = from_str("(1:2)").unwrap();
        assert_eq!(map["1"], 2);

        let map: BTreeMap<i64, u32> = from_str("(1:2,-3:4,'5':6)").unwrap();
        assert_eq!(map, BTreeMap::from([(1, 2), (-3, 4), (5, 6)]));

        let map: BTreeMap<bool, u32> = from_str("(true:1,false:0)").unwrap();
        assert_eq!(map, BTreeMap::from([(true, 1), (false, 0)]));

        assert!(from_str::<BTreeMap<u32, u32>>("(a:1)").is_err());
        assert!(from_str::<BTreeMap<u8, u32>>("(300:1)").is_err());
        assert!(from_str::<BTreeMap<String, u32>>("(!t:1)").is_err());
    }

    #[test]
    fn test_object_keys_agree_with_value_path() {
        use std::collections::BTreeMap;

        let input = "(1:2,-3:4)";
        let direct: BTreeMap<i32, u32> = from_str(input).unwrap();
        let value: Value = from_str(input).unwrap();
        assert_eq!(
            crate::from_value::<BTreeMap<i32, u32>>(value.clone()).unwrap(),
            direct
        );
        assert_eq!(BTreeMap::<i32, u32>::deserialize(&value).unwrap(), direct);
    }

    #[derive(Serialize, Deserialize, Debug, PartialEq)]
    enum Shape {
        Unit,
        Empty(),
        Newtype(u32),
        Tuple(u32, u32),
        Struct { a: u32 },
    }

    /// Deserializes `input` directly, through an owned `Value` and through a
    /// borrowed `&Value`.
    fn all_paths<T>(input: &str) -> [std::result::Result<T, String>; 3]
    where
        T: serde::de::DeserializeOwned,
    {
        let value = from_str::<Value>(input).map_err(|e| e.to_string());
        [
            from_str::<T>(input).map_err(|e| e.to_string()),
            value
                .clone()
                .and_then(|v| crate::from_value::<T>(v).map_err(|e| e.to_string())),
            value.and_then(|v| T::deserialize(&v).map_err(|e| e.to_string())),
        ]
    }

    #[test]
    fn test_struct_from_array_paths_agree() {
        #[derive(Deserialize, Debug, PartialEq)]
        struct Point {
            x: i32,
            y: i32,
        }

        for (path, got) in all_paths::<Point>("!(1,-2)").into_iter().enumerate() {
            assert_eq!(got.unwrap(), Point { x: 1, y: -2 }, "via path {path}");
        }
        for input in ["!(1)", "!(1,2,3)", "!()"] {
            for (path, got) in all_paths::<Point>(input).into_iter().enumerate() {
                assert!(got.is_err(), "{input:?} via path {path} gave {got:?}");
            }
        }
    }

    #[test]
    fn test_surplus_entries_are_data_errors() {
        #[derive(Deserialize, Debug)]
        #[allow(dead_code)]
        struct Point {
            x: i32,
            y: i32,
        }

        fn check<T: serde::de::DeserializeOwned + std::fmt::Debug>(input: &str, message: &str) {
            let err = from_str::<T>(input).unwrap_err();
            assert_eq!(err.to_string(), message, "{input:?}");
            assert!(err.is_data(), "{input:?}");

            let value: Value = from_str(input).unwrap();
            let err = crate::from_value::<T>(value).unwrap_err();
            let (without_offset, _) = message.split_once(" at offset").unwrap();
            assert_eq!(err.to_string(), without_offset, "{input:?}");
        }

        let array = "expected fewer elements in array at offset";
        check::<(i32, i32)>("!(1,2,3)", &format!("invalid length 3, {array} 0"));
        check::<Point>("!(1,2,3,4)", &format!("invalid length 4, {array} 0"));
        check::<Vec<[u8; 1]>>("!(!(1),!(1,2))", &format!("invalid length 2, {array} 7"));
        check::<Shape>("(Tuple:!(1,2,3))", &format!("invalid length 3, {array} 7"));
        check::<Shape>("(Empty:!(1))", &format!("invalid length 1, {array} 7"));

        let object = "invalid value: map, expected map with a single key at offset";
        check::<Shape>("(Newtype:1,Unit:!n)", &format!("{object} 0"));
        check::<Shape>("()", &format!("{object} 0"));
        check::<Vec<Shape>>("!(Unit,())", &format!("{object} 7"));

        // A malformed tail is still a syntax error.
        for input in [
            "!(1,2,",
            "!(1,2,3",
            "!(1,2,)",
            "!(1,2,3x)",
            "!(1,2",
            "!(1,2,3)x",
        ] {
            assert!(
                !from_str::<(i32, i32)>(input).unwrap_err().is_data(),
                "{input:?}"
            );
        }
        for input in ["(Newtype:1,", "(Newtype:1,Unit)", "(Newtype:1", "(", "()x"] {
            assert!(
                !from_str::<Shape>(input).unwrap_err().is_data(),
                "{input:?}"
            );
        }
    }

    #[test]
    fn test_surplus_entries_at_the_nesting_limit() {
        #[derive(Deserialize, Debug)]
        #[allow(dead_code)]
        struct Nested {
            next: Option<Box<Nested>>,
            array: Option<[u8; 1]>,
            object: Option<FirstEntry>,
            variant: Option<Shape>,
        }

        // Reading the value again must not count its own level twice.
        for innermost in [
            "(array:!(1,2))",
            "(object:(a:1,b:2))",
            "(variant:(Newtype:1,Unit:!n))",
        ] {
            let depth = usize::from(RECURSION_LIMIT) - 2;
            let input = format!("{}{innermost}{}", "(next:".repeat(depth), ")".repeat(depth));
            let err = from_str::<Nested>(&input).unwrap_err();
            assert!(err.is_data(), "{innermost}: {err}");
        }
    }

    /// Reads one map entry and leaves the rest, as visitors for "a string or an
    /// enum" do.
    #[derive(Debug)]
    struct FirstEntry;

    impl<'de> Deserialize<'de> for FirstEntry {
        fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
        where
            D: serde::Deserializer<'de>,
        {
            struct FirstEntryVisitor;

            impl<'de> Visitor<'de> for FirstEntryVisitor {
                type Value = FirstEntry;

                fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                    f.write_str("a map")
                }

                fn visit_map<A>(self, mut map: A) -> std::result::Result<Self::Value, A::Error>
                where
                    A: MapAccess<'de>,
                {
                    map.next_entry::<String, u32>()?;
                    Ok(FirstEntry)
                }
            }

            deserializer.deserialize_map(FirstEntryVisitor)
        }
    }

    #[test]
    fn test_surplus_map_entries_are_data_errors() {
        let input = "(a:1,b:!n)";
        let message = "invalid length 2, expected fewer elements in map";

        let [direct, owned, borrowed] = all_paths::<FirstEntry>(input);
        assert_eq!(direct.unwrap_err(), format!("{message} at offset 0"));
        assert_eq!(owned.unwrap_err(), message);
        assert_eq!(borrowed.unwrap_err(), message);
        assert!(from_str::<FirstEntry>(input).unwrap_err().is_data());

        assert!(from_str::<FirstEntry>("(a:1)").is_ok());
        assert!(from_str::<FirstEntry>("(a:1,").unwrap_err().is_eof());
        assert!(from_str::<FirstEntry>("(a:1,b)").unwrap_err().is_syntax());
    }

    #[test]
    fn test_enum_paths_agree() {
        for (input, expected) in [
            ("Unit", Shape::Unit),
            ("'Unit'", Shape::Unit),
            ("(Unit:!n)", Shape::Unit),
            ("(Empty:!())", Shape::Empty()),
            ("(Newtype:1)", Shape::Newtype(1)),
            ("('Newtype':1)", Shape::Newtype(1)),
            ("(Tuple:!(1,2))", Shape::Tuple(1, 2)),
            ("(Struct:(a:1))", Shape::Struct { a: 1 }),
        ] {
            for (path, got) in all_paths::<Shape>(input).into_iter().enumerate() {
                assert_eq!(got.unwrap(), expected, "{input:?} via path {path}");
            }
        }
    }

    #[test]
    fn test_enum_rejects_malformed() {
        for input in [
            "Newtype",
            "Newtype:1",
            "(Unit)",
            "(Unit:1)",
            "(Newtype)",
            "(Newtype:1,Unit:!n)",
            "()",
            "Missing",
            "1",
            "!n",
        ] {
            for (path, got) in all_paths::<Shape>(input).into_iter().enumerate() {
                assert!(got.is_err(), "{input:?} via path {path} gave {got:?}");
            }
        }
    }

    #[test]
    fn test_enum_rejects_variant_index() {
        #[derive(Deserialize, Debug)]
        enum Level {
            Low,
            High,
        }

        for (input, message) in [
            ("1", "invalid type: integer `1`, expected string or map"),
            ("-1", "invalid type: integer `-1`, expected string or map"),
            (
                "1.5",
                "invalid type: floating point `1.5`, expected string or map",
            ),
            ("!t", "invalid type: boolean `true`, expected string or map"),
            ("!(Low)", "invalid type: sequence, expected string or map"),
        ] {
            let err = from_str::<Level>(input).unwrap_err();
            assert!(err.is_data());
            assert_eq!(err.to_string(), format!("{message} at offset 0"));

            let value: Value = from_str(input).unwrap();
            let err = crate::from_value::<Level>(value).unwrap_err();
            assert_eq!(err.to_string(), message);
        }
        assert!(from_str::<Level>("(1:!n)").is_err());
        assert!(from_str::<Vec<Level>>("!(Low,High)").is_ok());
    }

    #[test]
    fn test_field_identifier_rejects_integers() {
        // 0.2.0 read `42` as `Id(42)`, but only from text.
        #[derive(Deserialize, Debug, PartialEq)]
        #[serde(field_identifier)]
        enum Column {
            Name,
            Id(u64),
        }

        for got in all_paths::<Column>("Name") {
            assert_eq!(got.unwrap(), Column::Name);
        }
        for (path, got) in all_paths::<Column>("42").into_iter().enumerate() {
            assert!(got.is_err(), "via path {path} gave {got:?}");
        }
    }

    #[test]
    fn test_tagged_enum_rejects_variant_index() {
        #[derive(Deserialize, Debug, PartialEq)]
        #[serde(tag = "kind")]
        enum Internal {
            Low,
            High,
        }

        #[derive(Deserialize, Debug, PartialEq)]
        #[serde(tag = "kind", content = "data")]
        enum Adjacent {
            Low,
            High(u32),
        }

        for got in all_paths::<Internal>("(kind:High)") {
            assert_eq!(got.unwrap(), Internal::High);
        }
        for got in all_paths::<Adjacent>("!(High,7)") {
            assert_eq!(got.unwrap(), Adjacent::High(7));
        }

        for index in ["1", "-1"] {
            let input = format!("(kind:{index})");
            for (path, got) in all_paths::<Internal>(&input).into_iter().enumerate() {
                assert!(got.is_err(), "{input:?} via path {path} gave {got:?}");
            }

            let err = from_str::<Internal>(&input).unwrap_err();
            assert!(err.is_data(), "{input:?}");
            assert_eq!(
                err.to_string(),
                format!("invalid type: integer `{index}`, expected variant identifier at offset 6")
            );
        }
        for input in ["(kind:1,data:7)", "!(1,7)"] {
            for (path, got) in all_paths::<Adjacent>(input).into_iter().enumerate() {
                assert!(got.is_err(), "{input:?} via path {path} gave {got:?}");
            }
        }
    }

    #[test]
    fn test_enum_roundtrip_all_shapes() {
        for shape in [
            Shape::Unit,
            Shape::Empty(),
            Shape::Newtype(7),
            Shape::Tuple(1, 2),
            Shape::Struct { a: 3 },
        ] {
            let rison = crate::to_string(&shape).unwrap();
            for got in all_paths::<Shape>(&rison) {
                assert_eq!(got.unwrap(), shape, "{rison:?}");
            }
        }
    }

    #[test]
    fn test_128_bit_integers() {
        for value in [i128::MIN, -1, 0, i128::from(u64::MAX) + 1, i128::MAX] {
            let rison = crate::to_string(&value).unwrap();
            assert_eq!(rison, value.to_string());
            assert_eq!(from_str::<i128>(&rison).unwrap(), value);
        }
        for value in [0, u128::from(u64::MAX) + 1, u128::MAX] {
            let rison = crate::to_string(&value).unwrap();
            assert_eq!(from_str::<u128>(&rison).unwrap(), value);
        }
        for input in ["-1", "1", "18446744073709551615"] {
            let [direct, owned, borrowed] = all_paths::<i128>(input);
            assert_eq!(direct.unwrap(), input.parse::<i128>().unwrap());
            assert_eq!(owned.unwrap(), input.parse::<i128>().unwrap());
            assert_eq!(borrowed.unwrap(), input.parse::<i128>().unwrap());
        }

        assert!(from_str::<u128>("-1").is_err());
        assert!(from_str::<i128>("1.5").is_err());
        assert!(from_str::<i128>("x").is_err());
        let too_big = format!("{}0", u128::MAX);
        assert_eq!(
            from_str::<u128>(&too_big).unwrap_err().to_string(),
            "number out of range at offset 0"
        );
    }

    #[test]
    fn test_unquoted_strings_follow_id_rules() {
        for input in [
            "abc",
            "a-b",
            "a.b/c~d_e",
            "now-15m",
            "zażółć",
            "a%20b",
            "+x",
        ] {
            assert_eq!(from_str::<String>(input).unwrap(), input);
        }

        for (input, message) in [
            ("hello world", "trailing characters at offset 5"),
            ("*", "unexpected character `*` at offset 0"),
            ("logs-*", "trailing characters at offset 5"),
            ("a@b", "trailing characters at offset 1"),
            ("$x", "unexpected character `$` at offset 0"),
            (" a", "unexpected character ` ` at offset 0"),
        ] {
            let err = from_str::<String>(input).unwrap_err();
            assert_eq!(err.to_string(), message, "{input:?}");
        }

        assert!(from_str::<Value>("(a: 1)").is_err());
        assert!(from_str::<Value>("(a b:1)").is_err());
        assert_eq!(
            from_str::<Value>("(index:'logs-*',q:'a b')").unwrap(),
            from_str::<Value>("(q:'a b',index:'logs-*')").unwrap()
        );
    }

    #[test]
    fn test_roundtrip_nested() {
        #[derive(Serialize, Deserialize, Debug, PartialEq)]
        struct Inner {
            x: Vec<i32>,
        }
        #[derive(Serialize, Deserialize, Debug, PartialEq)]
        struct Outer {
            name: String,
            inner: Inner,
            flag: bool,
        }
        let original = Outer {
            name: "it's complex!".into(),
            inner: Inner { x: vec![-1, 0, 1] },
            flag: true,
        };
        let rison = crate::to_string(&original).unwrap();
        let back: Outer = from_str(&rison).unwrap();
        assert_eq!(original, back);
    }

    #[test]
    fn test_f32_rounds_to_nearest() {
        let rison: f32 = from_str("99.99999999999999").unwrap();
        assert_eq!(rison.to_bits(), 100.0f32.to_bits());
    }
}

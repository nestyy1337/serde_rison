//! # `serde_rison`
//!
//! A [serde](https://serde.rs) implementation for the
//! [RISON](https://github.com/Nanonid/rison) data format.
//!
//! RISON is a compact, URI-friendly alternative to JSON. It uses `()` instead
//! of `{}`, `!()` instead of `[]`, `!t`/`!f`/`!n` for booleans and null, and
//! supports unquoted strings where possible.
//!
//! ## Example
//!
//! ```
//! use serde::{Deserialize, Serialize};
//!
//! #[derive(Serialize, Deserialize, Debug, PartialEq)]
//! struct Person {
//!     name: String,
//!     age: u32,
//! }
//!
//! let person = Person {
//!     name: "John".into(),
//!     age: 30,
//! };
//!
//! // Serialize to RISON
//! let rison = serde_rison::to_string(&person).unwrap();
//! assert_eq!(rison, "(name:John,age:30)");
//!
//! // Deserialize from RISON
//! let back: Person = serde_rison::from_str(&rison).unwrap();
//! assert_eq!(person, back);
//! ```
//!
//! ## Features
//!
//! - `json` (off by default): conversions between [`Value`] and
//!   `serde_json::Value`, and between [`Number`] and `serde_json::Number`.
//!   Converting from serde_json uses `TryFrom`, because its numbers can be
//!   outside the `f64` range when its `arbitrary_precision` feature is on.

mod de;
mod error;
mod map_key;
mod number;
mod ser;
mod uri;
mod value;

pub use de::Deserializer;
pub use de::from_slice;
pub use de::from_str;
pub use de::{from_str_array, from_str_object};
pub use error::{Category, Error};
pub use number::Number;
pub use ser::Serializer;
pub use ser::to_string;
pub use ser::{to_string_array, to_string_object};
pub use uri::{quote, to_uri_string};
pub use value::Value;
pub use value::{from_value, to_value};

pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod test {
    use serde::{Deserialize, Serialize};

    #[derive(Serialize, Deserialize)]
    struct SomeStruct {
        a: i32,
        b: String,
        c: Vec<i32>,
    }

    #[test]
    fn printing_rison() {
        let some_struct = SomeStruct {
            a: 1,
            b: "!!".to_string(),
            c: vec![1, 2, 3],
        };
        let string = crate::to_string(&some_struct).unwrap();
        assert_eq!(string, "(a:1,b:'!!!!',c:!(1,2,3))");
    }

    #[test]
    fn parsing_rison() {
        let string = "(a:1,b:'!!',c:!(1,2,3))";
        let some_struct: SomeStruct = crate::from_str(string).unwrap();
        assert_eq!(some_struct.a, 1);
        assert_eq!(some_struct.b, "!");
        assert_eq!(some_struct.c, vec![1, 2, 3]);
    }
}

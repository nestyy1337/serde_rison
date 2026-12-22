use std::borrow::Cow;
use std::fmt::Write;

use serde::Serialize;

use crate::Result;

/// Percent-encodes RISON text for use in a URI query string or fragment.
///
/// [`to_string`](crate::to_string) output can contain characters with a
/// meaning of their own in a URI, such as `&` and `#`. A general-purpose
/// percent-encoder fixes that but also escapes the punctuation RISON is built
/// from. This leaves `!'():,*@$/` as they are, which RFC 3986 allows in a
/// query string and in a fragment.
///
/// Any percent-decoder reverses this.
///
/// ```
/// let rison = "(q:'a&b #1',size:10)";
/// assert_eq!(serde_rison::quote(rison), "(q:'a%26b%20%231',size:10)");
/// ```
#[must_use]
pub fn quote(rison: &str) -> Cow<'_, str> {
    if rison.bytes().all(is_uri_safe) {
        return Cow::Borrowed(rison);
    }

    let mut quoted = String::with_capacity(rison.len() * 2);
    for byte in rison.bytes() {
        if is_uri_safe(byte) {
            quoted.push(char::from(byte));
        } else {
            // `rison.quote` in the reference implementation writes a space as
            // `+`. Only form decoders read that back as a space, while every
            // percent-decoder understands `%20`.
            write!(quoted, "%{byte:02X}").expect("writing to a String cannot fail");
        }
    }
    Cow::Owned(quoted)
}

/// Serializes a value as RISON that can be placed in a URI query string or
/// fragment. Same as [`quote`] applied to [`to_string`](crate::to_string).
///
/// ```
/// let uri = format!("/search?q={}", serde_rison::to_uri_string("50% off").unwrap());
/// assert_eq!(uri, "/search?q='50%25%20off'");
/// ```
pub fn to_uri_string<T>(value: &T) -> Result<String>
where
    T: ?Sized + Serialize,
{
    let rison = crate::to_string(value)?;
    Ok(quote(&rison).into_owned())
}

/// The characters `rison.quote` leaves alone in the reference implementation,
/// except `~`. Browsers cut a fragment off at `:~:`, because it starts a
/// fragment directive.
fn is_uri_safe(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"-!*()_.',:@$/".contains(&byte)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_text_is_borrowed() {
        let rison = "(a:!(1,-2.5,!t,!n),b:'x!'y@z*$/_',c:())";
        assert!(matches!(quote(rison), Cow::Borrowed(s) if s == rison));
        assert_eq!(quote(""), "");
    }

    #[test]
    fn reserved_and_non_ascii_bytes_are_encoded() {
        assert_eq!(quote("'&#+%=?;\"'"), "'%26%23%2B%25%3D%3F%3B%22'");
        assert_eq!(quote("'a b\n\t\x7f'"), "'a%20b%0A%09%7F'");
        assert_eq!(quote("'#:~:text'"), "'%23:%7E:text'");
        assert_eq!(quote("'zażółć'"), "'za%C5%BC%C3%B3%C5%82%C4%87'");
    }
}

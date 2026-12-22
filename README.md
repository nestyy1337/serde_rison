# serde_rison

A [serde](https://serde.rs) implementation for the [RISON](https://github.com/Nanonid/rison) data format.

Heavily inspired by David Tolnay's [serde_json](https://github.com/serde-rs/json). RISON is structurally similar to JSON, so much of the architecture carries over. This was a quick project for company's needs so I'm not planning on implementing generic Serializer over W: io::Write + Formatter, although if there is need on our side I'll convert it.

## What's different from serde_json

- No `Writer` / `Formatter` abstraction: just a plain `to_string` / `from_str` / `from_slice` interface
- No `io::Write` support: serialization builds a `String` in memory
- No pretty-printing

## Usage

```rust
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Debug, PartialEq)]
struct Person {
    name: String,
    age: u32,
    active: bool,
}

let person = Person {
    name: "John".into(),
    age: 30,
    active: true,
};

// Serialize
let rison = serde_rison::to_string(&person).unwrap();
assert_eq!(rison, "(name:John,age:30,active:!t)");

// Deserialize
let back: Person = serde_rison::from_str(&rison).unwrap();
assert_eq!(person, back);
```

## Converting to and from serde_json

The `json` feature adds conversions between `serde_rison::Value` and `serde_json::Value`:

```toml
serde_rison = { version = "0.2", features = ["json"] }
serde_json = "1"
```

```rust
let value: serde_rison::Value = serde_rison::from_str("(name:John,ids:!(1,2))").unwrap();

let json = serde_json::Value::from(value);
assert_eq!(json, serde_json::json!({"name": "John", "ids": [1, 2]}));

// Fails only for numbers outside the f64 range.
let back = serde_rison::Value::try_from(json).unwrap();
assert_eq!(back.to_string(), "(ids:!(1,2),name:John)");
```

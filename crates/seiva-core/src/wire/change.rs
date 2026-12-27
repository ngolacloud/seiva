//! [`Change<T>`] — a field that an update may leave alone, clear or set (ADR 0065).

use std::fmt;
use std::marker::PhantomData;

use serde::de::{Deserialize, Deserializer, Visitor};
use serde::ser::{Error as _, Serialize, Serializer};

/// What an update does to one field. JSON tells a field left out from a `null`, and an
/// `Option<T>` loses the difference; this type keeps it.
///
/// | in the JSON | in Rust | meaning |
/// | --- | --- | --- |
/// | the field is left out | [`Keep`](Change::Keep) | leave it as it is |
/// | `"due": null` | [`Clear`](Change::Clear) | remove the value |
/// | `"due": "2027-01-31"` | [`Set`](Change::Set) | store this one |
///
/// The DTO needs `#[serde(default)]`, on the struct or on the field, and
/// `skip_serializing_if` on the field:
///
/// ```
/// use seiva_core::wire::Change;
/// use serde::{Deserialize, Serialize};
///
/// #[derive(Default, Deserialize, Serialize, seiva_core::WireSchema)]
/// #[serde(default)]
/// struct UpdateTask {
///     title: Option<String>, // may change, and cannot be cleared
///     #[serde(skip_serializing_if = "Change::is_keep")]
///     due: Change<String>, // may change, and may be cleared
/// }
///
/// let mut due = Some("2027-01-31".to_owned());
///
/// let update: UpdateTask = serde_json::from_str(r#"{"title":"x"}"#)?;
/// update.due.apply_to(&mut due);
/// assert_eq!(due.as_deref(), Some("2027-01-31"));
///
/// let update: UpdateTask = serde_json::from_str(r#"{"due":null}"#)?;
/// update.due.apply_to(&mut due);
/// assert_eq!(due, None);
/// # Ok::<(), serde_json::Error>(())
/// ```
///
/// A mistake never clears. Without `#[serde(default)]`, a field left out is the error
/// ``missing field `due` ``. A [`Keep`](Change::Keep) that was not skipped fails to
/// serialize, because written as `null` it would clear the value on the other side.
///
/// [`Set`](Change::Set) replaces the whole field, lists and nested objects included.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Change<T> {
    /// The field was left out: leave the value as it is.
    #[default]
    Keep,
    /// The field was `null`: remove the value.
    Clear,
    /// The field had a value: store it.
    Set(T),
}

impl<T> Change<T> {
    /// Whether the field was left out. For `skip_serializing_if`.
    #[must_use]
    pub const fn is_keep(&self) -> bool {
        matches!(self, Change::Keep)
    }

    /// The new value, if there is one: what [`Validate`](super::Validate) has to check.
    #[must_use]
    pub const fn value(&self) -> Option<&T> {
        match self {
            Change::Set(value) => Some(value),
            Change::Keep | Change::Clear => None,
        }
    }

    /// Applies the change to the current value.
    pub fn apply_to(self, current: &mut Option<T>) {
        match self {
            Change::Keep => {}
            Change::Clear => *current = None,
            Change::Set(value) => *current = Some(value),
        }
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Change<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Asking for an `Option` here would read a missing field as `null`: serde
        // answers `None` for one, and only for a type that asks for an `Option`. A
        // newtype gets the error `missing field`, and hands back the same deserializer,
        // so `T` still reads its own type (a `u128` or a newtype does not survive
        // `deserialize_any`).
        struct Present<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for Present<T> {
            type Value = Change<T>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a value or null")
            }

            fn visit_newtype_struct<D: Deserializer<'de>>(
                self,
                deserializer: D,
            ) -> Result<Self::Value, D::Error> {
                Ok(match Option::<T>::deserialize(deserializer)? {
                    Some(value) => Change::Set(value),
                    None => Change::Clear,
                })
            }
        }

        deserializer.deserialize_newtype_struct("Change", Present(PhantomData))
    }
}

impl<T: Serialize> Serialize for Change<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Change::Keep => Err(S::Error::custom(
                "a `Change::Keep` cannot be written: add \
                 `#[serde(skip_serializing_if = \"Change::is_keep\")]` to the field",
            )),
            Change::Clear => serializer.serialize_none(),
            Change::Set(value) => serializer.serialize_some(value),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Change::{self, Clear, Keep, Set};
    use crate::schema::WireSchema;
    use serde::de::DeserializeOwned;
    use serde::{Deserialize, Serialize};
    use serde_json::{json, Value};

    #[derive(Debug, Default, PartialEq, Deserialize, Serialize)]
    #[serde(default)]
    struct Dto<T> {
        #[serde(skip_serializing_if = "Change::is_keep")]
        field: Change<T>,
    }

    #[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
    struct Ref(String);

    #[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
    struct Address {
        city: String,
        zip: Option<String>,
    }

    #[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
    enum Plan {
        #[default]
        Free,
        Paid {
            seats: u128,
        },
    }

    /// Reads and writes the three states of a `Change<T>`, from text and from a `Value`.
    fn three_states<T>(value: T, wire: &str)
    where
        T: Clone + std::fmt::Debug + PartialEq + DeserializeOwned + Serialize + Default,
    {
        for (json, change) in [
            ("{}".to_owned(), Keep),
            (r#"{"field":null}"#.to_owned(), Clear),
            (format!(r#"{{"field":{wire}}}"#), Set(value)),
        ] {
            let dto = Dto { field: change };
            assert_eq!(
                serde_json::from_str::<Dto<T>>(&json).unwrap(),
                dto,
                "{json}"
            );
            assert_eq!(serde_json::to_string(&dto).unwrap(), json);
        }
    }

    #[test]
    fn each_kind_of_type_has_its_three_states() {
        three_states("2027-01-31".to_owned(), r#""2027-01-31""#);
        three_states(String::new(), r#""""#);
        three_states(-7_i64, "-7");
        three_states(1.5_f64, "1.5");
        three_states(false, "false");
        three_states(vec!["a".to_owned()], r#"["a"]"#);
        three_states(Vec::<u8>::new(), "[]");
        three_states(Ref("u-1".into()), r#""u-1""#);
        three_states(Plan::Free, r#""Free""#);
        let address = Address {
            city: "Luanda".into(),
            zip: None,
        };
        three_states(address, r#"{"city":"Luanda","zip":null}"#);
        // Above 2^64, where reading "any number" gives a rounded float.
        three_states(u128::MAX, &u128::MAX.to_string());
        let paid = format!(r#"{{"Paid":{{"seats":{}}}}}"#, u128::MAX);
        three_states(Plan::Paid { seats: u128::MAX }, &paid);
    }

    #[test]
    fn a_missing_field_without_a_default_is_an_error_and_never_clears() {
        #[derive(Debug, Deserialize)]
        #[allow(dead_code)]
        struct NoDefault {
            due: Change<String>,
        }
        let error = serde_json::from_str::<NoDefault>("{}").unwrap_err();
        assert!(error.to_string().contains("missing field `due`"), "{error}");
        let error = serde_json::from_value::<NoDefault>(json!({})).unwrap_err();
        assert!(error.to_string().contains("missing field `due`"), "{error}");
    }

    #[test]
    fn the_wrong_type_is_an_error_and_never_clears() {
        for wrong in [r#"{"field":"7"}"#, r#"{"field":{}}"#, r#"{"field":[]}"#] {
            assert!(serde_json::from_str::<Dto<u32>>(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn the_states_survive_a_flattened_struct() {
        #[derive(Debug, Deserialize)]
        struct Outer {
            id: u32,
            #[serde(flatten)]
            inner: Dto<Ref>,
        }
        for (json, change) in [
            (r#"{"id":1}"#, Keep),
            (r#"{"id":1,"field":null}"#, Clear),
            (r#"{"id":1,"field":"u-1"}"#, Set(Ref("u-1".into()))),
        ] {
            let outer: Outer = serde_json::from_str(json).unwrap();
            assert_eq!((outer.id, outer.inner.field), (1, change), "{json}");
        }
    }

    #[test]
    fn a_keep_that_was_not_skipped_is_not_written_as_null() {
        #[derive(Serialize)]
        struct Forgot {
            due: Change<String>,
        }
        let error = serde_json::to_string(&Forgot { due: Keep }).unwrap_err();
        assert!(error.to_string().contains("skip_serializing_if"), "{error}");
        assert!(serde_json::to_string(&Forgot { due: Clear }).is_ok());
    }

    #[test]
    fn a_change_is_applied_to_the_current_value() {
        for (change, after) in [(Keep, Some(1)), (Clear, None), (Set(2), Some(2))] {
            let mut current = Some(1);
            change.apply_to(&mut current);
            assert_eq!(current, after);
        }
        assert_eq!(Set(2).value(), Some(&2));
        assert_eq!((Keep::<u8>.value(), Clear::<u8>.value()), (None, None));
    }

    fn schema_of<T: WireSchema>() -> (Value, Value) {
        let schema = T::schema();
        (schema["properties"].clone(), schema["required"].clone())
    }

    #[test]
    fn the_schema_says_which_fields_accept_null() {
        #[derive(crate::WireSchema, Default, Serialize)]
        #[serde(default)]
        struct Update {
            title: Option<String>,
            #[serde(skip_serializing_if = "Change::is_keep")]
            due: Change<String>,
        }
        let (properties, required) = schema_of::<Update>();
        assert_eq!(properties["title"], json!({ "type": "string" }));
        let due = properties["due"]["anyOf"].as_array().unwrap();
        assert_eq!(due.len(), 2);
        assert_eq!(due[0], json!({ "type": "string" }));
        assert_eq!(due[1]["type"], "null");
        assert_eq!(required, Value::Null);
    }

    #[test]
    fn a_change_is_required_unless_reading_has_a_default() {
        /// `skip_serializing_if` is about writing: a request without `due` is refused.
        #[derive(crate::WireSchema, Serialize)]
        struct Mixed {
            #[serde(skip_serializing_if = "Change::is_keep")]
            due: Change<String>,
            #[serde(default, skip_serializing_if = "Change::is_keep")]
            note: crate::wire::Change<String>,
        }
        assert_eq!(schema_of::<Mixed>().1, json!(["due"]));
    }
}

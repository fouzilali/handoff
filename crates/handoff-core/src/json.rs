//! Strict JSON deserialization that rejects duplicate object keys (section 6).
//!
//! `serde_json` normally ignores duplicate unknown keys and lets `BTreeMap`
//! overwrite duplicate map keys. Section 6 requires every object that names the
//! same member twice to be rejected.

use std::collections::{BTreeMap, HashSet};
use std::fmt;

use serde::Deserialize;
use serde::de::{
    DeserializeSeed, Deserializer, EnumAccess, IgnoredAny, IntoDeserializer, MapAccess, SeqAccess,
    VariantAccess, Visitor,
};

/// Deserializes `T` while rejecting duplicate keys in every JSON object
/// encountered, including map fields, flattened structs, internally tagged
/// enums, and unknown/ignored nested objects.
pub(crate) fn deserialize_strict<'de, T, D>(deserializer: D) -> Result<T, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    T::deserialize(StrictDeserializer(deserializer))
}

/// Deserializes a `BTreeMap<K, V>` while rejecting duplicate JSON keys.
pub(crate) fn map_without_duplicates<'de, K, V, D>(
    deserializer: D,
) -> Result<BTreeMap<K, V>, D::Error>
where
    K: Ord + Deserialize<'de>,
    V: Deserialize<'de>,
    D: Deserializer<'de>,
{
    deserialize_strict(deserializer)
}

/// Deserializes an `Option<BTreeMap<K, V>>` while rejecting duplicate JSON keys.
pub(crate) fn option_map_without_duplicates<'de, K, V, D>(
    deserializer: D,
) -> Result<Option<BTreeMap<K, V>>, D::Error>
where
    K: Ord + Deserialize<'de>,
    V: Deserialize<'de>,
    D: Deserializer<'de>,
{
    deserialize_strict(deserializer)
}

struct StrictDeserializer<D>(D);

impl<'de, D: Deserializer<'de>> Deserializer<'de> for StrictDeserializer<D> {
    type Error = D::Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.0.deserialize_any(StrictVisitor(visitor))
    }

    fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.0.deserialize_bool(visitor)
    }

    fn deserialize_i8<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.0.deserialize_i8(visitor)
    }

    fn deserialize_i16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.0.deserialize_i16(visitor)
    }

    fn deserialize_i32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.0.deserialize_i32(visitor)
    }

    fn deserialize_i64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.0.deserialize_i64(visitor)
    }

    fn deserialize_i128<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.0.deserialize_i128(visitor)
    }

    fn deserialize_u8<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.0.deserialize_u8(visitor)
    }

    fn deserialize_u16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.0.deserialize_u16(visitor)
    }

    fn deserialize_u32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.0.deserialize_u32(visitor)
    }

    fn deserialize_u64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.0.deserialize_u64(visitor)
    }

    fn deserialize_u128<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.0.deserialize_u128(visitor)
    }

    fn deserialize_f32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.0.deserialize_f32(visitor)
    }

    fn deserialize_f64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.0.deserialize_f64(visitor)
    }

    fn deserialize_char<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.0.deserialize_char(visitor)
    }

    fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.0.deserialize_str(visitor)
    }

    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.0.deserialize_string(visitor)
    }

    fn deserialize_bytes<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.0.deserialize_bytes(visitor)
    }

    fn deserialize_byte_buf<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.0.deserialize_byte_buf(visitor)
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.0.deserialize_option(StrictVisitor(visitor))
    }

    fn deserialize_unit<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.0.deserialize_unit(visitor)
    }

    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.0.deserialize_unit_struct(name, visitor)
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.0
            .deserialize_newtype_struct(name, StrictVisitor(visitor))
    }

    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.0.deserialize_seq(StrictVisitor(visitor))
    }

    fn deserialize_tuple<V: Visitor<'de>>(
        self,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.0.deserialize_tuple(len, StrictVisitor(visitor))
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.0
            .deserialize_tuple_struct(name, len, StrictVisitor(visitor))
    }

    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.0.deserialize_map(StrictVisitor(visitor))
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.0
            .deserialize_struct(name, fields, StrictVisitor(visitor))
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        name: &'static str,
        variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.0
            .deserialize_enum(name, variants, StrictVisitor(visitor))
    }

    fn deserialize_identifier<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.0.deserialize_identifier(visitor)
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.0
            .deserialize_any(StrictVisitor(StrictIgnoredVisitor))?;
        visitor.visit_unit()
    }
}

struct StrictVisitor<V>(V);

impl<'de, V: Visitor<'de>> Visitor<'de> for StrictVisitor<V> {
    type Value = V::Value;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.expecting(formatter)
    }

    fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<Self::Value, E> {
        self.0.visit_bool(v)
    }

    fn visit_i8<E: serde::de::Error>(self, v: i8) -> Result<Self::Value, E> {
        self.0.visit_i8(v)
    }

    fn visit_i16<E: serde::de::Error>(self, v: i16) -> Result<Self::Value, E> {
        self.0.visit_i16(v)
    }

    fn visit_i32<E: serde::de::Error>(self, v: i32) -> Result<Self::Value, E> {
        self.0.visit_i32(v)
    }

    fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
        self.0.visit_i64(v)
    }

    fn visit_i128<E: serde::de::Error>(self, v: i128) -> Result<Self::Value, E> {
        self.0.visit_i128(v)
    }

    fn visit_u8<E: serde::de::Error>(self, v: u8) -> Result<Self::Value, E> {
        self.0.visit_u8(v)
    }

    fn visit_u16<E: serde::de::Error>(self, v: u16) -> Result<Self::Value, E> {
        self.0.visit_u16(v)
    }

    fn visit_u32<E: serde::de::Error>(self, v: u32) -> Result<Self::Value, E> {
        self.0.visit_u32(v)
    }

    fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
        self.0.visit_u64(v)
    }

    fn visit_u128<E: serde::de::Error>(self, v: u128) -> Result<Self::Value, E> {
        self.0.visit_u128(v)
    }

    fn visit_f32<E: serde::de::Error>(self, v: f32) -> Result<Self::Value, E> {
        self.0.visit_f32(v)
    }

    fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Self::Value, E> {
        self.0.visit_f64(v)
    }

    fn visit_char<E: serde::de::Error>(self, v: char) -> Result<Self::Value, E> {
        self.0.visit_char(v)
    }

    fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
        self.0.visit_str(v)
    }

    fn visit_borrowed_str<E: serde::de::Error>(self, v: &'de str) -> Result<Self::Value, E> {
        self.0.visit_borrowed_str(v)
    }

    fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
        self.0.visit_string(v)
    }

    fn visit_bytes<E: serde::de::Error>(self, v: &[u8]) -> Result<Self::Value, E> {
        self.0.visit_bytes(v)
    }

    fn visit_borrowed_bytes<E: serde::de::Error>(self, v: &'de [u8]) -> Result<Self::Value, E> {
        self.0.visit_borrowed_bytes(v)
    }

    fn visit_byte_buf<E: serde::de::Error>(self, v: Vec<u8>) -> Result<Self::Value, E> {
        self.0.visit_byte_buf(v)
    }

    fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
        self.0.visit_none()
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        self.0.visit_some(StrictDeserializer(deserializer))
    }

    fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
        self.0.visit_unit()
    }

    fn visit_newtype_struct<D: Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Self::Value, D::Error> {
        self.0
            .visit_newtype_struct(StrictDeserializer(deserializer))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Self::Value, A::Error> {
        self.0.visit_seq(StrictSeqAccess(seq))
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
        self.0.visit_map(StrictMapAccess::new(map))
    }

    fn visit_enum<A: EnumAccess<'de>>(self, data: A) -> Result<Self::Value, A::Error> {
        self.0.visit_enum(StrictEnumAccess(data))
    }
}

struct StrictSeqAccess<A>(A);

impl<'de, A: SeqAccess<'de>> SeqAccess<'de> for StrictSeqAccess<A> {
    type Error = A::Error;

    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, Self::Error> {
        self.0.next_element_seed(StrictSeed(seed))
    }

    fn size_hint(&self) -> Option<usize> {
        self.0.size_hint()
    }
}

struct StrictMapAccess<A> {
    map: A,
    seen: HashSet<String>,
}

impl<A> StrictMapAccess<A> {
    fn new(map: A) -> Self {
        Self {
            map,
            seen: HashSet::new(),
        }
    }
}

impl<'de, A: MapAccess<'de>> MapAccess<'de> for StrictMapAccess<A> {
    type Error = A::Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Self::Error> {
        self.map.next_key_seed(StrictKeySeed {
            seen: &mut self.seen,
            seed,
        })
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(
        &mut self,
        seed: V,
    ) -> Result<V::Value, Self::Error> {
        self.map.next_value_seed(StrictSeed(seed))
    }

    fn next_entry_seed<K: DeserializeSeed<'de>, V: DeserializeSeed<'de>>(
        &mut self,
        kseed: K,
        vseed: V,
    ) -> Result<Option<(K::Value, V::Value)>, Self::Error> {
        self.map.next_entry_seed(
            StrictKeySeed {
                seen: &mut self.seen,
                seed: kseed,
            },
            StrictSeed(vseed),
        )
    }

    fn size_hint(&self) -> Option<usize> {
        self.map.size_hint()
    }
}

struct StrictKeySeed<'a, K> {
    seen: &'a mut HashSet<String>,
    seed: K,
}

impl<'de, K: DeserializeSeed<'de>> DeserializeSeed<'de> for StrictKeySeed<'_, K> {
    type Value = K::Value;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        let key = String::deserialize(deserializer)?;
        if !self.seen.insert(key.clone()) {
            return Err(serde::de::Error::custom("duplicate key"));
        }
        self.seed.deserialize(key.into_deserializer())
    }
}

struct StrictSeed<S>(S);

impl<'de, S: DeserializeSeed<'de>> DeserializeSeed<'de> for StrictSeed<S> {
    type Value = S::Value;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        self.0.deserialize(StrictDeserializer(deserializer))
    }
}

struct StrictEnumAccess<A>(A);

impl<'de, A: EnumAccess<'de>> EnumAccess<'de> for StrictEnumAccess<A> {
    type Error = A::Error;
    type Variant = StrictVariantAccess<A::Variant>;

    fn variant_seed<V: DeserializeSeed<'de>>(
        self,
        seed: V,
    ) -> Result<(V::Value, Self::Variant), Self::Error> {
        let (value, variant) = self.0.variant_seed(seed)?;
        Ok((value, StrictVariantAccess(variant)))
    }
}

struct StrictVariantAccess<A>(A);

impl<'de, A: VariantAccess<'de>> VariantAccess<'de> for StrictVariantAccess<A> {
    type Error = A::Error;

    fn unit_variant(self) -> Result<(), Self::Error> {
        self.0.unit_variant()
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(
        self,
        seed: T,
    ) -> Result<T::Value, Self::Error> {
        self.0.newtype_variant_seed(StrictSeed(seed))
    }

    fn tuple_variant<V: Visitor<'de>>(
        self,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.0.tuple_variant(len, StrictVisitor(visitor))
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.0.struct_variant(fields, StrictVisitor(visitor))
    }
}

struct StrictIgnored;

impl<'de> Deserialize<'de> for StrictIgnored {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_ignored_any(IgnoredAny)?;
        Ok(Self)
    }
}

struct StrictIgnoredVisitor;

impl<'de> Visitor<'de> for StrictIgnoredVisitor {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("any JSON value")
    }

    fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<(), E> {
        Ok(())
    }

    fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<(), E> {
        Ok(())
    }

    fn visit_i128<E: serde::de::Error>(self, _: i128) -> Result<(), E> {
        Ok(())
    }

    fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<(), E> {
        Ok(())
    }

    fn visit_u128<E: serde::de::Error>(self, _: u128) -> Result<(), E> {
        Ok(())
    }

    fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<(), E> {
        Ok(())
    }

    fn visit_char<E: serde::de::Error>(self, _: char) -> Result<(), E> {
        Ok(())
    }

    fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<(), E> {
        Ok(())
    }

    fn visit_bytes<E: serde::de::Error>(self, _: &[u8]) -> Result<(), E> {
        Ok(())
    }

    fn visit_none<E: serde::de::Error>(self) -> Result<(), E> {
        Ok(())
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        StrictIgnored::deserialize(deserializer).map(|_| ())
    }

    fn visit_unit<E: serde::de::Error>(self) -> Result<(), E> {
        Ok(())
    }

    fn visit_newtype_struct<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        StrictIgnored::deserialize(deserializer).map(|_| ())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        while seq.next_element::<StrictIgnored>()?.is_some() {}
        Ok(())
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while map.next_entry::<String, StrictIgnored>()?.is_some() {}
        Ok(())
    }
}

/// Defines a struct or enum and implements `serde::Deserialize` using
/// [`deserialize_strict`] so duplicate JSON keys are always rejected.
macro_rules! strict_deserialize {
    (
        $(#[$($meta:tt)*])*
        $vis:vis struct $name:ident {
            $(
                $(#[$($fmeta:tt)*])*
                $fvis:vis $fname:ident : $ftype:ty
            ),* $(,)?
        }
    ) => {
        $(#[$($meta)*])*
        $vis struct $name {
            $(
                $(#[$($fmeta)*])*
                $fvis $fname : $ftype,
            )*
        }

        const _: () = {
            crate::json::__strict_raw_struct! {
                @filter [] [$(#[$($meta)*])*]
                $name {
                    $(
                        $(#[$($fmeta)*])*
                        $fname : $ftype,
                    )*
                }
            }
        };
    };
    (
        $(#[$($meta:tt)*])*
        $vis:vis enum $name:ident {
            $(
                $(#[$($vmeta:tt)*])*
                $vname:ident $( {
                    $(
                        $(#[$($fmeta:tt)*])*
                        $fname:ident : $ftype:ty
                    ),* $(,)?
                } )?
            ),* $(,)?
        }
    ) => {
        $(#[$($meta)*])*
        $vis enum $name {
            $(
                $(#[$($vmeta)*])*
                $vname $( {
                    $(
                        $(#[$($fmeta)*])*
                        $fname : $ftype,
                    )*
                } )?,
            )*
        }

        const _: () = {
            crate::json::__strict_raw_enum! {
                @filter [] [$(#[$($meta)*])*]
                $name {
                    $(
                        $(#[$($vmeta)*])*
                        $vname $( {
                            $(
                                $(#[$($fmeta)*])*
                                $fname : $ftype,
                            )*
                        } )?,
                    )*
                }
            }
        };
    };
}

macro_rules! __strict_raw_struct {
    (@filter [$($kept:tt)*] [#[serde($($s:tt)*)] $($rest:tt)*] $($tail:tt)*) => {
        crate::json::__strict_raw_struct! {
            @filter [$($kept)* #[serde($($s)*)]] [$($rest)*] $($tail)*
        }
    };
    (@filter [$($kept:tt)*] [#[$($drop:tt)*] $($rest:tt)*] $($tail:tt)*) => {
        crate::json::__strict_raw_struct! {
            @filter [$($kept)*] [$($rest)*] $($tail)*
        }
    };
    (@filter [$($kept:tt)*] [] $name:ident {
        $(
            $(#[$($fmeta:tt)*])*
            $fname:ident : $ftype:ty,
        )*
    }) => {
        #[derive(serde::Deserialize)]
        $($kept)*
        struct Raw {
            $(
                $(#[$($fmeta)*])*
                $fname : $ftype,
            )*
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(
                deserializer: D,
            ) -> std::result::Result<Self, D::Error> {
                let raw = crate::json::deserialize_strict::<Raw, D>(deserializer)?;
                Ok(Self {
                    $(
                        $fname: raw.$fname,
                    )*
                })
            }
        }
    };
}

macro_rules! __strict_raw_enum {
    (@filter [$($kept:tt)*] [#[serde($($s:tt)*)] $($rest:tt)*] $($tail:tt)*) => {
        crate::json::__strict_raw_enum! {
            @filter [$($kept)* #[serde($($s)*)]] [$($rest)*] $($tail)*
        }
    };
    (@filter [$($kept:tt)*] [#[$($drop:tt)*] $($rest:tt)*] $($tail:tt)*) => {
        crate::json::__strict_raw_enum! {
            @filter [$($kept)*] [$($rest)*] $($tail)*
        }
    };
    (@filter [$($kept:tt)*] [] $name:ident {
        $(
            $(#[$($vmeta:tt)*])*
            $vname:ident $( {
                $(
                    $(#[$($fmeta:tt)*])*
                    $fname:ident : $ftype:ty,
                )*
            } )?,
        )*
    }) => {
        #[derive(serde::Deserialize)]
        $($kept)*
        enum Raw {
            $(
                $(#[$($vmeta)*])*
                $vname $( {
                    $(
                        $(#[$($fmeta)*])*
                        $fname : $ftype,
                    )*
                } )?,
            )*
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(
                deserializer: D,
            ) -> std::result::Result<Self, D::Error> {
                let raw = crate::json::deserialize_strict::<Raw, D>(deserializer)?;
                Ok(match raw {
                    $(
                        Raw::$vname $( { $($fname),* } )? => Self::$vname $( { $($fname),* } )?,
                    )*
                })
            }
        }
    };
}

pub(crate) use {__strict_raw_enum, __strict_raw_struct, strict_deserialize};

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde::Serialize;

    strict_deserialize! {
        #[derive(Debug, PartialEq, Eq, Serialize)]
        struct Sample {
            id: String,
            #[serde(default)]
            note: Option<String>,
            #[serde(deserialize_with = "super::map_without_duplicates")]
            map: BTreeMap<String, u32>,
        }
    }

    strict_deserialize! {
        #[derive(Debug, PartialEq, Eq, Serialize)]
        struct Inner {
            x: u32,
        }
    }

    strict_deserialize! {
        #[derive(Debug, PartialEq, Eq, Serialize)]
        struct Flattened {
            outer: String,
            #[serde(flatten)]
            inner: Inner,
        }
    }

    strict_deserialize! {
        #[derive(Debug, PartialEq, Eq, Serialize)]
        #[serde(tag = "type", rename_all = "lowercase")]
        enum Tagged {
            One { val: u32 },
            Two,
        }
    }

    #[test]
    fn rejects_duplicate_known_unknown_nested_escaped_and_map_keys() {
        let valid = r#"{"id":"a","note":null,"map":{"k":1},"unknown":[1,{"ok":true}]}"#;
        let parsed: Sample = serde_json::from_str(valid).unwrap();
        assert_eq!(parsed.id, "a");

        for bad in [
            r#"{"id":"a","id":"b","map":{}}"#,
            r#"{"id":"a","\u0069d":"b","map":{}}"#,
            r#"{"id":"a","map":{},"extra":1,"extra":2}"#,
            r#"{"id":"a","map":{},"extra":{"a":1,"a":2}}"#,
            r#"{"id":"a","map":{},"extra":[{"a":1,"a":2}]}"#,
            r#"{"id":"a","map":{"k":1,"k":2}}"#,
        ] {
            assert!(serde_json::from_str::<Sample>(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn rejects_duplicate_keys_in_flattened_structs_and_tagged_enums() {
        assert_eq!(
            serde_json::from_str::<Flattened>(r#"{"outer":"o","x":1,"future":2}"#).unwrap(),
            Flattened {
                outer: "o".to_owned(),
                inner: Inner { x: 1 },
            }
        );
        for bad in [
            r#"{"outer":"o","outer":"p","x":1}"#,
            r#"{"outer":"o","x":1,"x":2}"#,
            r#"{"outer":"o","x":1,"extra":1,"extra":2}"#,
            r#"{"outer":"o","x":1,"extra":{"k":1,"k":2}}"#,
        ] {
            assert!(serde_json::from_str::<Flattened>(bad).is_err(), "{bad}");
        }

        assert_eq!(
            serde_json::from_str::<Tagged>(r#"{"type":"one","val":7,"future":true}"#).unwrap(),
            Tagged::One { val: 7 }
        );
        for bad in [
            r#"{"type":"one","type":"two","val":7}"#,
            r#"{"type":"one","val":7,"val":8}"#,
            r#"{"type":"one","val":7,"extra":1,"extra":2}"#,
            r#"{"type":"two","extra":{"a":1,"a":2}}"#,
        ] {
            assert!(serde_json::from_str::<Tagged>(bad).is_err(), "{bad}");
        }
    }
}

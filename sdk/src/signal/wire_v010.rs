use std::fmt;
use std::marker::PhantomData;

use serde::de::{self, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};

mod descriptor;
mod poll;

pub use descriptor::{Descriptor, Manifest};
pub use poll::{decode_answers, decode_needs, encode_answers, encode_needs};

pub const MAX_DESCRIPTOR_BYTES: usize = 64 * 1024;
pub const MAX_SETTINGS_BYTES: usize = 64 * 1024;
pub const MAX_MANIFEST_BYTES: usize = 8 * 1024;
pub const MAX_NEEDS_BYTES: usize = (4 * 1024 + 64) * 1024;
pub const MAX_ANSWER_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_NEEDS: usize = 4;
pub const MAX_HEADERS: usize = 32;
pub const MAX_SECRETS: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(transparent)]
struct Bounded<T, const N: usize>(Vec<T>);

impl<'de, T: Deserialize<'de>, const N: usize> Deserialize<'de> for Bounded<T, N> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct BoundedVisitor<T, const N: usize>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>, const N: usize> Visitor<'de> for BoundedVisitor<T, N> {
            type Value = Bounded<T, N>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(formatter, "a list of at most {N} items")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut items = Vec::new();
                for _ in 0..N {
                    let Some(item) = seq.next_element()? else { return Ok(Bounded(items)) };
                    items.push(item);
                }
                let _ = seq.next_element_seed(RefuseExtra::<N>)?;
                Ok(Bounded(items))
            }
        }

        deserializer.deserialize_seq(BoundedVisitor::<T, N>(PhantomData))
    }
}

struct RefuseExtra<const N: usize>;

impl<'de, const N: usize> de::DeserializeSeed<'de> for RefuseExtra<N> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, _: D) -> Result<(), D::Error> {
        Err(de::Error::custom(format_args!("more than {N} entries")))
    }
}

fn decode<T: de::DeserializeOwned>(json: &str, max_bytes: usize) -> Result<T, String> {
    if json.len() > max_bytes {
        return Err("signal component payload exceeds its byte limit".into());
    }
    serde_json::from_str(json).map_err(|error| error.to_string())
}

fn encode(value: &impl Serialize, max_bytes: usize) -> Result<String, String> {
    let json = serde_json::to_string(value).map_err(|error| error.to_string())?;
    if json.len() > max_bytes {
        return Err("signal component payload exceeds its byte limit".into());
    }
    Ok(json)
}

#[cfg(test)]
#[path = "wire_v010/limits_tests.rs"]
mod tests;

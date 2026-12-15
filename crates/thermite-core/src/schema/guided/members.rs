use std::borrow::Cow;
use std::collections::HashSet;
use std::fmt;

use serde::de::value::{BorrowedStrDeserializer, StringDeserializer};
use serde::de::{self, DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};

use super::{Guide, Guided, refused};
use crate::schema::{Field, Models, Presence};

struct GuidedSeed<'schema, S> {
    guide: Guide<'schema>,
    seed: S,
}

impl<'de, S: DeserializeSeed<'de>> DeserializeSeed<'de> for GuidedSeed<'_, S> {
    type Value = S::Value;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<S::Value, D::Error> {
        self.seed.deserialize(Guided {
            guide: self.guide,
            inner: deserializer,
        })
    }
}

pub(super) type Lengths = (Option<usize>, Option<usize>);

// whether `count` items or members are within the least and most allowed
fn within<E: de::Error>((minimum, maximum): Lengths, count: usize) -> Result<(), E> {
    if minimum.is_none_or(|minimum| count >= minimum)
        && maximum.is_none_or(|maximum| count <= maximum)
    {
        Ok(())
    } else {
        refused()
    }
}

// the elements of a list or set, each guided by the item schema
pub(super) struct Items<'schema, A> {
    guide: Guide<'schema>,
    sequence: A,
}

impl<'schema, A> Items<'schema, A> {
    pub(super) fn new(guide: Guide<'schema>, sequence: A) -> Self {
        Self { guide, sequence }
    }
}

// the elements of a sequence with a length constraint, counted apart so that one without reads no slower
pub(super) struct Counted<A> {
    sequence: A,
    count: usize,
}

impl<A> Counted<A> {
    pub(super) fn new(sequence: A) -> Self {
        Self { sequence, count: 0 }
    }

    pub(super) fn finish<E: de::Error>(&self, lengths: Lengths) -> Result<(), E> {
        within(lengths, self.count)
    }
}

impl<'de, A: SeqAccess<'de>> SeqAccess<'de> for Counted<A> {
    type Error = A::Error;

    fn next_element_seed<S: DeserializeSeed<'de>>(
        &mut self,
        seed: S,
    ) -> Result<Option<S::Value>, A::Error> {
        let element = self.sequence.next_element_seed(seed)?;
        self.count += usize::from(element.is_some());
        Ok(element)
    }

    fn size_hint(&self) -> Option<usize> {
        self.sequence.size_hint()
    }
}

impl<'de, A: SeqAccess<'de>> SeqAccess<'de> for Items<'_, A> {
    type Error = A::Error;

    fn next_element_seed<S: DeserializeSeed<'de>>(
        &mut self,
        seed: S,
    ) -> Result<Option<S::Value>, A::Error> {
        self.sequence.next_element_seed(GuidedSeed {
            guide: self.guide,
            seed,
        })
    }

    fn size_hint(&self) -> Option<usize> {
        self.sequence.size_hint()
    }
}

// the members of a map or an any value, each value guided by the value schema; a repeated key is refused, as validation refuses it
pub(super) struct Values<'de, 'schema, A> {
    guide: Guide<'schema>,
    map: A,
    keys: HashSet<Cow<'de, str>>,
}

impl<'schema, A> Values<'_, 'schema, A> {
    pub(super) fn new(guide: Guide<'schema>, map: A) -> Self {
        Self {
            guide,
            map,
            keys: HashSet::new(),
        }
    }

    pub(super) fn finish<E: de::Error>(&self, lengths: Lengths) -> Result<(), E> {
        within(lengths, self.keys.len())
    }
}

impl<'de, A: MapAccess<'de>> MapAccess<'de> for Values<'de, '_, A> {
    type Error = A::Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, A::Error> {
        let Some(key) = self.map.next_key_seed(KeySeed)? else {
            return Ok(None);
        };
        if !self.keys.insert(key.clone()) {
            return refused();
        }
        key_to(seed, key).map(Some)
    }

    fn next_value_seed<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Result<S::Value, A::Error> {
        self.map.next_value_seed(GuidedSeed {
            guide: self.guide,
            seed,
        })
    }

    fn size_hint(&self) -> Option<usize> {
        self.map.size_hint()
    }
}

// the members of an object, each guided by its field's schema: a key no field has or a repeated one is refused, and so is a missing required field
pub(super) struct Members<'schema, A> {
    fields: &'schema [Field],
    models: Models<'schema>,
    map: A,
    next: Option<&'schema Field>,
    seen: Seen,
}

impl<'schema, A> Members<'schema, A> {
    pub(super) fn new(fields: &'schema [Field], models: Models<'schema>, map: A) -> Self {
        Self {
            fields,
            models,
            map,
            next: None,
            seen: Seen::new(fields.len()),
        }
    }

    pub(super) fn finish<E: de::Error>(&self) -> Result<(), E> {
        // serde would read a missing `Option` as None, not as the default it was given
        let missing = self.fields.iter().enumerate().any(|(index, field)| {
            !self.seen.contains(index)
                && match &field.presence {
                    Presence::Required => true,
                    Presence::Nullable(default) => !default.is_null(),
                    Presence::Default(default) => field.schema.is_nullable() && !default.is_null(),
                    Presence::KeptMissing(_) => false,
                }
        });
        if missing { refused() } else { Ok(()) }
    }
}

impl<'de, A: MapAccess<'de>> MapAccess<'de> for Members<'_, A> {
    type Error = A::Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, A::Error> {
        let Some(key) = self.map.next_key_seed(KeySeed)? else {
            return Ok(None);
        };
        let Some(index) = self.fields.iter().position(|field| field.name() == key) else {
            return refused();
        };
        if !self.seen.insert(index) {
            return refused();
        }
        self.next = self.fields.get(index);
        key_to(seed, key).map(Some)
    }

    fn next_value_seed<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Result<S::Value, A::Error> {
        let Some(field) = self.next.take() else {
            return refused();
        };
        let nullable = matches!(
            field.presence,
            Presence::Nullable(_) | Presence::KeptMissing(_)
        );
        let guide = Guide::new(&field.schema, nullable, self.models);
        self.map.next_value_seed(GuidedSeed { guide, seed })
    }

    fn size_hint(&self) -> Option<usize> {
        self.map.size_hint()
    }
}

// the fields an object has given, as bits while they fit in one word
enum Seen {
    Few(u64),
    Many(Vec<bool>),
}

impl Seen {
    fn new(fields: usize) -> Self {
        if fields <= 64 {
            Self::Few(0)
        } else {
            Self::Many(vec![false; fields])
        }
    }

    // false when the field was already seen
    fn insert(&mut self, index: usize) -> bool {
        match self {
            Self::Few(bits) => {
                let bit = 1 << index;
                let new = *bits & bit == 0;
                *bits |= bit;
                new
            }
            Self::Many(seen) => seen
                .get_mut(index)
                .is_some_and(|seen| !std::mem::replace(seen, true)),
        }
    }

    fn contains(&self, index: usize) -> bool {
        match self {
            Self::Few(bits) => bits & (1 << index) != 0,
            Self::Many(seen) => seen.get(index).copied().unwrap_or(false),
        }
    }
}

// the key, handed to the type as the text it is
fn key_to<'de, K: DeserializeSeed<'de>, E: de::Error>(
    seed: K,
    key: Cow<'de, str>,
) -> Result<K::Value, E> {
    match key {
        Cow::Borrowed(key) => seed.deserialize(BorrowedStrDeserializer::new(key)),
        Cow::Owned(key) => seed.deserialize(StringDeserializer::new(key)),
    }
}

// a key read as text, borrowed from the body unless serde_json copied it
struct KeySeed;

impl<'de> DeserializeSeed<'de> for KeySeed {
    type Value = Cow<'de, str>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_str(KeyText)
    }
}

struct KeyText;

impl<'de> Visitor<'de> for KeyText {
    type Value = Cow<'de, str>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a key")
    }

    fn visit_str<E: de::Error>(self, key: &str) -> Result<Self::Value, E> {
        Ok(Cow::Owned(key.to_owned()))
    }

    fn visit_borrowed_str<E: de::Error>(self, key: &'de str) -> Result<Self::Value, E> {
        Ok(Cow::Borrowed(key))
    }
}

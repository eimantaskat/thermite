use std::borrow::Cow;
use std::collections::HashSet;
use std::ops::Deref;

use crate::parse::{EncodingError, percent_decode};
use crate::route_error::RouteError;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct PathParameters<'pattern, 'path>(Vec<(&'pattern str, Cow<'path, str>)>);

impl PathParameters<'_, '_> {
    pub(crate) fn get(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(parameter, _)| *parameter == name)
            .map(|(_, value)| value.as_ref())
    }

    #[cfg(test)]
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().map(|(name, value)| (*name, value.as_ref()))
    }

    #[cfg(test)]
    pub(crate) fn from_pairs<'pattern>(
        pairs: impl IntoIterator<Item = (&'pattern str, &'pattern str)>,
    ) -> PathParameters<'pattern, 'pattern> {
        PathParameters(
            pairs
                .into_iter()
                .map(|(name, value)| (name, Cow::Borrowed(value)))
                .collect(),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Segment {
    Literal(String),
    Parameter(String),
}

impl Segment {
    fn parse(path: &str, text: &str) -> Result<Self, RouteError> {
        if !text.contains(['{', '}']) {
            // request segments are compared decoded, so a literal written in URL form must be too
            return percent_decode(text)
                .map(|literal| Self::Literal(literal.into_owned()))
                .map_err(|_| RouteError::InvalidPercentEncoding {
                    path: path.to_owned(),
                    segment: text.to_owned(),
                });
        }
        text.strip_prefix('{')
            .and_then(|rest| rest.strip_suffix('}'))
            .filter(|name| is_identifier(name))
            .map(|name| Self::Parameter(name.to_owned()))
            .ok_or_else(|| RouteError::InvalidParameter {
                path: path.to_owned(),
                segment: text.to_owned(),
            })
    }

    fn parameter_name(&self) -> Option<&str> {
        match self {
            Self::Literal(_) => None,
            Self::Parameter(name) => Some(name),
        }
    }
}

fn is_identifier(name: &str) -> bool {
    let mut characters = name.chars();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PathPattern {
    path: String,
    segments: Vec<Segment>,
}

impl PathPattern {
    pub(crate) fn parse(path: &str) -> Result<Self, RouteError> {
        let Some(rest) = path.strip_prefix('/') else {
            return Err(RouteError::MissingLeadingSlash {
                path: path.to_owned(),
            });
        };
        let segments = rest
            .split('/')
            .map(|text| Segment::parse(path, text))
            .collect::<Result<Vec<_>, _>>()?;

        let mut seen = HashSet::new();
        if let Some(duplicate) = segments
            .iter()
            .filter_map(Segment::parameter_name)
            .find(|name| !seen.insert(*name))
        {
            return Err(RouteError::DuplicateParameter {
                path: path.to_owned(),
                name: duplicate.to_owned(),
            });
        }

        Ok(Self {
            path: path.to_owned(),
            segments,
        })
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.path
    }

    pub(crate) fn has_parameter(&self, name: &str) -> bool {
        self.parameter_names().any(|parameter| parameter == name)
    }

    pub(crate) fn parameter_names(&self) -> impl Iterator<Item = &str> {
        self.segments.iter().filter_map(Segment::parameter_name)
    }

    pub(crate) fn segments(&self) -> &[Segment] {
        &self.segments
    }

    pub(crate) fn parameters<'path>(
        &self,
        segments: &[Cow<'path, str>],
    ) -> PathParameters<'_, 'path> {
        PathParameters(
            self.segments
                .iter()
                .zip(segments)
                .filter_map(|(pattern, value)| {
                    pattern.parameter_name().map(|name| (name, value.clone()))
                })
                .collect(),
        )
    }
}

const INLINE_SEGMENTS: usize = 8;

// a request path's segments, decoded once on dispatch for the routes, the mounts and the path parameters
#[derive(Debug)]
pub(crate) enum Segments<'path> {
    // most paths are this short, so a request allocates nothing for them
    Inline {
        segments: [Cow<'path, str>; INLINE_SEGMENTS],
        len: usize,
    },
    Spilled(Vec<Cow<'path, str>>),
}

impl<'path> Deref for Segments<'path> {
    type Target = [Cow<'path, str>];

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Inline { segments, len } => segments.get(..*len).unwrap_or_default(),
            Self::Spilled(segments) => segments,
        }
    }
}

// splitting before decoding keeps an encoded `%2F` inside its segment
pub(crate) fn decode_segments(path: &str) -> Result<Segments<'_>, EncodingError> {
    let mut parts = path.strip_prefix('/').unwrap_or(path).split('/');
    let mut segments: [Cow<'_, str>; INLINE_SEGMENTS] = Default::default();
    let mut len = 0;
    while let Some(part) = parts.next() {
        let decoded = percent_decode(part)?;
        let Some(slot) = segments.get_mut(len) else {
            let mut spilled = Vec::with_capacity(2 * INLINE_SEGMENTS);
            spilled.extend(segments);
            spilled.push(decoded);
            for part in parts {
                spilled.push(percent_decode(part)?);
            }
            return Ok(Segments::Spilled(spilled));
        };
        *slot = decoded;
        len += 1;
    }
    Ok(Segments::Inline { segments, len })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn rejects_a_path_without_a_leading_slash() {
        assert_eq!(
            PathPattern::parse("items"),
            Err(RouteError::MissingLeadingSlash {
                path: "items".to_owned()
            })
        );
    }

    #[test]
    fn rejects_malformed_parameter_segments() {
        for segment in ["{}", "{id", "id}", "item-{id}", "{1id}", "{id-x}", "{{id}}"] {
            let path = format!("/items/{segment}");
            assert_eq!(
                PathPattern::parse(&path),
                Err(RouteError::InvalidParameter {
                    path: path.clone(),
                    segment: segment.to_owned()
                }),
                "accepted {path}"
            );
        }
    }

    #[test]
    fn rejects_a_parameter_used_twice() {
        assert_eq!(
            PathPattern::parse("/{id}/items/{id}"),
            Err(RouteError::DuplicateParameter {
                path: "/{id}/items/{id}".to_owned(),
                name: "id".to_owned()
            })
        );
    }

    #[test]
    fn rejects_a_literal_with_an_invalid_percent_escape() {
        for segment in ["100%", "%zz", "caf%E9"] {
            let path = format!("/items/{segment}");
            assert_eq!(
                PathPattern::parse(&path),
                Err(RouteError::InvalidPercentEncoding {
                    path: path.clone(),
                    segment: segment.to_owned()
                }),
                "accepted {path}"
            );
        }
    }

    #[test]
    fn decodes_each_segment_after_splitting() {
        assert_eq!(
            decode_segments("/a%2Fb/caf%C3%A9/").map(|segments| segments.to_vec()),
            Ok(vec![
                Cow::Borrowed("a/b"),
                Cow::Borrowed("café"),
                Cow::Borrowed("")
            ])
        );
        assert_eq!(
            decode_segments("/a/%zz").map(|segments| segments.to_vec()),
            Err(EncodingError::InvalidEscape)
        );
        assert_eq!(
            decode_segments("/%FF/a").map(|segments| segments.to_vec()),
            Err(EncodingError::InvalidUtf8)
        );
    }

    #[test]
    fn keeps_every_segment_of_a_path_at_and_past_the_inline_count() {
        for count in [
            1,
            INLINE_SEGMENTS - 1,
            INLINE_SEGMENTS,
            INLINE_SEGMENTS + 1,
            40,
        ] {
            let names: Vec<String> = (0..count).map(|i| format!("s{i}")).collect();
            let path = format!("/{}", names.join("/"));

            let segments = decode_segments(&path).unwrap();

            assert_eq!(segments.to_vec(), names, "{count} segments");
            assert_eq!(
                matches!(segments, Segments::Spilled(_)),
                count > INLINE_SEGMENTS,
                "{count} segments"
            );
        }
    }

    #[test]
    fn refuses_a_bad_escape_past_the_inline_count() {
        let path = format!("{}/%zz", "/a".repeat(INLINE_SEGMENTS + 2));

        assert_eq!(
            decode_segments(&path).map(|segments| segments.len()),
            Err(EncodingError::InvalidEscape)
        );
    }

    proptest! {
        #[test]
        fn parsing_any_path_returns_without_panicking(path in "/[a-z{}/_0-9]*") {
            let _ = PathPattern::parse(&path);
        }

        #[test]
        fn decodes_as_splitting_then_decoding_each_segment_does(
            segments in prop::collection::vec("([a-z0-9]|%[0-9A-Fa-f]{2}|%[g-z]|%C3%A9|%FF){0,3}", 1..=3 * INLINE_SEGMENTS),
        ) {
            let path = format!("/{}", segments.join("/"));
            let expected: Result<Vec<Cow<'_, str>>, EncodingError> =
                segments.iter().map(|segment| percent_decode(segment)).collect();

            prop_assert_eq!(decode_segments(&path).map(|decoded| decoded.to_vec()), expected);
        }
    }
}

use std::borrow::Cow;

use super::percent::percent_decode;

// the decoded name and value pairs of a query string or urlencoded form, in order
pub(crate) type Pairs<'text> = Vec<(Cow<'text, str>, Cow<'text, str>)>;

// a query string or urlencoded form with more pairs than its limit
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TooManyPairs;

// like Starlette's parse_qsl with keep_blank_values: `+` is a space and `name` alone has an empty value
pub(crate) fn query_pairs(query: &str) -> impl Iterator<Item = (Cow<'_, str>, Cow<'_, str>)> {
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            (decode_component(name), decode_component(value))
        })
}

// decodes at most one pair past the limit before refusing
pub(crate) fn parse_query(query: &str, limit: usize) -> Result<Pairs<'_>, TooManyPairs> {
    let mut pairs = Vec::new();
    for pair in query_pairs(query) {
        if pairs.len() == limit {
            return Err(TooManyPairs);
        }
        pairs.push(pair);
    }
    Ok(pairs)
}

fn decode_component(text: &str) -> Cow<'_, str> {
    if text.contains('+') {
        Cow::Owned(percent_decode(&text.replace('+', " ")).into_owned())
    } else {
        percent_decode(text)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::parse::encode_every_byte;

    fn pairs(query: &str) -> Vec<(String, String)> {
        parse_query(query, usize::MAX)
            .unwrap()
            .into_iter()
            .map(|(name, value)| (name.into_owned(), value.into_owned()))
            .collect()
    }

    fn pair(name: &str, value: &str) -> (String, String) {
        (name.to_owned(), value.to_owned())
    }

    #[test]
    fn splits_pairs_in_order_and_keeps_repeated_names() {
        assert_eq!(
            pairs("tag=a&limit=5&tag=b"),
            [pair("tag", "a"), pair("limit", "5"), pair("tag", "b")]
        );
    }

    #[test]
    fn decodes_plus_signs_and_escapes() {
        assert_eq!(
            pairs("q=hot+iron%2Brust&caf%C3%A9=%3D"),
            [pair("q", "hot iron+rust"), pair("café", "=")]
        );
    }

    #[test]
    fn keeps_blank_values_and_skips_empty_pairs() {
        assert_eq!(
            pairs("a=&b&&c=1=2"),
            [pair("a", ""), pair("b", ""), pair("c", "1=2")]
        );
        assert_eq!(pairs(""), Vec::<(String, String)>::new());
    }

    #[test]
    fn refuses_more_pairs_than_its_limit_without_counting_empty_ones() {
        assert_eq!(parse_query("a=1&&b&c=", 3).unwrap().len(), 3);
        assert_eq!(parse_query("a=1&b&c=&d", 3), Err(TooManyPairs));
        assert_eq!(parse_query("", 0), Ok(Vec::new()));
        assert_eq!(parse_query("a", 0), Err(TooManyPairs));
    }

    proptest! {
        #[test]
        fn encoded_names_and_values_come_back_unchanged(name in ".+", value in ".*") {
            let query = format!("{}={}", encode_every_byte(&name), encode_every_byte(&value));

            prop_assert_eq!(pairs(&query), [(name, value)]);
        }
    }
}

#[cfg(feature = "regex")]
use regex::Regex;

// the characters the regex crate's `escape` escapes, so an exact pattern documents as it would
const META_CHARACTERS: &str = r"\.+*?()|[]{}^$#&-~";

// a pattern a string must match, compared by the text the docs show
#[derive(Debug, Clone)]
pub(super) struct Pattern {
    source: String,
    matcher: Matcher,
}

#[derive(Debug, Clone)]
enum Matcher {
    Exact(String),
    #[cfg(feature = "regex")]
    Compiled(Regex),
    #[cfg(feature = "regex")]
    Invalid(regex::Error),
    #[cfg(not(feature = "regex"))]
    NeedsRegex,
}

impl Pattern {
    pub(super) fn new(source: String) -> Self {
        #[cfg(feature = "regex")]
        let matcher = match Regex::new(&source) {
            Ok(regex) => Matcher::Compiled(regex),
            Err(error) => Matcher::Invalid(error),
        };
        #[cfg(not(feature = "regex"))]
        let matcher = Matcher::NeedsRegex;
        Self { source, matcher }
    }

    pub(super) fn exact(text: String) -> Self {
        Self {
            source: format!("^{}$", escape(&text)),
            matcher: Matcher::Exact(text),
        }
    }

    pub(super) fn source(&self) -> &str {
        &self.source
    }

    // why the pattern cannot be used, found when the route is added
    pub(super) fn problem(&self) -> Option<String> {
        match &self.matcher {
            Matcher::Exact(_) => None,
            #[cfg(feature = "regex")]
            Matcher::Compiled(_) => None,
            #[cfg(feature = "regex")]
            Matcher::Invalid(error) => Some(format!("is not a valid regular expression: {error}")),
            #[cfg(not(feature = "regex"))]
            Matcher::NeedsRegex => Some("needs the `regex` feature".to_owned()),
        }
    }

    // a pattern with a problem never reaches validation, as its route is refused
    pub(super) fn refuses(&self, text: &str) -> bool {
        match &self.matcher {
            Matcher::Exact(exact) => text != exact,
            #[cfg(feature = "regex")]
            Matcher::Compiled(regex) => !regex.is_match(text),
            #[cfg(feature = "regex")]
            Matcher::Invalid(_) => false,
            #[cfg(not(feature = "regex"))]
            Matcher::NeedsRegex => false,
        }
    }
}

impl PartialEq for Pattern {
    fn eq(&self, other: &Self) -> bool {
        self.source == other.source
    }
}

impl Eq for Pattern {}

fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if META_CHARACTERS.contains(character) {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "regex")]
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn an_exact_pattern_documents_its_text_escaped_and_anchored() {
        assert_eq!(Pattern::exact("password".to_owned()).source(), "^password$");
        assert_eq!(
            Pattern::exact(r"a.b+\c-~".to_owned()).source(),
            r"^a\.b\+\\c\-\~$"
        );
    }

    #[test]
    fn an_exact_pattern_refuses_anything_but_its_text() {
        let pattern = Pattern::exact("password".to_owned());

        assert!(!pattern.refuses("password"));
        assert!(pattern.refuses("Password"));
        assert!(pattern.refuses("password\n"));
        assert!(pattern.refuses(""));
        assert_eq!(pattern.problem(), None);
    }

    #[test]
    fn patterns_are_equal_when_they_document_alike() {
        assert_eq!(
            Pattern::exact("a".to_owned()),
            Pattern::new("^a$".to_owned())
        );
        assert_ne!(Pattern::exact("a".to_owned()), Pattern::new("a".to_owned()));
    }

    #[cfg(feature = "regex")]
    #[test]
    fn a_pattern_that_does_not_compile_refuses_nothing_as_its_route_is_refused() {
        let pattern = Pattern::new("(".to_owned());

        assert!(!pattern.refuses("anything"));
        assert!(
            pattern
                .problem()
                .is_some_and(|problem| problem.starts_with("is not a valid regular expression"))
        );
    }

    #[cfg(not(feature = "regex"))]
    #[test]
    fn a_pattern_needs_the_regex_feature() {
        let pattern = Pattern::new("^a$".to_owned());

        assert_eq!(
            pattern.problem().as_deref(),
            Some("needs the `regex` feature")
        );
        assert!(!pattern.refuses("b"));
    }

    #[cfg(feature = "regex")]
    proptest! {
        #[test]
        fn an_exact_pattern_matches_as_the_regex_it_documents(
            text in "\\PC{0,8}",
            other in "\\PC{0,8}",
        ) {
            let exact = Pattern::exact(text.clone());
            let regex = Pattern::new(exact.source().to_owned());

            prop_assert_eq!(exact.source(), format!("^{}$", regex::escape(&text)));
            prop_assert_eq!(regex.problem(), None);
            prop_assert!(!regex.refuses(&text));
            prop_assert_eq!(exact.refuses(&other), regex.refuses(&other));
        }
    }
}

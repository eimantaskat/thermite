use syn::{Attribute, Expr, ExprLit, Lit, Meta, MetaNameValue};

use crate::attributes_named;

// the text of the doc comment as rustdoc shows it: unindented, without the blank lines around it
pub(crate) fn doc_comment(attributes: &[Attribute]) -> Option<String> {
    let texts: Vec<String> = attributes_named(attributes, "doc")
        .filter_map(|attribute| match &attribute.meta {
            Meta::NameValue(MetaNameValue {
                value:
                    Expr::Lit(ExprLit {
                        lit: Lit::Str(text),
                        ..
                    }),
                ..
            }) => Some(text.value()),
            _ => None,
        })
        .collect();
    let lines: Vec<&str> = texts.iter().flat_map(|text| without_stars(text)).collect();
    let indent = |line: &str| line.len() - line.trim_start().len();
    let common = lines
        .iter()
        .filter(|line| !line.trim().is_empty())
        .map(|line| indent(line))
        .min()?;
    let unindented: Vec<&str> = lines
        .iter()
        .map(|line| line.get(common..).unwrap_or_else(|| line.trim_start()))
        .skip_while(|line| line.trim().is_empty())
        .collect();
    Some(unindented.join("\n").trim_end().to_owned())
}

// the lines of one doc text, a `/** */` comment's without the column of `*` rustdoc removes
fn without_stars(text: &str) -> Vec<&str> {
    // split rather than lines, so the empty text of a blank `///` line stays a line
    let lines: Vec<&str> = text
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect();
    if lines.len() < 2 {
        return lines;
    }
    // a first and a last line of stars only, as `/***` and `**/` leave, frame the comment
    let stars_only = |line: &str| line.chars().all(|character| character == '*');
    let start = usize::from(stars_only(lines[0]));
    let mut end = lines.len();
    if end > start && !lines[end - 1].is_empty() && stars_only(lines[end - 1]) {
        end -= 1;
    }
    let lines = &lines[start..end];
    let Some(margin) = star_margin(lines) else {
        return lines.to_vec();
    };
    lines
        .iter()
        .map(|line| line.strip_prefix(margin).map_or(*line, without_star))
        .collect()
}

// the whitespace before the `*` that every line but a first without one starts with, in one column
fn star_margin<'text>(lines: &[&'text str]) -> Option<&'text str> {
    let first = lines.first()?;
    let skipped = usize::from(!first.trim_start().starts_with('*'));
    let lines = lines.get(skipped..)?;
    let written = |line: &&str| !line.trim().is_empty();
    let begin = lines.iter().position(written)?;
    let end = lines.iter().rposition(written)? + 1;
    let mut column = None;
    for line in &lines[begin..end] {
        let at = line.find(|character| character != ' ' && character != '\t')?;
        if !line[at..].starts_with('*') || column.is_some_and(|column| column != at) {
            return None;
        }
        column = Some(at);
    }
    Some(&lines[begin][..column?])
}

// the star alone, the space after it left to the unindenting; `*text` is kept, as rustdoc keeps it
fn without_star(line: &str) -> &str {
    if line == "*" || line.starts_with("* ") || line.starts_with("**") {
        &line[1..]
    } else {
        line
    }
}

#[cfg(test)]
mod tests {
    use syn::parse_quote;

    use super::*;

    fn read(text: &str) -> Option<String> {
        let attributes: [Attribute; 1] = [parse_quote!(#[doc = #text])];
        doc_comment(&attributes)
    }

    #[test]
    fn reads_a_block_doc_comment_without_its_stars() {
        let text = "\n * Create an item.\n *\n * With all the information:\n *\n *     - name\n ";

        assert_eq!(
            read(text).as_deref(),
            Some("Create an item.\n\nWith all the information:\n\n    - name")
        );
    }

    #[test]
    fn reads_a_block_doc_comment_starting_on_its_first_line() {
        let text = " Create an item.\n * With all the information.\n ";

        assert_eq!(
            read(text).as_deref(),
            Some("Create an item.\n With all the information.")
        );
    }

    #[test]
    fn reads_a_block_doc_comment_from_a_file_with_windows_line_endings() {
        let text = "\r\n * Create an item.\r\n *\r\n *     - name\r\n ";

        assert_eq!(read(text).as_deref(), Some("Create an item.\n\n    - name"));
    }

    #[test]
    fn drops_the_lines_of_stars_framing_a_block_doc_comment() {
        let text = "*\n * Create an item.\n *\n * **Bold** and *emphasis*\n**";

        assert_eq!(
            read(text).as_deref(),
            Some("Create an item.\n\n**Bold** and *emphasis*")
        );
    }

    #[test]
    fn keeps_the_stars_unless_every_line_has_one_in_the_same_column() {
        let some_lines = "\n * Create an item.\n With all the information.\n ";
        let other_columns = "\n * Create an item.\n   * With all the information.\n ";
        let blank_line = "\n * Create an item.\n\n * With all the information.\n ";
        let no_stars = "\n Create **an** item.\n ";

        assert_eq!(
            read(some_lines).as_deref(),
            Some("* Create an item.\nWith all the information.")
        );
        assert_eq!(
            read(other_columns).as_deref(),
            Some("* Create an item.\n  * With all the information.")
        );
        assert_eq!(
            read(blank_line).as_deref(),
            Some("* Create an item.\n\n* With all the information.")
        );
        assert_eq!(read(no_stars).as_deref(), Some("Create **an** item."));
    }

    #[test]
    fn keeps_a_star_written_against_the_text() {
        let text = "\n *Create* an item.\n * With all the information.\n ";

        assert_eq!(
            read(text).as_deref(),
            Some("*Create* an item.\n With all the information.")
        );
    }

    #[test]
    fn a_block_doc_comment_of_stars_only_has_no_text() {
        assert_eq!(read("*\n *\n *"), None);
    }
}

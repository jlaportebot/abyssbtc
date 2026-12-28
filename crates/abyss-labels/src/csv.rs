//! Splitting one CSV line into fields, in one pass and only as far as the caller reads.

use std::borrow::Cow;

/// Characters trimmed around a field.
const BLANKS: [char; 2] = [' ', '\t'];

/// The fields of one line. A malformed quoted field is an error and ends the iteration.
pub(crate) struct Fields<'a> {
    /// What is left to split; `None` after the last field.
    rest: Option<&'a str>,
}

impl<'a> Fields<'a> {
    pub(crate) fn new(line: &'a str) -> Self {
        Self { rest: Some(line) }
    }

    /// The field whose opening quote precedes `body`.
    fn quoted(&mut self, mut body: &'a str) -> Result<Cow<'a, str>, &'static str> {
        let mut field = Cow::Borrowed("");
        loop {
            let (part, after) = body.split_once('"').ok_or("unterminated quoted field")?;
            append(&mut field, part);
            let Some(more) = after.strip_prefix('"') else {
                self.rest = after_closing_quote(after)?;
                return Ok(field);
            };
            field.to_mut().push('"');
            body = more;
        }
    }

    fn unquoted(&mut self, text: &'a str) -> Cow<'a, str> {
        let field = match text.split_once(',') {
            Some((field, after)) => {
                self.rest = Some(after);
                field
            }
            None => text,
        };
        Cow::Borrowed(field.trim_matches(BLANKS))
    }
}

impl<'a> Iterator for Fields<'a> {
    type Item = Result<Cow<'a, str>, &'static str>;

    fn next(&mut self) -> Option<Self::Item> {
        let text = self.rest.take()?.trim_start_matches(BLANKS);
        Some(match text.strip_prefix('"') {
            Some(body) => self.quoted(body),
            None => Ok(self.unquoted(text)),
        })
    }
}

/// Add `part` to `field`, borrowing it when it is the whole field so far.
fn append<'a>(field: &mut Cow<'a, str>, part: &'a str) {
    if field.is_empty() {
        *field = Cow::Borrowed(part);
    } else {
        field.to_mut().push_str(part);
    }
}

/// What follows a closed quoted field: the next fields, or nothing.
fn after_closing_quote(after: &str) -> Result<Option<&str>, &'static str> {
    let after = after.trim_start_matches(BLANKS);
    if after.is_empty() {
        return Ok(None);
    }
    after
        .strip_prefix(',')
        .map(Some)
        .ok_or("text after a closing quote")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(line: &str) -> Result<Vec<String>, &'static str> {
        Fields::new(line).map(|f| f.map(Cow::into_owned)).collect()
    }

    #[test]
    fn splits_and_trims_unquoted_fields() {
        assert_eq!(split("a, b\t,c d ").expect("ok"), ["a", "b", "c d"]);
        assert_eq!(split("").expect("ok"), [""]);
        assert_eq!(split(",,").expect("ok"), ["", "", ""]);
    }

    #[test]
    fn keeps_commas_blanks_and_doubled_quotes_inside_quotes() {
        assert_eq!(split(r#" "a, b" ,c"#).expect("ok"), ["a, b", "c"]);
        assert_eq!(
            split(r#""say ""hi""",x"#).expect("ok"),
            [r#"say "hi""#, "x"]
        );
        assert_eq!(split(r#""""#).expect("ok"), [""]);
        assert_eq!(split(r#""""""#).expect("ok"), [r#"""#]);
        assert_eq!(split(r#"" a ","""b""#).expect("ok"), [" a ", r#""b"#]);
    }

    #[test]
    fn a_quote_inside_an_unquoted_field_is_literal() {
        assert_eq!(split(r#"a"b,c"#).expect("ok"), [r#"a"b"#, "c"]);
    }

    #[test]
    fn rejects_unterminated_fields_and_text_after_the_quote() {
        assert_eq!(split(r#""abc"#), Err("unterminated quoted field"));
        assert_eq!(split(r#""abc"""#), Err("unterminated quoted field"));
        assert_eq!(split(r#""a"b,c"#), Err("text after a closing quote"));
    }

    #[test]
    fn a_long_run_of_quotes_is_split_in_linear_time() {
        let line = format!("\"{}\"", "\"\"".repeat(1_000_000));
        let fields = split(&line).expect("ok");
        assert_eq!(fields[0].len(), 1_000_000);
    }
}

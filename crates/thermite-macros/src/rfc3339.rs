use proc_macro2::{Span, TokenStream};
use quote::quote_spanned;
use syn::ext::IdentExt;
use syn::{Error, Path, Type};

use crate::field_type::FieldType;
use crate::serde_attributes::WithModule;

const OTHER_WITH: &str = if cfg!(feature = "time") {
    "`#[serde(with)]` is supported by `#[derive(Model)]` only for `time::serde::rfc3339` and \
     `time::serde::rfc3339::option`"
} else {
    "`#[serde(with)]` is not supported by `#[derive(Model)]`"
};

const NEEDS_SERDE_DEFAULT: &str = "a field read with `time::serde::rfc3339::option` needs \
     `#[serde(default)]`, so that a field left out reads as `None` wherever serde reads it";

pub(crate) const DEFAULT_ALONE: &str = "a field read with `time::serde::rfc3339::option` takes \
     `#[serde(default)]` without a value, so that a field left out reads as `None`";

const IN_A_PATCH: &str = "a `Patch` field cannot be read as RFC 3339, as time has no serde \
     module for it; use `Option<OffsetDateTime>` with \
     `#[serde(default, with = \"time::serde::rfc3339::option\")]`";

const WITHOUT_TIME: &str = "`time::serde::rfc3339` needs thermite's `time` feature";

// the bare-field messages end by naming the feature when it is off, as the attribute needs it too
const AND_THE_FEATURE: &str = if cfg!(feature = "time") {
    ""
} else {
    ", with thermite's `time` feature on"
};

// the serde module of time's that reads and writes an `OffsetDateTime` as RFC 3339
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rfc3339 {
    Required,
    Optional,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct With {
    pub(crate) module: Rfc3339,
    span: Span,
}

impl With {
    // serde reads the string as a path, so `::time::...`, `r#time` and spaces around `::` name the same module
    pub(crate) fn parse(with: &WithModule) -> syn::Result<Self> {
        let refused = || Error::new(with.span, OTHER_WITH);
        let path: Path = syn::parse_str(&with.path).map_err(|_| refused())?;
        let names: Vec<String> = path
            .segments
            .iter()
            .filter(|segment| segment.arguments.is_none())
            .map(|segment| segment.ident.unraw().to_string())
            .collect();
        let module = match (
            names.len() == path.segments.len(),
            names.join("::").as_str(),
        ) {
            (true, "time::serde::rfc3339") => Rfc3339::Required,
            (true, "time::serde::rfc3339::option") => Rfc3339::Optional,
            _ => return Err(refused()),
        };
        if cfg!(not(feature = "time")) {
            return Err(Error::new(with.span, WITHOUT_TIME));
        }
        Ok(Self {
            module,
            span: with.span,
        })
    }

    // rustc checks the field's type against the module's functions; this names the module to use instead
    pub(crate) fn check(self, field_type: FieldType<'_>, serde_default: bool) -> syn::Result<()> {
        match (self.module, field_type) {
            (_, FieldType::Patch(_)) => Err(Error::new(self.span, IN_A_PATCH)),
            (Rfc3339::Required, FieldType::Optional(_)) => Err(Error::new(
                self.span,
                "an `Option` field is read with `time::serde::rfc3339::option`",
            )),
            (Rfc3339::Optional, FieldType::Plain(_)) => Err(Error::new(
                self.span,
                "`time::serde::rfc3339::option` reads an `Option<OffsetDateTime>`; a required \
                 field is read with `time::serde::rfc3339`",
            )),
            (Rfc3339::Optional, FieldType::Optional(_)) if !serde_default => {
                Err(Error::new(self.span, NEEDS_SERDE_DEFAULT))
            }
            _ => Ok(()),
        }
    }

    // the field's type has no schema of its own, so the date and time is declared here
    pub(crate) fn schema(self) -> TokenStream {
        quote_spanned!(self.span=> ::thermite::Schema::date_time())
    }
}

// a macro sees names, not types, so an `OffsetDateTime` is known by its name, as an `Option` is
pub(crate) fn refuse_bare(field_type: FieldType<'_>) -> syn::Result<()> {
    let schema_type = field_type.schema_type();
    let Type::Path(path) = schema_type else {
        return Ok(());
    };
    if path
        .path
        .segments
        .last()
        .is_none_or(|segment| segment.ident != "OffsetDateTime")
    {
        return Ok(());
    }
    let attribute = match field_type {
        FieldType::Plain(_) => "#[serde(with = \"time::serde::rfc3339\")]",
        FieldType::Optional(_) => "#[serde(default, with = \"time::serde::rfc3339::option\")]",
        FieldType::Patch(_) => return Err(Error::new_spanned(schema_type, IN_A_PATCH)),
    };
    Err(Error::new_spanned(
        schema_type,
        format!(
            "time writes an `OffsetDateTime` in its own format, not RFC 3339; add \
             `{attribute}`{AND_THE_FEATURE}"
        ),
    ))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use syn::parse_quote;

    use super::*;

    fn parsed(module: &str) -> syn::Result<With> {
        With::parse(&WithModule {
            path: module.to_owned(),
            span: Span::call_site(),
        })
    }

    fn message<T>(result: syn::Result<T>) -> String {
        result.map(|_| ()).unwrap_err().to_string()
    }

    #[test]
    fn refuses_any_other_module() {
        for module in [
            "time::serde::iso8601",
            "time::serde::rfc3339::option::inner",
            "time03::serde::rfc3339",
            "time::serde::rfc3339<T>",
            "serde::rfc3339",
            "not a path",
        ] {
            assert_eq!(message(parsed(module)), OTHER_WITH, "{module}");
        }
    }

    #[cfg(feature = "time")]
    #[test]
    fn reads_both_modules_with_or_without_a_leading_separator() {
        let cases = [
            ("time::serde::rfc3339", Rfc3339::Required),
            ("::time::serde::rfc3339", Rfc3339::Required),
            ("r#time::serde::rfc3339", Rfc3339::Required),
            ("time :: serde :: rfc3339", Rfc3339::Required),
            ("time::serde::rfc3339::option", Rfc3339::Optional),
            ("::time::serde::rfc3339::option", Rfc3339::Optional),
        ];

        for (module, expected) in cases {
            assert_eq!(parsed(module).unwrap().module, expected, "{module}");
        }
    }

    #[cfg(not(feature = "time"))]
    #[test]
    fn refuses_the_modules_without_the_time_feature() {
        assert_eq!(message(parsed("time::serde::rfc3339")), WITHOUT_TIME);
        assert_eq!(
            message(parsed("time::serde::rfc3339::option")),
            WITHOUT_TIME
        );
    }

    #[cfg(feature = "time")]
    #[test]
    fn checks_the_module_against_the_field_type() {
        let required = parsed("time::serde::rfc3339").unwrap();
        let optional = parsed("time::serde::rfc3339::option").unwrap();
        let plain: Type = parse_quote!(OffsetDateTime);
        let option: Type = parse_quote!(Option<OffsetDateTime>);
        let patch: Type = parse_quote!(Patch<OffsetDateTime>);
        let of = |field_type| FieldType::of(field_type).unwrap();

        assert!(required.check(of(&plain), false).is_ok());
        assert!(optional.check(of(&option), true).is_ok());
        assert_eq!(
            message(required.check(of(&option), false)),
            "an `Option` field is read with `time::serde::rfc3339::option`"
        );
        assert!(
            message(optional.check(of(&plain), true))
                .starts_with("`time::serde::rfc3339::option` reads")
        );
        assert_eq!(
            message(optional.check(of(&option), false)),
            NEEDS_SERDE_DEFAULT
        );
        assert_eq!(message(required.check(of(&patch), true)), IN_A_PATCH);
    }

    #[test]
    fn refuses_an_offset_date_time_without_the_attribute() {
        let refused = |field_type: Type| message(refuse_bare(FieldType::of(&field_type).unwrap()));

        assert!(
            refused(parse_quote!(time::OffsetDateTime)).ends_with(&format!(
                "`#[serde(with = \"time::serde::rfc3339\")]`{AND_THE_FEATURE}"
            ))
        );
        assert!(
            refused(parse_quote!(Option<OffsetDateTime>)).ends_with(&format!(
                "`#[serde(default, with = \"time::serde::rfc3339::option\")]`{AND_THE_FEATURE}"
            ))
        );
        assert_eq!(refused(parse_quote!(Patch<OffsetDateTime>)), IN_A_PATCH);
        for other in [
            parse_quote!(Date),
            parse_quote!(Vec<OffsetDateTime>),
            parse_quote!([u8; 4]),
        ] {
            assert!(refuse_bare(FieldType::of(&other).unwrap()).is_ok());
        }
    }
}

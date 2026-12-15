use syn::{Error, GenericArgument, PathArguments, Type};

const DOUBLE_OPTION: &str = "`Option<Option<T>>` reads a field left out and null alike as \
     `None`; use `thermite::Patch<T>` to tell them apart";

const NESTED_PATCH: &str = "a `Patch` field is already left out, null or a value; use \
     `thermite::Patch<T>` with `T` neither an `Option` nor a `Patch`";

// how a model field's type says whether it may be left out or null, and the type its schema comes from
#[derive(Clone, Copy)]
pub(crate) enum FieldType<'field> {
    Plain(&'field Type),
    Optional(&'field Type),
    Patch(&'field Type),
}

impl<'field> FieldType<'field> {
    pub(crate) fn of(field_type: &'field Type) -> syn::Result<Self> {
        let refused = |message| Err(Error::new_spanned(field_type, message));
        match wrapped(field_type) {
            Some(("Option", inner)) => match wrapped(inner) {
                Some(("Option", _)) => refused(DOUBLE_OPTION),
                Some(("Patch", _)) => refused(NESTED_PATCH),
                _ => Ok(Self::Optional(inner)),
            },
            Some(("Patch", inner)) => match wrapped(inner) {
                Some(_) => refused(NESTED_PATCH),
                None => Ok(Self::Patch(inner)),
            },
            _ => Ok(Self::Plain(field_type)),
        }
    }

    pub(crate) fn schema_type(self) -> &'field Type {
        match self {
            Self::Plain(schema_type) | Self::Optional(schema_type) | Self::Patch(schema_type) => {
                schema_type
            }
        }
    }
}

// a macro sees names, not types, so only a type written `Option<T>` or `Patch<T>` counts; an alias of an `Option` is a required field of a nullable schema, and one of a `Patch` has no schema
fn wrapped(field_type: &Type) -> Option<(&'static str, &Type)> {
    let Type::Path(path) = field_type else {
        return None;
    };
    let segment = path.path.segments.last()?;
    let PathArguments::AngleBracketed(arguments) = &segment.arguments else {
        return None;
    };
    let wrapper = ["Option", "Patch"]
        .into_iter()
        .find(|wrapper| segment.ident == wrapper)?;
    match arguments.args.first() {
        Some(GenericArgument::Type(inner)) if path.qself.is_none() && arguments.args.len() == 1 => {
            Some((wrapper, inner))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use quote::ToTokens;
    use syn::parse_quote;

    use super::*;

    // syn compares types only with a feature this crate leaves off, so their tokens are compared instead
    fn described(field_type: FieldType<'_>) -> String {
        let (kind, schema_type) = match field_type {
            FieldType::Plain(schema_type) => ("plain", schema_type),
            FieldType::Optional(schema_type) => ("optional", schema_type),
            FieldType::Patch(schema_type) => ("patch", schema_type),
        };
        format!("{kind} {}", schema_type.to_token_stream())
    }

    #[test]
    fn reads_an_option_or_a_patch_of_one_type_and_anything_else_as_plain() {
        let types: [Type; 7] = [
            parse_quote!(Option<i64>),
            parse_quote!(thermite::Patch<String>),
            parse_quote!(Vec<i64>),
            parse_quote!(<Self as Trait>::Patch<i64>),
            parse_quote!(Patch<i64, i64>),
            parse_quote!(Patch<'static>),
            parse_quote!(Patch),
        ];

        let read: Vec<_> = types
            .iter()
            .map(|field_type| described(FieldType::of(field_type).unwrap()))
            .collect();

        assert_eq!(read[0], "optional i64");
        assert_eq!(read[1], "patch String");
        for (field_type, read) in types.iter().zip(&read).skip(2) {
            assert_eq!(*read, format!("plain {}", field_type.to_token_stream()));
        }
    }

    #[test]
    fn refuses_an_option_or_a_patch_inside_another() {
        let refused = |field_type: Type| {
            FieldType::of(&field_type)
                .map(|_| ())
                .unwrap_err()
                .to_string()
        };

        assert_eq!(refused(parse_quote!(Option<Option<String>>)), DOUBLE_OPTION);
        assert_eq!(refused(parse_quote!(Option<Patch<String>>)), NESTED_PATCH);
        assert_eq!(refused(parse_quote!(Patch<Option<String>>)), NESTED_PATCH);
        assert_eq!(refused(parse_quote!(Patch<Patch<String>>)), NESTED_PATCH);
    }
}

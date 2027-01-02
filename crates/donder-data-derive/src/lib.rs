//! `#[derive(Data)]` for Donder project-language document types.
//!
//! - A struct with named fields is a record: `Name { field: value, ... }`,
//!   every field written, in declaration order. It also implements `Record`,
//!   so it can be a declaration's body.
//! - An enum is a choice of variants: a unit variant is its bare name, and a
//!   variant with named fields is written like a record. It also implements
//!   `Choice`, which names it.
//!
//! The Rust names are the language names, so a type's definition is its
//! schema. `#[data(name = "Gradient")]` on a record names it otherwise, for a
//! declaration's fields without its description, written in place.
use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use quote::quote;
use syn::{Data, DeriveInput, Fields, FieldsNamed, Ident, parse_macro_input};

#[proc_macro_derive(Data, attributes(refers, data))]
pub fn derive_data(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    let output = match &input.data {
        Data::Struct(data) => match &data.fields {
            Fields::Named(fields) => match language_name(&input) {
                Ok(name) => record(&input.ident, &name, fields),
                Err(error) => error.to_compile_error(),
            },
            _ => error(&input.ident, "a record needs named fields"),
        },
        Data::Enum(data) => {
            let mut variants = Vec::new();
            for variant in &data.variants {
                match &variant.fields {
                    Fields::Unit => variants.push((&variant.ident, None)),
                    Fields::Named(fields) => variants.push((&variant.ident, Some(fields))),
                    Fields::Unnamed(_) => {
                        return error(&variant.ident, "a variant is bare or has named fields")
                            .into();
                    }
                }
            }
            choice(&input.ident, &variants)
        }
        Data::Union(_) => error(&input.ident, "unions are not data"),
    };
    output.into()
}

/// The record's language name: its Rust name unless `#[data(name = "...")]`.
fn language_name(input: &DeriveInput) -> syn::Result<String> {
    let mut name = input.ident.to_string();
    for attr in input
        .attrs
        .iter()
        .filter(|attr| attr.path().is_ident("data"))
    {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("name") {
                name = meta.value()?.parse::<syn::LitStr>()?.value();
                Ok(())
            } else {
                Err(meta.error("expected `name = \"...\"`"))
            }
        })?;
    }
    Ok(name)
}

fn error(ident: &Ident, message: &str) -> Tokens {
    syn::Error::new(ident.span(), message).to_compile_error()
}

fn schema() -> Tokens {
    quote!(::donder_frontend::data)
}

struct FieldDataAttr {
    default: Option<Tokens>,
    skip_if: Option<syn::Path>,
}

fn field_data_attr(field: &syn::Field) -> syn::Result<FieldDataAttr> {
    let mut default = None;
    let mut skip_if = None;
    for attr in field
        .attrs
        .iter()
        .filter(|attr| attr.path().is_ident("data"))
    {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("default") {
                if meta.input.peek(syn::Token![=]) {
                    let expr: syn::Expr = meta.value()?.parse()?;
                    default = Some(quote!(#expr));
                } else {
                    default = Some(quote!(::core::default::Default::default()));
                }
                Ok(())
            } else if meta.path.is_ident("skip_if") {
                let path: syn::Path = meta.value()?.parse()?;
                skip_if = Some(path);
                Ok(())
            } else {
                Err(meta.error("expected `default` or `skip_if`"))
            }
        })?;
    }
    Ok(FieldDataAttr { default, skip_if })
}

/// Statements reading each field from `reader`, then the struct-literal body.
fn read_fields(fields: &FieldsNamed) -> syn::Result<(Tokens, Tokens)> {
    let mut reads = Vec::with_capacity(fields.named.len());
    let mut names = Vec::with_capacity(fields.named.len());
    for field in &fields.named {
        let name = field.ident.clone().unwrap_or_else(|| unreachable!("named"));
        let ty = &field.ty;
        let text = name.to_string();
        let attr = field_data_attr(field)?;
        let read = match attr.default {
            Some(default) => {
                quote!(let #name = reader.optional_field::<#ty>(#text, || #default, decoder);)
            }
            None => quote!(let #name = reader.field::<#ty>(#text, decoder);),
        };
        reads.push(read);
        names.push(name);
    }
    let build = quote! { #(#names: #names?,)* };
    Ok((quote!(#(#reads)*), build))
}

fn write_fields(fields: &FieldsNamed, access: impl Fn(&Ident) -> Tokens) -> syn::Result<Tokens> {
    let schema = schema();
    let mut pushes = Vec::with_capacity(fields.named.len());
    for field in &fields.named {
        let name = field.ident.clone().unwrap_or_else(|| unreachable!("named"));
        let text = name.to_string();
        let value = access(&name);
        let attr = field_data_attr(field)?;
        let push = quote!(fields.push(#schema::field(#text, #schema::Data::encode(#value))););
        if let Some(skip_if) = attr.skip_if {
            pushes.push(quote!(if !#skip_if(#value) { #push }));
        } else if let Some(default) = attr.default {
            pushes.push(quote!(if #value != &(#default) { #push }));
        } else {
            pushes.push(push);
        }
    }
    Ok(quote! {{
        let mut fields = ::std::vec::Vec::new();
        #(#pushes)*
        fields
    }})
}

fn field_shapes(fields: &FieldsNamed) -> Tokens {
    let schema = schema();
    let shapes = fields.named.iter().map(|field| {
        let text = field
            .ident
            .as_ref()
            .unwrap_or_else(|| unreachable!("named"))
            .to_string();
        let ty = &field.ty;
        // `#[refers(Layer)]`: the field references what `Refers::Layer` names,
        // or, on a `Vec`, lists such references.
        let list = matches!(ty, syn::Type::Path(path)
            if path.path.segments.last().is_some_and(|segment| segment.ident == "Vec"));
        match field
            .attrs
            .iter()
            .find(|attr| attr.path().is_ident("refers"))
        {
            Some(attr) => {
                let target = attr
                    .parse_args::<Tokens>()
                    .unwrap_or_else(|error| error.to_compile_error());
                let reference = quote!(#schema::Shape::Reference(#schema::Refers::#target));
                if list {
                    quote!((#text, #schema::Shape::List(::std::boxed::Box::new(#reference))))
                } else {
                    quote!((#text, #reference))
                }
            }
            None => quote!((#text, <#ty as #schema::Data>::shape(schema))),
        }
    });
    quote!(vec![#(#shapes),*])
}

fn record(ident: &Ident, text: &str, fields: &FieldsNamed) -> Tokens {
    let schema = schema();
    let (reads, build) = match read_fields(fields) {
        Ok(pair) => pair,
        Err(error) => return error.to_compile_error(),
    };
    let writes = match write_fields(fields, |name| quote!(&self.#name)) {
        Ok(writes) => writes,
        Err(error) => return error.to_compile_error(),
    };
    let shapes = field_shapes(fields);
    quote! {
        impl #schema::Record for #ident {
            const TYPE: &'static str = #text;
            fn decode_fields(
                fields: &::donder_frontend::data::Spanned<
                    ::std::vec::Vec<::donder_frontend::data::DataField>,
                >,
                decoder: &mut #schema::Decoder,
            ) -> ::core::option::Option<Self> {
                let mut reader = #schema::FieldReader::new(#text, fields);
                #reads
                reader.finish(decoder)?;
                ::core::option::Option::Some(Self { #build })
            }
            fn encode_fields(&self) -> ::std::vec::Vec<::donder_frontend::data::DataField> {
                #writes
            }
        }
        impl #schema::Data for #ident {
            fn decode(
                value: &::donder_frontend::data::Spanned<::donder_frontend::data::DataValue>,
                decoder: &mut #schema::Decoder,
            ) -> ::core::option::Option<Self> {
                #schema::decode_record(value, decoder)
            }
            fn encode(&self) -> ::donder_frontend::data::DataValue {
                #schema::record(#text, #schema::Record::encode_fields(self))
            }
            fn shape(schema: &mut #schema::Schema) -> #schema::Shape {
                schema.named(#text, |schema| #schema::Definition::Record(#shapes))
            }
        }
    }
}

fn choice(ident: &Ident, variants: &[(&Ident, Option<&FieldsNamed>)]) -> Tokens {
    let schema = schema();
    let text = ident.to_string();
    let expected = variants
        .iter()
        .map(|(name, fields)| match fields {
            None => format!("`{name}`"),
            Some(_) => format!("`{name} {{ ... }}`"),
        })
        .collect::<Vec<_>>()
        .join(", ");
    let expected = format!("one of {expected}");
    let bare = variants
        .iter()
        .filter(|(_, fields)| fields.is_none())
        .map(|(name, _)| {
            let text = name.to_string();
            quote!(#text => ::core::option::Option::Some(Self::#name))
        });
    let mut records = Vec::new();
    for (name, fields) in variants {
        let Some(fields) = *fields else { continue };
        let text = name.to_string();
        let (reads, build) = match read_fields(fields) {
            Ok(pair) => pair,
            Err(error) => return error.to_compile_error(),
        };
        records.push(quote! {
            #text => {
                let mut reader = #schema::FieldReader::new(#text, fields);
                #reads
                reader.finish(decoder)?;
                ::core::option::Option::Some(Self::#name { #build })
            }
        });
    }
    let mut encodes = Vec::new();
    for (name, fields) in variants {
        let text = name.to_string();
        match fields {
            None => encodes.push(quote!(Self::#name => #schema::variant(#text))),
            Some(fields) => {
                let bindings = fields.named.iter().map(|field| &field.ident);
                let writes = match write_fields(fields, |name| quote!(#name)) {
                    Ok(writes) => writes,
                    Err(error) => return error.to_compile_error(),
                };
                encodes.push(
                    quote!(Self::#name { #(#bindings),* } => #schema::record(#text, #writes)),
                );
            }
        }
    }
    let shapes = variants.iter().map(|(name, fields)| {
        let text = name.to_string();
        match fields {
            None => quote!((#text, ::core::option::Option::None)),
            Some(fields) => {
                let shapes = field_shapes(fields);
                quote!((#text, ::core::option::Option::Some(#shapes)))
            }
        }
    });
    quote! {
        impl #schema::Choice for #ident {
            const TYPE: &'static str = #text;
        }
        impl #schema::Data for #ident {
            fn decode(
                value: &::donder_frontend::data::Spanned<::donder_frontend::data::DataValue>,
                decoder: &mut #schema::Decoder,
            ) -> ::core::option::Option<Self> {
                use ::donder_frontend::data::DataValue;
                match &value.value {
                    DataValue::Variant(name) => match name.value.as_str() {
                        #(#bare,)*
                        _ => decoder.mismatch(value, #expected),
                    },
                    DataValue::Record(ty, fields) => match ty.value.as_str() {
                        #(#records)*
                        _ => decoder.mismatch(value, #expected),
                    },
                    _ => decoder.mismatch(value, #expected),
                }
            }
            fn encode(&self) -> ::donder_frontend::data::DataValue {
                match self {
                    #(#encodes,)*
                }
            }
            fn shape(schema: &mut #schema::Schema) -> #schema::Shape {
                schema.named(#text, |schema| #schema::Definition::Variants(vec![#(#shapes),*]))
            }
        }
    }
}

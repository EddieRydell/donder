//! Expand the model's declaration list into codecs and inspection metadata.
//! Rust syntax is consumed at build time. The reader never parses a schema.
#![forbid(unsafe_code)]

use proc_macro2::{Ident, TokenStream};
use quote::{format_ident, quote};
use syn::{
    Data, DeriveInput, Error, Fields, Result, Type,
    parse::{Parse, ParseStream},
    parse_macro_input,
};

struct Declarations(Vec<DeriveInput>);
impl Parse for Declarations {
    fn parse(input: ParseStream<'_>) -> Result<Self> {
        let mut items = vec![];
        while !input.is_empty() {
            items.push(input.parse()?);
        }
        Ok(Self(items))
    }
}

#[proc_macro]
pub fn codec(input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    let items = parse_macro_input!(input as Declarations);
    expand(items)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

fn expand(items: Declarations) -> Result<TokenStream> {
    let mut entries = vec![];
    let mut codecs = vec![];
    let mut top = vec![];
    for item in items.0 {
        let ty = &item.ident;
        let mut spelling = ty.clone();
        let mut role = quote!(Role::Nested);
        for attr in &item.attrs {
            if attr.path().is_ident("declaration") {
                top.push(ty.clone());
                role = quote!(Role::Declaration(Target::#ty));
            } else if attr.path().is_ident("inline") {
                spelling = attr.parse_args()?;
                role = quote!(Role::Inline);
            } else {
                return Err(Error::new_spanned(attr, "unexpected schema attribute"));
            }
        }
        let is_enum = matches!(item.data, Data::Enum(_));
        let cases: Vec<_> = match &item.data {
            Data::Struct(s) => vec![(&spelling, &s.fields, quote!(Self))],
            Data::Enum(e) => e
                .variants
                .iter()
                .map(|v| {
                    let name = &v.ident;
                    (name, &v.fields, quote!(Self::#name))
                })
                .collect(),
            _ => return Err(Error::new_spanned(ty, "expected struct or enum")),
        };
        let mut variants = vec![];
        let mut read = vec![];
        let mut write = vec![];
        for (index, (tag, fields, constructor)) in cases.into_iter().enumerate() {
            let mut metadata = vec![];
            let mut decode = vec![];
            let mut encode = vec![];
            let mut bindings = vec![];
            let mut definition = None;
            for (i, f) in fields.iter().enumerate() {
                let Some(key) = &f.ident else {
                    return Err(Error::new_spanned(f, "records require named fields"));
                };
                let field_type = &f.ty;
                let var = format_ident!("__f{}", i);
                let value = quote!(&__fields[#i].1);
                let (shape, reader, writer) = if let Some(target) = reference(field_type) {
                    definition = Some(var.clone());
                    (
                        quote!(FieldType::Reference(Target::#target)),
                        quote!(link(__cx, Target::#target,#value)),
                        quote!(reference(__cx,Target::#target,#var)),
                    )
                } else if matches!(field_type,Type::Path(t) if t.path.is_ident("Params")) {
                    let link = definition.as_ref().ok_or_else(|| {
                        Error::new_spanned(f, "parameters must follow a definition reference")
                    })?;
                    (
                        quote!(FieldType::Params),
                        quote!(__cx.params(&#link,#value)),
                        quote!(__cx.write_params(#var)),
                    )
                } else {
                    let ty = qualify(field_type)?;
                    (
                        quote!(<#ty as Codec>::FIELD),
                        quote!(Codec::read(__cx,#value)),
                        quote!(Codec::write(#var,__cx)),
                    )
                };
                metadata.push(quote!(Field {name:stringify!(#key),ty:#shape}));
                decode.push(quote!(let #var=#reader?;));
                encode.push(quote!((stringify!(#key).to_owned(),#writer?)));
                bindings.push(quote!(#key:#var));
            }
            let braced = matches!(fields, Fields::Named(_));
            let form = if braced {
                quote!(#constructor{#(#bindings),*})
            } else {
                constructor
            };
            variants.push(quote!(Variant{name:stringify!(#tag), fields:&[#(#metadata),*]}));
            read.push(quote!(stringify!(#tag)=>{
                validate(__value,__fields,Self::SCHEMA.variants[#index].fields)?;
                #(#decode)*
                Ok(#form)
            }));
            write.push(quote!(#form=>Ok(record(stringify!(#tag),vec![#(#encode),*]))));
        }
        entries.push(quote!(<model::#ty as Record>::SCHEMA));
        codecs.push(quote!(
            impl Record for model::#ty {
                const SCHEMA:Schema=Schema{name:stringify!(#spelling),role:#role,is_enum:#is_enum,variants:&[#(#variants),*]};
            }
            impl Codec for model::#ty {
                const FIELD:FieldType=FieldType::Record(&Self::SCHEMA);
                fn read(__cx:&mut impl Context,__value:&Value)->Result<Self,Diagnostic>{
                    let (__tag,__fields)=unpack(__value)?;
                    match __tag {
                        #(#read,)*
                        _=>Err(invalid(__value,format!("Expected {}, found {}",stringify!(#spelling),__tag)))
                    }
                }
                fn write(&self,__cx:&impl Context)->Result<Value,String>{
                    match self {#(#write),*}
                }
            }
        ));
    }
    Ok(quote!(
        #(#codecs)*
        pub static SCHEMA:&[Schema]=&[#(#entries),*];

        pub(crate) fn decode(cx:&mut impl Context,value:&Value)->Result<model::Declaration,Diagnostic>{
            match unpack(value)?.0 {
                #(stringify!(#top)=>model::#top::read(cx,value).map(model::Declaration::#top),)*
                other=>Err(invalid(value,format!("Unknown declaration '{other}'")))
            }
        }
        pub(crate) fn encode(cx:&impl Context,declaration:&model::Declaration)->Result<Value,String>{
            match declaration {#(model::Declaration::#top(item)=>item.write(cx)),*}
        }
    ))
}

fn reference(ty: &Type) -> Option<Ident> {
    let Type::Path(t) = ty else { return None };
    let id = t.path.get_ident()?;
    id.to_string()
        .strip_prefix("To")
        .map(|name| Ident::new(name, id.span()))
}

// Resolve names in the model namespace. Standard containers carry the
// field metadata of their parameter, including nested Arc and tuple types.
fn qualify(ty: &Type) -> Result<TokenStream> {
    match ty {
        Type::Tuple(t) => {
            let types = t.elems.iter().map(qualify).collect::<Result<Vec<_>>>()?;
            Ok(quote!((#(#types,)*)))
        }
        Type::Path(t) if t.path.segments.len() == 1 => {
            let segment = &t.path.segments[0];
            let id = &segment.ident;
            match &segment.arguments {
                syn::PathArguments::None if id == "String" => Ok(quote!(String)),
                syn::PathArguments::None => Ok(quote!(model::#id)),
                syn::PathArguments::AngleBracketed(args) if args.args.len() == 1 => {
                    let syn::GenericArgument::Type(inner) = &args.args[0] else {
                        return Err(Error::new_spanned(ty, "expected a type argument"));
                    };
                    let inner = qualify(inner)?;
                    Ok(quote!(#id<#inner>))
                }
                _ => Err(Error::new_spanned(ty, "unsupported field container")),
            }
        }
        _ => Err(Error::new_spanned(ty, "unsupported field type")),
    }
}

//! `#[tool]` — defines a typed JSON function tool from an async Rust fn.
//!
//! ## Provenance (Apache-2.0 §4)
//!
//! Derived from nanocodex `crates/nanocodex-macros/src/lib.rs`, pinned at
//! commit `81386c9885c96c91fba235d634e391b198e660f1`
//! (<https://github.com/gakonst/nanocodex>, `MIT OR Apache-2.0`,
//! Copyright (c) 2026 Nanocodex Contributors). Vendored reference source
//! lives at `third_party/nanocodex/`; see its `PROVENANCE.md`.
//!
//! **Modifications from upstream:**
//! - Generated code resolves through `hearth-agent-tools` (crate-name lookup
//!   and `__private` re-exports) instead of `nanocodex`.
//! - The generated `Tool` impl matches this stack's trait: `ToolContext`
//!   without Responses history, text/success `ToolExecution`.
//!
//! Ported unchanged: attribute parsing (`description` required, `name`
//! optional, duplicates rejected), signature validation (async, no
//! generics, no receivers, simple identifier args, `Result<T, E>` return),
//! the hidden-handler + unit-struct expansion shape, and the derived input
//! struct with `deny_unknown_fields`.

use proc_macro::TokenStream;
use proc_macro2::Span;
use proc_macro_crate::{crate_name, FoundCrate};
use quote::{format_ident, quote};
use syn::parse::Parser;
use syn::punctuated::Punctuated;
use syn::{
    Error, FnArg, GenericArgument, ItemFn, LitStr, Pat, PathArguments, ReturnType, Token, Type,
};

struct ToolArgs {
    description: LitStr,
    name: Option<LitStr>,
    /// `compaction = "pinned" | "clearable" | "rerun" | "from_receipt"`.
    compaction: Option<LitStr>,
}

/// Defines a JSON function tool from an async Rust function.
#[proc_macro_attribute]
pub fn tool(attributes: TokenStream, item: TokenStream) -> TokenStream {
    expand_tool(attributes.into(), item.into())
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

fn expand_tool(
    attributes: proc_macro2::TokenStream,
    item: proc_macro2::TokenStream,
) -> syn::Result<proc_macro2::TokenStream> {
    let arguments = parse_args(attributes)?;
    let function = syn::parse2::<ItemFn>(item)?;
    validate_signature(&function)?;
    let output = result_output(&function.sig.output)?;
    let original_ident = &function.sig.ident;
    let handler_ident = format_ident!("__hsm_tool_{original_ident}");
    let input_ident = format_ident!("__HsmTool{}Input", pascal_case(original_ident));
    let visibility = &function.vis;
    let description = arguments.description;
    let tool_name = arguments
        .name
        .unwrap_or_else(|| LitStr::new(&original_ident.to_string(), original_ident.span()));
    let (tools_crate, tools_path) = tools_crate_path();
    let serde_path = LitStr::new(
        &format!("{tools_path}::__private::serde"),
        Span::call_site(),
    );
    let schemars_path = LitStr::new(
        &format!("{tools_path}::__private::schemars"),
        Span::call_site(),
    );

    let (fields, calls) = function_arguments(&function)?;
    let compaction = match arguments.compaction {
        None => quote!(),
        Some(policy) => {
            let (clearable, restore) = match policy.value().as_str() {
                "pinned" => (false, quote!(None)),
                "clearable" => (true, quote!(None)),
                "rerun" | "re_run" => (true, quote!(ReRun)),
                "from_receipt" => (true, quote!(FromReceipt)),
                _ => {
                    return Err(Error::new_spanned(
                        policy,
                        "compaction must be one of pinned, clearable, rerun, from_receipt",
                    ))
                }
            };
            quote!(.with_compaction(#tools_crate::ToolCompaction {
                clearable: #clearable,
                restore: #tools_crate::RestorePolicy::#restore,
            }))
        }
    };

    let mut hidden_function = function.clone();
    hidden_function.sig.ident = handler_ident.clone();
    hidden_function.vis = syn::Visibility::Inherited;
    let attrs = &function.attrs;

    Ok(quote! {
        #[allow(clippy::unused_async)]
        #hidden_function

        #(#attrs)*
        #[allow(non_camel_case_types)]
        #visibility struct #original_ident;

        #[derive(
            #tools_crate::__private::serde::Deserialize,
            #tools_crate::__private::schemars::JsonSchema
        )]
        #[serde(
            crate = #serde_path,
            deny_unknown_fields
        )]
        #[schemars(crate = #schemars_path)]
        struct #input_ident {
            #(#fields,)*
        }

        #[#tools_crate::__private::async_trait]
        impl #tools_crate::Tool for #original_ident {
            fn name(&self) -> &str {
                #tool_name
            }

            fn definition(&self) -> #tools_crate::ToolDefinition {
                #tools_crate::ToolDefinition::function(
                    #tool_name,
                    #description,
                    #tools_crate::__private::schema_for::<#input_ident>(),
                )
                .with_output_schema(#tools_crate::__private::schema_for::<#output>())
                #compaction
            }

            async fn execute(
                &self,
                input: #tools_crate::ToolInput,
                _context: #tools_crate::ToolContext<'_>,
            ) -> #tools_crate::ToolExecution {
                let input = match input.decode_json::<#input_ident>() {
                    Ok(input) => input,
                    Err(error) => {
                        return #tools_crate::ToolExecution::error(error.to_string());
                    }
                };
                match #handler_ident(#(#calls),*).await {
                    Ok(output) => #tools_crate::ToolExecution::json(&output),
                    Err(error) => #tools_crate::ToolExecution::error(error.to_string()),
                }
            }
        }
    })
}

fn validate_signature(function: &ItemFn) -> syn::Result<()> {
    if function.sig.asyncness.is_none() {
        return Err(Error::new_spanned(
            function.sig.fn_token,
            "#[tool] requires an async function",
        ));
    }
    if !function.sig.generics.params.is_empty() {
        return Err(Error::new_spanned(
            &function.sig.generics,
            "#[tool] functions cannot be generic",
        ));
    }
    Ok(())
}

fn function_arguments(
    function: &ItemFn,
) -> syn::Result<(Vec<proc_macro2::TokenStream>, Vec<proc_macro2::TokenStream>)> {
    let mut fields = Vec::with_capacity(function.sig.inputs.len());
    let mut calls = Vec::with_capacity(function.sig.inputs.len());
    for argument in &function.sig.inputs {
        let FnArg::Typed(argument) = argument else {
            return Err(Error::new_spanned(
                argument,
                "#[tool] does not support receivers",
            ));
        };
        let Pat::Ident(pattern) = argument.pat.as_ref() else {
            return Err(Error::new_spanned(
                &argument.pat,
                "#[tool] arguments must use simple identifier patterns",
            ));
        };
        let ident = &pattern.ident;
        let ty = &argument.ty;
        fields.push(quote!(#ident: #ty));
        calls.push(quote!(input.#ident));
    }
    Ok((fields, calls))
}

fn parse_args(attributes: proc_macro2::TokenStream) -> syn::Result<ToolArgs> {
    let entries =
        Punctuated::<syn::MetaNameValue, Token![,]>::parse_terminated.parse2(attributes)?;
    let mut description = None;
    let mut name = None;
    let mut compaction = None;
    for entry in entries {
        let Some(ident) = entry.path.get_ident() else {
            return Err(Error::new_spanned(
                entry.path,
                "unsupported #[tool] argument",
            ));
        };
        let syn::Expr::Lit(expression) = entry.value else {
            return Err(Error::new_spanned(entry.value, "expected a string literal"));
        };
        let syn::Lit::Str(value) = expression.lit else {
            return Err(Error::new_spanned(
                expression.lit,
                "expected a string literal",
            ));
        };
        match ident.to_string().as_str() {
            "description" if description.is_none() => description = Some(value),
            "name" if name.is_none() => name = Some(value),
            "compaction" if compaction.is_none() => compaction = Some(value),
            "description" | "name" | "compaction" => {
                return Err(Error::new_spanned(ident, "duplicate #[tool] argument"));
            }
            _ => return Err(Error::new_spanned(ident, "unsupported #[tool] argument")),
        }
    }
    let Some(description) = description else {
        return Err(Error::new(
            Span::call_site(),
            "#[tool] requires description = \"...\"",
        ));
    };
    Ok(ToolArgs {
        description,
        name,
        compaction,
    })
}

fn result_output(output: &ReturnType) -> syn::Result<&Type> {
    let ReturnType::Type(_, ty) = output else {
        return Err(Error::new_spanned(
            output,
            "#[tool] functions must return Result<T, E>",
        ));
    };
    let Type::Path(path) = ty.as_ref() else {
        return Err(Error::new_spanned(
            ty,
            "#[tool] functions must return Result<T, E>",
        ));
    };
    let Some(segment) = path.path.segments.last() else {
        return Err(Error::new_spanned(ty, "expected Result<T, E>"));
    };
    if segment.ident != "Result" {
        return Err(Error::new_spanned(ty, "expected Result<T, E>"));
    }
    let PathArguments::AngleBracketed(arguments) = &segment.arguments else {
        return Err(Error::new_spanned(ty, "expected Result<T, E>"));
    };
    arguments
        .args
        .iter()
        .find_map(|argument| match argument {
            GenericArgument::Type(ty) => Some(ty),
            _ => None,
        })
        .ok_or_else(|| Error::new_spanned(ty, "expected Result<T, E>"))
}

fn tools_crate_path() -> (proc_macro2::TokenStream, String) {
    match crate_name("hearth-agent-tools") {
        Ok(FoundCrate::Itself) | Err(_) => (
            quote!(::hearth_agent_tools),
            "::hearth_agent_tools".to_owned(),
        ),
        Ok(FoundCrate::Name(name)) => {
            let ident = syn::Ident::new(&name, Span::call_site());
            (quote!(::#ident), format!("::{name}"))
        }
    }
}

fn pascal_case(ident: &syn::Ident) -> String {
    ident
        .to_string()
        .split('_')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut characters = part.chars();
            characters.next().map_or_else(String::new, |first| {
                first.to_uppercase().chain(characters).collect()
            })
        })
        .collect()
}

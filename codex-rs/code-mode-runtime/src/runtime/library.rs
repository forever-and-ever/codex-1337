use std::sync::Arc;

use super::RuntimeState;
use super::globals::helper_function;
use super::globals::set_global;
use super::value::json_to_v8;
use super::value::throw_type_error;
use crate::storage::LibraryEdit;
use crate::storage::LibraryName;

const MAX_SOURCE_BYTES: usize = 16 * 1024;
const FUNCTION_SOURCE_REQUIRED: &str =
    "library entry must be a standalone function expression or arrow function";

struct FunctionToString(v8::Global<v8::Function>);

pub(super) fn install_globals<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
) -> Result<(), String> {
    // Capture the intrinsic before any cell code can change Function.prototype.
    let lookup = v8::String::new(scope, "Function.prototype.toString")
        .and_then(|code| v8::Script::compile(scope, code, None))
        .and_then(|script| script.run(scope))
        .and_then(|function| v8::Local::<v8::Function>::try_from(function).ok())
        .ok_or_else(|| "failed to capture Function.prototype.toString".to_string())?;
    let intrinsic = v8::Global::new(scope, lookup);
    scope.set_slot(FunctionToString(intrinsic));

    for name in ["define", "replace", "drop", "use", "source", "library"] {
        let function = helper_function(scope, name, library_callback)?;
        set_global(scope, global, name, function.into())?;
    }
    Ok(())
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "V8 callback ABI owns its arguments"
)]
fn library_callback(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut retval: v8::ReturnValue<'_, v8::Value>,
) {
    if scope
        .get_slot::<RuntimeState>()
        .is_some_and(|state| state.exit_requested.is_some())
    {
        return;
    }
    match run(scope, &args) {
        Ok(Some(value)) => retval.set(value),
        Ok(None) => {}
        Err(message) => throw_type_error(scope, &message),
    }
}

fn run<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'_>,
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    let operation = args.data().to_rust_string_lossy(scope);
    if operation == "library" {
        let items: Vec<_> = scope
            .get_slot::<RuntimeState>()
            .ok_or("library is unavailable")?
            .storage
            .library
            .list()
            .map(|(name, bytes)| serde_json::json!({ "name": name, "bytes": bytes }))
            .collect();
        return json_to_v8(scope, &items.into())
            .map(Some)
            .ok_or_else(|| "failed to list library entries".to_string());
    }
    let name = v8::Local::<v8::String>::try_from(args.get(0)).map_err(|_| LibraryName::INVALID)?;
    if name.length() > LibraryName::MAX_LEN {
        return Err(LibraryName::INVALID.to_string());
    }
    let name = LibraryName::parse(name.to_rust_string_lossy(scope))?;
    let edit = match operation.as_str() {
        "define" => LibraryEdit::Define(extract_source(scope, args.get(1))?),
        "replace" => LibraryEdit::Replace(extract_source(scope, args.get(1))?),
        "drop" => LibraryEdit::Drop,
        "source" | "use" => {
            let source = scope
                .get_slot::<RuntimeState>()
                .and_then(|state| state.storage.library.source(&name))
                .cloned()
                .ok_or_else(|| format!("unknown library entry {:?}", name.as_str()))?;
            return if operation == "source" {
                v8::String::new(scope, &source)
                    .map(|value| Some(value.into()))
                    .ok_or_else(|| "failed to read library source".to_string())
            } else {
                compile(scope, &source)
                    .and_then(|script| script.run(scope))
                    .map(Some)
                    .ok_or_else(|| "failed to instantiate library function".to_string())
            };
        }
        _ => return Err("invalid library operation".to_string()),
    };
    scope
        .get_slot_mut::<RuntimeState>()
        .ok_or("library is unavailable")?
        .storage
        .library
        .edit(name, edit)?;
    Ok(None)
}

fn extract_source(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
) -> Result<Arc<str>, String> {
    let function =
        v8::Local::<v8::Function>::try_from(value).map_err(|_| FUNCTION_SOURCE_REQUIRED)?;
    let intrinsic = scope
        .get_slot::<FunctionToString>()
        .ok_or("library is unavailable")?;
    let intrinsic = v8::Local::new(scope, &intrinsic.0);
    let source = intrinsic
        .call(scope, function.into(), &[])
        .and_then(|value| v8::Local::<v8::String>::try_from(value).ok())
        .ok_or(FUNCTION_SOURCE_REQUIRED)?;
    if source.length() > MAX_SOURCE_BYTES || source.utf8_length(scope) > MAX_SOURCE_BYTES {
        return Err(format!("library source exceeds {MAX_SOURCE_BYTES} bytes"));
    }
    let mut units = vec![0; source.length()];
    source.write_v2(scope, 0, &mut units, v8::WriteFlags::empty());
    let source = String::from_utf16(&units).map_err(|_| "library source is not valid UTF-8")?;
    // Constructor source that does not start with 'function' may be a class
    // expression, which could execute initializers on evaluation.
    if (function.is_constructor() && !source.starts_with("function"))
        || !is_standalone(scope, &source)
    {
        return Err(FUNCTION_SOURCE_REQUIRED.to_string());
    }
    Ok(source.into())
}

fn is_standalone(scope: &mut v8::PinScope<'_, '_>, source: &str) -> bool {
    let guard = std::pin::pin!(v8::TryCatch::new(scope));
    let guard = guard.init();
    compile(&guard, source).is_some()
}

fn compile<'s>(scope: &v8::PinScope<'s, '_>, source: &str) -> Option<v8::Local<'s, v8::Script>> {
    // A strict script preserves strict-mode function semantics without the
    // caller's lexical bindings.
    let source = v8::String::new(scope, &format!("\"use strict\";\n(\n{source}\n)"))?;
    v8::Script::compile(scope, source, None)
}

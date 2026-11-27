use codex_protocol::ExecutionOutputMetadata;
use codex_protocol::McpText;
use codex_protocol::NativeExecutionResult;
use codex_protocol::SettledCall;
use serde_json::Map;
use serde_json::Value;

use super::value::serialize_output_text;
use super::value::v8_value_to_json;

/// The tool results `text` presents as text. A delivered result keeps its origin for as long as it
/// holds only the plain data fields that origin admits.
#[derive(Clone, Copy)]
enum Origin {
    Execution,
    Mcp,
}

impl Origin {
    const fn brand(self) -> &'static str {
        match self {
            Self::Execution => "codex.nativeExecutionResult",
            Self::Mcp => "codex.mcpToolResult",
        }
    }

    fn admits(self, name: &str, field: v8::Local<'_, v8::Value>) -> bool {
        match self {
            Self::Execution => {
                matches!(
                    name,
                    "output"
                        | "exit_code"
                        | "session_id"
                        | "chunk_id"
                        | "wall_time_seconds"
                        | "original_token_count"
                ) && (field.is_string() || field.is_number() || field.is_null())
            }
            Self::Mcp => match name {
                "content" => field.is_array(),
                "isError" => field.is_boolean() || field.is_null(),
                "structuredContent" | "_meta" => true,
                _ => false,
            },
        }
    }
}

fn identity<'s>(scope: &v8::PinScope<'s, '_>, origin: Origin) -> v8::Local<'s, v8::Private> {
    let name = v8::String::new(scope, origin.brand());
    v8::Private::for_api(scope, name)
}

/// Marks a delivered tool result that `text` presents as text: a native execution result, or any
/// other result shaped as an MCP result.
pub(super) fn brand(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
    native_execution: bool,
    result: &Value,
) -> Result<(), String> {
    let origin = if native_execution {
        Origin::Execution
    } else if McpText::shaped(result) {
        Origin::Mcp
    } else {
        return Ok(());
    };
    if let Ok(object) = v8::Local::<v8::Object>::try_from(value) {
        let key = identity(scope, origin);
        let marker = v8::Boolean::new(scope, /*value*/ true);
        if object.set_private(scope, key, marker.into()) != Some(true) {
            return Err("failed to mark tool result".to_string());
        }
    }
    Ok(())
}

pub(super) struct TextOptions {
    pub(super) metadata: ExecutionOutputMetadata,
    pub(super) max_tokens: Option<u64>,
}

pub(super) fn serialize_text(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
    metadata: ExecutionOutputMetadata,
) -> Result<(String, bool), String> {
    serialize_text_sections(scope, value, metadata)
        .map(|(sections, native)| (codex_protocol::join_execution_sections(sections), native))
}

pub(super) fn serialize_text_sections(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
    metadata: ExecutionOutputMetadata,
) -> Result<(Vec<String>, bool), String> {
    if let Some(call) = settled(scope, value)
        && let Some(text) = call.render(metadata)
    {
        return Ok((vec![text], true));
    }
    if let Some(sections) = native_batch(scope, value, metadata) {
        return Ok((sections, true));
    }
    serialize_output_text(scope, value).map(|text| (vec![text], false))
}

fn native_batch(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
    metadata: ExecutionOutputMetadata,
) -> Option<Vec<String>> {
    let array = v8::Local::<v8::Array>::try_from(value).ok()?;
    let length = array.length();
    if length == 0 {
        return None;
    }
    let to_json = v8::String::new(scope, "toJSON")?;
    if array.has(scope, to_json.into())? {
        return None;
    }
    let keys = array.get_own_property_names(
        scope,
        v8::GetPropertyNamesArgs {
            property_filter: v8::PropertyFilter::ALL_PROPERTIES,
            ..Default::default()
        },
    )?;
    // `length` and every dense index are the only admitted array properties.
    if u64::from(keys.length()) != u64::from(length) + 1 {
        return None;
    }
    let value_key = v8::String::new(scope, "value")?;
    SettledCall::render_batch_sections(
        (0..length).map(|index| {
            v8::scope!(let scope, scope);
            let key = v8::String::new(scope, &index.to_string())?;
            let descriptor = array.get_own_property_descriptor(scope, key.into())?;
            let descriptor = v8::Local::<v8::Object>::try_from(descriptor).ok()?;
            if descriptor.has_own_property(scope, value_key.into()) != Some(true) {
                return None;
            }
            let value = descriptor.get(scope, value_key.into())?;
            settled(scope, value)
        }),
        metadata,
    )
}

pub(super) fn text_options(
    scope: &mut v8::PinScope<'_, '_>,
    options: v8::Local<'_, v8::Value>,
) -> Result<TextOptions, String> {
    if options.is_undefined() {
        return Ok(TextOptions {
            metadata: ExecutionOutputMetadata::Hidden,
            max_tokens: None,
        });
    }
    let invalid = || {
        "text/notify options must be an object with optional boolean metadata; text also accepts nonnegative safe-integer max_tokens".to_string()
    };
    if options.is_array() || options.is_null() || options.is_function() {
        return Err(invalid());
    }
    let object = v8::Local::<v8::Object>::try_from(options).map_err(|_| invalid())?;
    let keys = object
        .get_own_property_names(
            scope,
            v8::GetPropertyNamesArgs {
                property_filter: v8::PropertyFilter::ALL_PROPERTIES,
                ..Default::default()
            },
        )
        .ok_or_else(invalid)?;
    for index in 0..keys.length() {
        let key = keys.get_index(scope, index).ok_or_else(invalid)?;
        if !key.is_string()
            || !matches!(
                key.to_rust_string_lossy(scope).as_str(),
                "metadata" | "max_tokens"
            )
        {
            return Err(invalid());
        }
    }
    let key = v8::String::new(scope, "metadata").ok_or_else(invalid)?;
    let metadata = object.get(scope, key.into()).ok_or_else(invalid)?;
    let metadata = if metadata.is_undefined() {
        ExecutionOutputMetadata::Hidden
    } else if metadata.is_boolean() {
        if metadata.boolean_value(scope) {
            ExecutionOutputMetadata::Included
        } else {
            ExecutionOutputMetadata::Hidden
        }
    } else {
        return Err(invalid());
    };
    let max_tokens = output_max_tokens(scope, object)?;
    Ok(TextOptions {
        metadata,
        max_tokens,
    })
}

fn output_max_tokens(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
) -> Result<Option<u64>, String> {
    let invalid = || "text max_tokens must be a nonnegative safe integer".to_string();
    let key = v8::String::new(scope, "max_tokens").ok_or_else(invalid)?;
    let value = object.get(scope, key.into()).ok_or_else(invalid)?;
    if value.is_undefined() {
        return Ok(None);
    }
    if !value.is_number() {
        return Err(invalid());
    }
    let number = value.number_value(scope).ok_or_else(invalid)?;
    if !number.is_finite()
        || number < 0.0
        || number.fract() != 0.0
        || number > 9_007_199_254_740_991.0
    {
        return Err(invalid());
    }
    u64::try_from(value.integer_value(scope).ok_or_else(invalid)?)
        .map(Some)
        .map_err(|_| invalid())
}

/// The settled call `value` still is.
fn settled(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
) -> Option<SettledCall> {
    if let Some(result) = native_result(scope, value) {
        return Some(SettledCall::Execution(result));
    }
    McpText::project(&fields(scope, value, Origin::Mcp)?).map(SettledCall::Mcp)
}

pub(super) fn native_result(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
) -> Option<NativeExecutionResult> {
    let fields = fields(scope, value, Origin::Execution)?;
    if fields
        .get("original_token_count")
        .and_then(Value::as_u64)
        .is_some_and(|count| count > 9_007_199_254_740_991)
    {
        return None;
    }
    serde_json::from_value(Value::Object(fields)).ok()
}

/// The fields of a result still branded `origin`; `None` once the script reshaped it.
fn fields(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
    origin: Origin,
) -> Option<Map<String, Value>> {
    let object = v8::Local::<v8::Object>::try_from(value).ok()?;
    let identity = identity(scope, origin);
    if object.has_private(scope, identity) != Some(true) {
        return None;
    }
    let to_json = v8::String::new(scope, "toJSON")?;
    if object.has(scope, to_json.into())? {
        return None;
    }
    // Accessors and custom serialization opt out. Inspect data properties once,
    // without retaining another body or invoking getters during presentation.
    let keys = object.get_own_property_names(
        scope,
        v8::GetPropertyNamesArgs {
            property_filter: v8::PropertyFilter::ALL_PROPERTIES,
            ..Default::default()
        },
    )?;
    let value_key = v8::String::new(scope, "value")?;
    let mut fields = Map::new();
    for index in 0..keys.length() {
        let key = keys.get_index(scope, index)?;
        if !key.is_string() {
            return None;
        }
        let name = key.to_rust_string_lossy(scope);
        let key = v8::Local::<v8::Name>::try_from(key).ok()?;
        let descriptor = object.get_own_property_descriptor(scope, key)?;
        let descriptor = v8::Local::<v8::Object>::try_from(descriptor).ok()?;
        if descriptor.has_own_property(scope, value_key.into()) != Some(true) {
            return None;
        }
        let field = descriptor.get(scope, value_key.into())?;
        if !origin.admits(&name, field) {
            return None;
        }
        let decoded = v8_value_to_json(scope, field).ok()??;
        if field.is_number() && decoded.is_null() {
            return None;
        }
        fields.insert(name, decoded);
    }
    Some(fields)
}

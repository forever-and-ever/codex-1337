use super::code_mode_name_for_tool_name;
use super::tool_spec_to_code_mode_tool_definition;
use crate::AdditionalProperties;
use crate::FreeformTool;
use crate::FreeformToolFormat;
use crate::JsonSchema;
use crate::ResponsesApiNamespace;
use crate::ResponsesApiNamespaceTool;
use crate::ResponsesApiTool;
use crate::ToolName;
use crate::ToolSpec;
use pretty_assertions::assert_eq;
use serde_json::json;
use std::collections::BTreeMap;

fn augment_tool_spec_for_code_mode(spec: ToolSpec) -> ToolSpec {
    super::augment_tool_spec_for_code_mode(spec, Default::default())
}

#[test]
fn code_mode_materializes_mcp_output_schemas() {
    let output = json!({"type": "object", "properties": {"ok": {"type": "boolean"}}});
    let mut tool = rmcp::model::Tool::new(
        "lookup_order",
        "Look up an order",
        std::sync::Arc::new(rmcp::model::object(json!({"type": "object"}))),
    );
    tool.output_schema = Some(std::sync::Arc::new(rmcp::model::object(output.clone())));
    let parsed = crate::mcp_tool_to_responses_api_tool(
        &ToolName::plain("lookup_order"),
        &tool,
        /*schema_max_bytes*/ None,
    )
    .unwrap();
    let eager = ResponsesApiTool {
        output_schema: Some(crate::mcp_call_tool_result_output_schema(output).into()),
        ..parsed.clone()
    };
    assert_eq!(
        super::collect_code_mode_tool_definitions(
            [&ToolSpec::Function(parsed)],
            Default::default(),
        ),
        super::collect_code_mode_tool_definitions([&ToolSpec::Function(eager)], Default::default(),),
    );
}

#[test]
fn code_mode_keeps_input_constraints_when_native_compaction_drops_them() {
    use codex_code_mode::SchemaComposition;

    let source = json!({
        "type": "object",
        "properties": {
            "a/~": {"allOf": [{"properties": {}}, {"type": "object", "properties": {}}]},
            "timeoutMs": {"type": "integer", "minimum": 0, "maximum": 120000},
            "targets": {"type": "array", "maxItems": 8, "items": {"type": "string", "minLength": 1}},
            "ops": {"type": "array", "items": {"$ref": "#/$defs/Op"}}
        },
        "$defs": {"Op": {"oneOf": [
            {"type": "object", "properties": {"op": {"type": "string", "enum": ["start"]}}, "required": ["op"]},
            {"type": "object", "properties": {"op": {"type": "string", "enum": ["stop"]}}, "required": ["op"]}
        ]}}
    });
    let options = super::CodeModeSchemaOptions {
        composition: SchemaComposition::IntersectSiblings,
    };
    let parse =
        |budget| crate::json_schema::parse_external_tool_input_schema(&source, budget).unwrap();
    let schema = parse(/*budget*/ None);
    assert_eq!(options.input_schema(&schema), Some(source.clone()));

    let dynamic =
        crate::parse_dynamic_tool(&codex_protocol::dynamic_tools::DynamicToolFunctionSpec {
            name: "sample".into(),
            description: "Read sample data.".into(),
            input_schema: source.clone(),
            output_schema: None,
            defer_loading: true,
        })
        .unwrap();
    assert_eq!(
        options.input_schema(&dynamic.input_schema),
        Some(source.clone())
    );

    // The native Responses schema stays normalized. Both Code Mode
    // compositions must expose constraints enforced by the tool.
    let responses = serde_json::to_value(crate::parse_tool_input_schema(&source).unwrap()).unwrap();
    assert_eq!(serde_json::to_value(&schema).unwrap(), responses);
    assert!(
        responses["properties"]["timeoutMs"]
            .get("maximum")
            .is_none()
    );
    let mut legacy = source.clone();
    legacy["properties"]["a/~"]["allOf"][0]["type"] = json!("object");
    assert_eq!(
        super::CodeModeSchemaOptions::default().input_schema(&schema),
        Some(legacy)
    );

    let compacted = parse(Some(1));
    let native = serde_json::to_value(&compacted).unwrap();
    assert_eq!(native["properties"]["ops"]["items"], json!({}));
    assert!(native.get("$defs").is_none());
    assert_eq!(options.input_schema(&compacted), Some(source));
}

#[test]
fn code_mode_tool_names_do_not_prefix_the_default_namespace() {
    for tool_name in [
        ToolName::plain("apply_patch"),
        ToolName::namespaced("", "apply_patch"),
        ToolName::namespaced("functions", "apply_patch"),
    ] {
        assert_eq!(code_mode_name_for_tool_name(&tool_name), "apply_patch");
        assert_eq!(tool_name.to_string(), "apply_patch");
    }

    // Diagnostic qualification must not become the code-mode callable alias.
    let tool_name = ToolName::namespaced("editor", "apply_patch");
    assert_eq!(tool_name.to_string(), "editor.apply_patch");
    assert_eq!(
        code_mode_name_for_tool_name(&tool_name),
        "editor__apply_patch"
    );
    let opaque_alias = ToolName::plain("editor__apply_patch");
    assert_eq!(opaque_alias.to_string(), "editor__apply_patch");
}

#[test]
fn augment_tool_spec_for_code_mode_augments_function_tools() {
    assert_eq!(
        augment_tool_spec_for_code_mode(ToolSpec::Function(ResponsesApiTool {
            name: "lookup_order".to_string(),
            description: "Look up an order".to_string(),
            strict: false,
            defer_loading: Some(true),
            parameters: JsonSchema::object(
                BTreeMap::from([(
                    "order_id".to_string(),
                    JsonSchema::string(/*description*/ None),
                )]),
                Some(vec!["order_id".to_string()]),
                Some(AdditionalProperties::Boolean(false))
            ),
            output_schema: Some(
                json!({
                    "type": "object",
                    "properties": {
                        "ok": {"type": "boolean"}
                    },
                    "required": ["ok"],
                })
                .into()
            ),
        })),
        ToolSpec::Function(ResponsesApiTool {
            name: "lookup_order".to_string(),
            description: r#"Call: await tools.lookup_order(args).
Parameters: object
  order_id (required): string
  Other fields forbidden.
Returns: object
  ok (required): boolean

Look up an order"#
                .to_string(),
            strict: false,
            defer_loading: Some(true),
            parameters: JsonSchema::object(
                BTreeMap::from([(
                    "order_id".to_string(),
                    JsonSchema::string(/*description*/ None),
                )]),
                Some(vec!["order_id".to_string()]),
                Some(AdditionalProperties::Boolean(false))
            ),
            output_schema: Some(
                json!({
                    "type": "object",
                    "properties": {
                        "ok": {"type": "boolean"}
                    },
                    "required": ["ok"],
                })
                .into()
            ),
        })
    );
}

#[test]
fn augment_tool_spec_for_code_mode_preserves_exec_tool_description() {
    assert_eq!(
        augment_tool_spec_for_code_mode(ToolSpec::Freeform(FreeformTool {
            name: codex_code_mode::PUBLIC_TOOL_NAME.to_string(),
            description: "Run code".to_string(),
            defer_loading: None,
            format: FreeformToolFormat {
                r#type: "grammar".to_string(),
                syntax: "lark".to_string(),
                definition: "start: \"exec\"".to_string(),
            },
        })),
        ToolSpec::Freeform(FreeformTool {
            name: codex_code_mode::PUBLIC_TOOL_NAME.to_string(),
            description: "Run code".to_string(),
            defer_loading: None,
            format: FreeformToolFormat {
                r#type: "grammar".to_string(),
                syntax: "lark".to_string(),
                definition: "start: \"exec\"".to_string(),
            },
        })
    );
}

#[test]
fn tool_spec_to_code_mode_tool_definition_returns_augmented_nested_tools() {
    let spec = ToolSpec::Freeform(FreeformTool {
        name: "apply_patch".to_string(),
        description: "Apply a patch".to_string(),
        defer_loading: None,
        format: FreeformToolFormat {
            r#type: "grammar".to_string(),
            syntax: "lark".to_string(),
            definition: "start: \"patch\"".to_string(),
        },
    });

    assert_eq!(
        tool_spec_to_code_mode_tool_definition(&spec),
        Some(codex_code_mode::ToolDefinition {
            summary: "Apply a patch".to_string(),
            name: "apply_patch".to_string(),
            tool_name: ToolName::plain("apply_patch"),
            description:
                r#"Call: await tools.apply_patch(input). Input is a raw string, not a JSON envelope.
Returns: no declared shape.

Apply a patch"#
                    .to_string(),
            kind: codex_code_mode::CodeModeToolKind::Freeform,
            input_schema: None,
            output_schema: None,
        })
    );
}

#[test]
fn tool_spec_to_code_mode_tool_definition_supports_namespaced_custom_tools() {
    let spec = ToolSpec::Namespace(ResponsesApiNamespace {
        name: "editor".to_string(),
        description: "Editing tools".to_string(),
        tools: vec![ResponsesApiNamespaceTool::Custom(FreeformTool {
            name: "apply_patch".to_string(),
            description: "Apply a patch".to_string(),
            defer_loading: None,
            format: FreeformToolFormat {
                r#type: "grammar".to_string(),
                syntax: "lark".to_string(),
                definition: "start: \"patch\"".to_string(),
            },
        })],
    });

    assert_eq!(
        tool_spec_to_code_mode_tool_definition(&spec),
        Some(codex_code_mode::ToolDefinition {
            summary: "Apply a patch".to_string(),
            name: "editor__apply_patch".to_string(),
            tool_name: ToolName::namespaced("editor", "apply_patch"),
            description: r#"Call: await tools.editor__apply_patch(input). Input is a raw string, not a JSON envelope.
Returns: no declared shape.

Apply a patch"#
                .to_string(),
            kind: codex_code_mode::CodeModeToolKind::Freeform,
            input_schema: None,
            output_schema: None,
        })
    );
    let definitions = super::collect_code_mode_tool_definitions([&spec], Default::default());
    let [definition] = definitions.as_slice() else {
        panic!("expected the namespaced custom tool");
    };
    let metadata = codex_code_mode::enabled_tool_metadata(definition.clone());
    assert_eq!(metadata.summary, "Apply a patch");
    assert_eq!(
        metadata.description,
        concat!(
            "Call: await tools.editor__apply_patch(input). Input is a raw string, not a JSON envelope.\n",
            "Returns: no declared shape.\n\nApply a patch\n\nEditing tools"
        )
    );
}

#[test]
fn tool_search_spec_converts_to_a_callable_code_mode_definition() {
    let definition = tool_spec_to_code_mode_tool_definition(&ToolSpec::ToolSearch {
        execution: "client".to_string(),
        description: "Native tool discovery".to_string(),
        parameters: JsonSchema::object(
            BTreeMap::from([(
                "query".to_string(),
                JsonSchema::string(/*description*/ None),
            )]),
            Some(vec!["query".to_string()]),
            Some(AdditionalProperties::Boolean(false)),
        ),
    })
    .expect("tool search should be callable from Code Mode");
    assert_eq!(
        (
            &definition.name,
            &definition.tool_name,
            &definition.input_schema,
        ),
        (
            &"tool_search".to_string(),
            &ToolName::plain("tool_search"),
            &Some(json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                },
                "required": ["query"],
                "additionalProperties": false,
            })),
        ),
    );
    assert!(definition.description.contains("query (required): string"));
    assert!(!definition.description.contains("Native tool discovery"));
}

//! Names the arguments of a call that have the wrong type. The library's own message
//! does not.

use rmcp::model::{CallToolResult, ContentBlock, JsonObject, Tool};
use serde_json::Value;

/// The answer to a call with arguments of the wrong type, or `None` when all fit.
pub fn wrong_types(tool: Option<&Tool>, arguments: Option<&JsonObject>) -> Option<CallToolResult> {
    let tool = tool?;
    let fields = tool.input_schema.get("properties")?;
    let wrong: Vec<String> = arguments?
        .iter()
        .filter_map(|(name, value)| {
            let expected: Vec<&str> = match fields.get(name)?.get("type")? {
                Value::String(one) => vec![one],
                Value::Array(several) => several.iter().filter_map(Value::as_str).collect(),
                _ => return None,
            };
            let given = type_name(value);
            let fits =
                expected.contains(&given) || (given == "integer" && expected.contains(&"number"));
            (!fits).then(|| {
                format!(
                    "- `{name}`: expected {}, got {given}",
                    expected.join(" or ")
                )
            })
        })
        .collect();
    (!wrong.is_empty()).then(|| {
        let text = format!(
            "{} got the wrong type for:\n{}",
            tool.name,
            wrong.join("\n")
        );
        CallToolResult::error(vec![ContentBlock::text(text)])
    })
}

fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(number) if number.is_f64() => "number",
        Value::Number(_) => "integer",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tool() -> Tool {
        let schema = json!({
            "type": "object",
            "properties": {
                "data": {"type": ["object", "null"]},
                "size": {"type": "number"},
                "pages": {"type": "array"},
                "any": {},
            },
        });
        let schema = schema.as_object().cloned().unwrap_or_default();
        Tool::new("render", "", std::sync::Arc::new(schema))
    }

    #[test]
    fn every_argument_of_the_wrong_type_is_named() {
        let given = json!({"data": "{}", "pages": {}, "size": 1, "any": "x", "other": 1});
        let answer = wrong_types(Some(&tool()), given.as_object()).expect("an answer");
        assert_eq!(answer.is_error, Some(true));
        assert_eq!(
            answer.content[0].as_text().map(|text| text.text.as_str()),
            Some(
                "render got the wrong type for:\n\
                 - `data`: expected object or null, got string\n\
                 - `pages`: expected array, got object"
            )
        );
        let fine = json!({"data": null, "size": 1.5, "pages": []});
        assert!(wrong_types(Some(&tool()), fine.as_object()).is_none());
    }
}

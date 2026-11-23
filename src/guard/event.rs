//! The hook event Claude Code sends the guard on stdin, parsed strictly: an event
//! of the wrong shape is an error, and the guard refuses it.

use serde_json::{Map, Value};
use std::path::PathBuf;

/// A `PreToolUse` event: the four fields the guard decides on (others are ignored).
#[derive(Debug, Clone, PartialEq)]
pub struct HookEvent {
    pub hook_event_name: String,
    pub tool_name: String,
    pub tool_input: Map<String, Value>,
    pub cwd: PathBuf,
}

fn string(obj: &Map<String, Value>, key: &str) -> Result<String, String> {
    match obj.get(key) {
        Some(Value::String(s)) => Ok(s.clone()),
        Some(_) => Err(format!("the hook event's {key} is not a string")),
        None => Err(format!("the hook event has no {key}")),
    }
}

impl HookEvent {
    /// Errs if the bytes are not a JSON object, if `hook_event_name`, `tool_name`
    /// or `cwd` is missing or not a string, if `tool_input` is missing or not an
    /// object, if the event is not `PreToolUse`, or if `cwd` is not absolute.
    pub fn parse(bytes: &[u8]) -> Result<HookEvent, String> {
        let value: Value = serde_json::from_slice(bytes)
            .map_err(|e| format!("the hook event is not valid JSON: {e}"))?;
        let Value::Object(obj) = value else {
            return Err("the hook event is not a JSON object".to_string());
        };
        let hook_event_name = string(&obj, "hook_event_name")?;
        if hook_event_name != "PreToolUse" {
            return Err(format!(
                "the hook event is {hook_event_name:?}, not \"PreToolUse\""
            ));
        }
        let tool_name = string(&obj, "tool_name")?;
        let tool_input = match obj.get("tool_input") {
            Some(Value::Object(m)) => m.clone(),
            Some(_) => return Err("the hook event's tool_input is not an object".to_string()),
            None => return Err("the hook event has no tool_input".to_string()),
        };
        let cwd = PathBuf::from(string(&obj, "cwd")?);
        if !cwd.is_absolute() {
            return Err(format!(
                "the hook event's cwd {:?} is not absolute",
                cwd.display()
            ));
        }
        Ok(HookEvent {
            hook_event_name,
            tool_name,
            tool_input,
            cwd,
        })
    }
}

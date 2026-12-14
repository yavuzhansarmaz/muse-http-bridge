//! Tool-name aliasing for the Responses API.
//!
//! Subscription keys are rejected when tool names collide with Muse
//! builtin names. Known names are renamed on the way out and restored on
//! the way back; reasoning items are dropped. Including the collision rule:
//! an alias that is already taken gets a `_2`, `_3`, ... suffix.

use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

/// Built-in alias table (Pi-verified list + invented `_content` aliases).
pub fn builtin_aliases() -> Vec<(&'static str, &'static str)> {
    vec![
        ("bash", "execute_command"),
        ("shell", "execute_shell"),
        ("web_search", "search_web"),
        ("workflow", "run_workflow"),
        ("get_goal", "fetch_goal"),
        ("read_file", "read_file_content"),
        ("write_file", "write_file_content"),
        ("edit_file", "edit_file_content"),
        ("search", "search_content"),
        ("grep", "search_text"),
        ("list_files", "list_directory"),
        ("glob", "list_files_content"),
        ("glob_files", "list_files_content"),
        ("grep_files", "search_text_content"),
        ("web_fetch", "fetch_web_content"),
        ("ask_user_question", "ask_question"),
        ("vision", "analyze_image_content"),
        ("install_skill", "install_skill_tool"),
        ("subagent", "delegate_subagent"),
        ("toolbox", "open_toolbox"),
        ("read_tool_result", "read_stored_result_content"),
        ("enter_worktree", "enter_worktree_tool"),
        ("load_skill", "load_skill_content"),
        ("read_process_output", "read_process_output_content"),
        ("show_image", "show_image_content"),
        ("smelt_reload", "reload_smelt_config"),
        ("stop_process", "stop_process_tool"),
        ("switch_cwd", "switch_directory"),
        ("apply_patch", "apply_patch_content"),
    ]
}

/// Full alias map: builtins plus `EXTRA_ALIASES=name=alias,...` overrides.
pub fn alias_map() -> HashMap<String, String> {
    let mut map: HashMap<String, String> = builtin_aliases()
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    if let Ok(extra) = std::env::var("EXTRA_ALIASES") {
        for pair in extra.split(',') {
            if let Some((k, v)) = pair.split_once('=') {
                let (k, v) = (k.trim(), v.trim());
                if !k.is_empty() && !v.is_empty() {
                    map.insert(k.to_string(), v.to_string());
                }
            }
        }
    }
    map
}

fn collect_name(value: Option<&Value>, occupied: &mut HashSet<String>) {
    if let Some(Value::String(name)) = value {
        occupied.insert(name.clone());
    }
}

/// Build the alias -> original map for names actually rewritten here,
/// assigning suffixed aliases on collision.
pub fn build_reverse(body: &Value, aliases: &HashMap<String, String>) -> HashMap<String, String> {
    let mut occupied: HashSet<String> = HashSet::new();
    let empty = vec![];
    let tools = body.get("tools").and_then(Value::as_array).unwrap_or(&empty);
    for tool in tools {
        collect_name(tool.get("name"), &mut occupied);
        if let Some(f) = tool.get("function") {
            collect_name(f.get("name"), &mut occupied);
        }
    }
    if let Some(input) = body.get("input").and_then(Value::as_array) {
        for item in input {
            collect_name(item.get("name"), &mut occupied);
        }
    }

    let mut reverse: HashMap<String, String> = HashMap::new();
    let mut used: HashSet<String> = HashSet::new();
    for tool in tools {
        let mut names: Vec<String> = vec![];
        if let Some(Value::String(n)) = tool.get("name") {
            names.push(n.clone());
        }
        if let Some(f) = tool.get("function") {
            if let Some(Value::String(n)) = f.get("name") {
                names.push(n.clone());
            }
        }
        for name in names {
            let Some(alias) = aliases.get(&name) else { continue };
            if alias == &name {
                continue;
            }
            let mut target = alias.clone();
            let mut suffix = 2;
            while (occupied.contains(&target) || used.contains(&target))
                && reverse.get(&target).map(String::as_str) != Some(name.as_str())
            {
                target = format!("{alias}_{suffix}");
                suffix += 1;
            }
            reverse.insert(target.clone(), name);
            used.insert(target);
        }
    }
    reverse
}

/// Rename tool names in a request body; drops reasoning input items.
/// Returns the alias -> original map for response renaming.
pub fn rename_request(body: &mut Value, aliases: &HashMap<String, String>) -> HashMap<String, String> {
    let reverse = build_reverse(body, aliases);
    if reverse.is_empty() {
        return reverse;
    }
    let alias_of = |name: &str| -> String {
        for (a, o) in &reverse {
            if o == name {
                return a.clone();
            }
        }
        name.to_string()
    };
    if let Some(tools) = body.get_mut("tools").and_then(Value::as_array_mut) {
        for tool in tools.iter_mut() {
            rename_name_field(tool, &alias_of);
            if let Some(f) = tool.get_mut("function") {
                rename_name_field(f, &alias_of);
            }
        }
    }
    if let Some(input) = body.get_mut("input").and_then(Value::as_array_mut) {
        input.retain(|it| it.get("type").and_then(Value::as_str) != Some("reasoning"));
        for item in input.iter_mut() {
            if item.get("type").and_then(Value::as_str) == Some("function_call") {
                rename_name_field(item, &alias_of);
            }
        }
    }
    if let Some(choice) = body.get_mut("tool_choice") {
        rename_name_field(choice, &alias_of);
        if let Some(tools) = choice.get_mut("tools").and_then(Value::as_array_mut) {
            for t in tools.iter_mut() {
                rename_name_field(t, &alias_of);
            }
        }
    }
    reverse
}

fn rename_name_field(obj: &mut Value, alias_of: &dyn Fn(&str) -> String) {
    if let Some(Value::String(n)) = obj.get("name").cloned() {
        if let Some(slot) = obj.get_mut("name") {
            *slot = Value::String(alias_of(&n));
        }
    }
}

/// Restore original names in a response object (recursive).
pub fn rename_response_names(value: &mut Value, reverse: &HashMap<String, String>) {
    match value {
        Value::Object(map) => {
            if let Some(Value::String(n)) = map.get("name").cloned() {
                if let Some(orig) = reverse.get(&n) {
                    map.insert("name".to_string(), Value::String(orig.clone()));
                }
            }
            for v in map.values_mut() {
                rename_response_names(v, reverse);
            }
        }
        Value::Array(items) => {
            for v in items.iter_mut() {
                rename_response_names(v, reverse);
            }
        }
        _ => {}
    }
}

/// Drop reasoning items from a response `output` array.
pub fn drop_reasoning_output(output: &mut Vec<Value>) {
    output.retain(|o| o.get("type").and_then(Value::as_str) != Some("reasoning"));
}

/// True when a streamed event carries a reasoning item or event type.
pub fn is_reasoning_event(event: &Map<String, Value>) -> bool {
    if let Some(Value::String(t)) = event.get("type") {
        if t.starts_with("response.reasoning") {
            return true;
        }
    }
    event
        .get("item")
        .and_then(|i| i.get("type"))
        .and_then(Value::as_str)
        == Some("reasoning")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn aliases() -> HashMap<String, String> {
        builtin_aliases()
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn builtin_names_renamed() {
        let mut body = json!({"tools": [{"name": "bash"}, {"name": "read_file"},
                                        {"name": "write_file"}]});
        let reverse = rename_request(&mut body, &aliases());
        let names: Vec<&str> = body["tools"].as_array().unwrap()
            .iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["execute_command", "read_file_content", "write_file_content"]);
        assert_eq!(reverse["execute_command"], "bash");
    }

    #[test]
    fn unknown_name_untouched() {
        let mut body = json!({"tools": [{"name": "my_custom_tool"}]});
        let reverse = rename_request(&mut body, &aliases());
        assert_eq!(body["tools"][0]["name"], "my_custom_tool");
        assert!(reverse.is_empty());
    }

    #[test]
    fn function_wrapper_and_tool_choice() {
        let mut body = json!({
            "tools": [{"function": {"name": "grep"}}],
            "tool_choice": {"name": "grep"}});
        rename_request(&mut body, &aliases());
        assert_eq!(body["tools"][0]["function"]["name"], "search_text");
        assert_eq!(body["tool_choice"]["name"], "search_text");
    }

    #[test]
    fn replay_and_reasoning_input() {
        let mut body = json!({
            "tools": [{"name": "bash"}],
            "input": [{"type": "reasoning", "id": "rs_1"},
                      {"type": "function_call", "name": "bash"}]});
        rename_request(&mut body, &aliases());
        assert_eq!(body["input"].as_array().unwrap().len(), 1);
        assert_eq!(body["input"][0]["name"], "execute_command");
    }

    #[test]
    fn alias_collision_gets_suffix() {
        let mut body = json!({"tools": [{"name": "bash"}, {"name": "execute_command"}]});
        let reverse = rename_request(&mut body, &aliases());
        let names: Vec<&str> = body["tools"].as_array().unwrap()
            .iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["execute_command_2", "execute_command"]);
        assert_eq!(reverse["execute_command_2"], "bash");
    }

    #[test]
    fn glob_pair_not_conflated() {
        let mut body = json!({"tools": [{"name": "glob"}, {"name": "glob_files"}]});
        let reverse = rename_request(&mut body, &aliases());
        let names: Vec<&str> = body["tools"].as_array().unwrap()
            .iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_ne!(names[0], names[1]);
        assert_eq!(reverse[names[0]], "glob");
        assert_eq!(reverse[names[1]], "glob_files");
    }

    #[test]
    fn response_names_restored() {
        let reverse: HashMap<String, String> =
            [("execute_command".into(), "bash".into())].into_iter().collect();
        let mut evt = json!({"item": {"type": "function_call", "name": "execute_command"},
                             "other": {"name": "kept"}});
        rename_response_names(&mut evt, &reverse);
        assert_eq!(evt["item"]["name"], "bash");
        assert_eq!(evt["other"]["name"], "kept");
    }

    #[test]
    fn reasoning_output_dropped() {
        let mut out = vec![json!({"type": "reasoning"}), json!({"type": "message"})];
        drop_reasoning_output(&mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["type"], "message");
    }
}

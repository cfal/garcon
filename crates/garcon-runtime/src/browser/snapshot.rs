use std::collections::HashMap;

use garcon_contract::browser::BROWSER_MAX_SNAPSHOT_CHARS;
use serde_json::Value;

const MAX_LABEL_CHARS: usize = 200;
pub(super) const MAX_NODES: usize = 8192;
const TRUNCATION_NOTICE: &str = "- (snapshot truncated; use evaluate to inspect omitted content)";

const FLATTENED_ROLES: &[&str] = &[
    "RootWebArea",
    "WebArea",
    "generic",
    "none",
    "presentation",
    "paragraph",
    "LayoutTable",
    "LayoutTableRow",
    "LayoutTableCell",
    "Section",
    "div",
];

const SKIPPED_ROLES: &[&str] = &["InlineTextBox", "LineBreak"];

const STATE_PROPERTIES: &[&str] = &[
    "checked", "disabled", "expanded", "selected", "pressed", "required", "level",
];

pub(super) struct FrameTree {
    pub label: Option<String>,
    pub nodes: Vec<Value>,
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct RenderedSnapshot {
    pub text: String,
    pub truncated: bool,
    pub refs: Vec<(String, i64, usize)>,
}

pub(super) fn render(frames: &[FrameTree], issued_refs: usize) -> RenderedSnapshot {
    let mut output = Renderer {
        issued_refs,
        ..Renderer::default()
    };
    let mut remaining = MAX_NODES;
    for (index, frame) in frames.iter().enumerate() {
        output.frame_index = index;
        let base_depth = match &frame.label {
            Some(label) => {
                if !output.line(0, &format!("- iframe \"{}\"", quote(label))) {
                    break;
                }
                1
            }
            None => 0,
        };
        let count = remaining.min(frame.nodes.len());
        remaining -= count;
        if !output.frame(&frame.nodes[..count], base_depth) {
            break;
        }
        if count < frame.nodes.len() {
            output.truncated = true;
            break;
        }
    }
    if output.truncated {
        output.text.push_str(TRUNCATION_NOTICE);
        output.text.push('\n');
    }
    RenderedSnapshot {
        text: output.text,
        truncated: output.truncated,
        refs: output.refs,
    }
}

#[derive(Default)]
struct Renderer {
    issued_refs: usize,
    text: String,
    chars: usize,
    truncated: bool,
    refs: Vec<(String, i64, usize)>,
    frame_index: usize,
}

impl Renderer {
    fn line(&mut self, depth: usize, content: &str) -> bool {
        let length = depth * 2 + content.chars().count() + 1;
        if self.chars + length > BROWSER_MAX_SNAPSHOT_CHARS {
            self.truncated = true;
            return false;
        }
        self.chars += length;
        self.text.extend(std::iter::repeat_n(' ', depth * 2));
        self.text.push_str(content);
        self.text.push('\n');
        true
    }

    fn frame(&mut self, nodes: &[Value], base_depth: usize) -> bool {
        let by_id: HashMap<&str, &Value> = nodes
            .iter()
            .filter_map(|node| Some((node.get("nodeId")?.as_str()?, node)))
            .collect();
        let Some(root) = nodes
            .iter()
            .find(|node| node.get("parentId").is_none())
            .or_else(|| nodes.first())
        else {
            return true;
        };
        let mut stack: Vec<(&Value, usize, String)> = vec![(root, base_depth, String::new())];
        while let Some((node, depth, parent_name)) = stack.pop() {
            let role = string_field(node, "role");
            if SKIPPED_ROLES.contains(&role) {
                continue;
            }
            let name = clip(string_field(node, "name"));
            let ignored = node.get("ignored").and_then(Value::as_bool) == Some(true);
            let mut child_depth = depth;
            let mut child_parent_name = parent_name.clone();
            if !ignored && role == "StaticText" {
                if !name.is_empty()
                    && name != parent_name
                    && !self.line(depth, &format!("- text \"{}\"", quote(&name)))
                {
                    return false;
                }
            } else if !ignored && !FLATTENED_ROLES.contains(&role) && !role.is_empty() {
                let committed = self.refs.len();
                let description = self.describe(node, role, &name);
                if !self.line(depth, &description) {
                    self.refs.truncate(committed);
                    return false;
                }
                child_depth = depth + 1;
                child_parent_name = name;
            }
            let children: Vec<&Value> = node
                .get("childIds")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|id| by_id.get(id.as_str()?).copied())
                .collect();
            for child in children.into_iter().rev() {
                stack.push((child, child_depth, child_parent_name.clone()));
            }
        }
        true
    }

    fn describe(&mut self, node: &Value, role: &str, name: &str) -> String {
        let mut line = format!("- {role}");
        if !name.is_empty() {
            line.push_str(&format!(" \"{}\"", quote(name)));
        }
        for property in node
            .get("properties")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let property_name = property.get("name").and_then(Value::as_str).unwrap_or("");
            if !STATE_PROPERTIES.contains(&property_name) {
                continue;
            }
            match property.pointer("/value/value") {
                Some(Value::Bool(true)) => line.push_str(&format!(" [{property_name}]")),
                Some(Value::String(state)) if state == "true" => {
                    line.push_str(&format!(" [{property_name}]"));
                }
                Some(Value::String(state)) if state == "mixed" => {
                    line.push_str(&format!(" [{property_name}=mixed]"));
                }
                Some(Value::Number(level)) if property_name == "level" => {
                    line.push_str(&format!(" [level={level}]"));
                }
                _ => {}
            }
        }
        if !matches!(role, "Iframe" | "IframePresentational" | "Frame")
            && let Some(backend) = node.get("backendDOMNodeId").and_then(Value::as_i64)
        {
            let reference = format!("e{}", self.issued_refs + self.refs.len() + 1);
            line.push_str(&format!(" [ref={reference}]"));
            self.refs.push((reference, backend, self.frame_index));
        }
        let value = clip(string_field(node, "value"));
        if !value.is_empty() && value != name {
            line.push_str(&format!(": {}", single_line(&value)));
        }
        line
    }
}

fn string_field<'a>(node: &'a Value, field: &str) -> &'a str {
    node.get(field)
        .and_then(|value| value.get("value"))
        .and_then(Value::as_str)
        .unwrap_or("")
}

fn clip(text: &str) -> String {
    let text = single_line(text.trim());
    if text.chars().count() <= MAX_LABEL_CHARS {
        return text;
    }
    let mut clipped: String = text.chars().take(MAX_LABEL_CHARS).collect();
    clipped.push('…');
    clipped
}

fn single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn quote(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn node(id: &str, parent: Option<&str>, role: &str, name: &str, children: &[&str]) -> Value {
        let mut value = json!({
            "nodeId": id,
            "ignored": false,
            "role": {"type": "role", "value": role},
            "name": {"type": "computedString", "value": name},
            "childIds": children,
        });
        if let Some(parent) = parent {
            value["parentId"] = json!(parent);
        }
        value
    }

    #[test]
    fn renders_roles_names_states_values_and_refs() {
        let mut button = node("3", Some("2"), "button", "Sign in", &["4"]);
        button["backendDOMNodeId"] = json!(41);
        button["properties"] =
            json!([{"name": "disabled", "value": {"type": "boolean", "value": true}}]);
        let mut field = node("5", Some("2"), "textbox", "Email", &[]);
        field["backendDOMNodeId"] = json!(52);
        field["value"] = json!({"type": "string", "value": "a@example.com"});
        let mut heading = node("6", Some("1"), "heading", "Welcome", &[]);
        heading["backendDOMNodeId"] = json!(60);
        heading["properties"] =
            json!([{"name": "level", "value": {"type": "integer", "value": 1}}]);
        let nodes = vec![
            node("1", None, "RootWebArea", "Page", &["6", "2"]),
            node("2", Some("1"), "generic", "", &["3", "5", "7"]),
            button,
            node("4", Some("3"), "StaticText", "Sign in", &[]),
            field,
            heading,
            node("7", Some("2"), "StaticText", "Plain words", &[]),
        ];
        let rendered = render(&[FrameTree { label: None, nodes }], 0);
        assert_eq!(
            rendered.text,
            "- heading \"Welcome\" [level=1] [ref=e1]\n\
             - button \"Sign in\" [disabled] [ref=e2]\n\
             - textbox \"Email\" [ref=e3]: a@example.com\n\
             - text \"Plain words\"\n"
        );
        assert_eq!(
            rendered.refs,
            vec![
                ("e1".into(), 60, 0),
                ("e2".into(), 41, 0),
                ("e3".into(), 52, 0)
            ]
        );
        assert!(!rendered.truncated);
    }

    #[test]
    fn ignored_nodes_pass_their_children_through_and_frames_get_headers() {
        let mut ignored = node("2", Some("1"), "generic", "", &["3"]);
        ignored["ignored"] = json!(true);
        let mut link = node("3", Some("2"), "link", "Docs \"v2\"", &[]);
        link["backendDOMNodeId"] = json!(7);
        let rendered = render(
            &[
                FrameTree {
                    label: None,
                    nodes: vec![node("1", None, "RootWebArea", "", &["2"]), ignored, link],
                },
                FrameTree {
                    label: Some("https://example.com/embed".into()),
                    nodes: vec![node("9", None, "RootWebArea", "", &[])],
                },
            ],
            0,
        );
        assert_eq!(
            rendered.text,
            "- link \"Docs \\\"v2\\\"\" [ref=e1]\n- iframe \"https://example.com/embed\"\n"
        );
    }

    #[test]
    fn output_stops_at_the_character_budget() {
        let children: Vec<String> = (0..2000).map(|index| format!("c{index}")).collect();
        let child_refs: Vec<&str> = children.iter().map(String::as_str).collect();
        let mut nodes = vec![node("root", None, "RootWebArea", "", &child_refs)];
        for id in &children {
            nodes.push(node(id, Some("root"), "button", &"x".repeat(40), &[]));
            nodes.last_mut().expect("button")["backendDOMNodeId"] = json!(42);
        }
        let rendered = render(&[FrameTree { label: None, nodes }], 0);
        assert!(rendered.truncated);
        assert!(rendered.text.ends_with(&format!("{TRUNCATION_NOTICE}\n")));
        assert_eq!(rendered.refs.len(), rendered.text.matches("[ref=").count());
        assert!(
            rendered.text.chars().count()
                <= BROWSER_MAX_SNAPSHOT_CHARS + TRUNCATION_NOTICE.len() + 1
        );
    }

    #[test]
    fn deep_trees_stop_at_the_node_budget() {
        let depth = 20_000;
        let mut nodes = Vec::with_capacity(depth);
        for index in 0..depth {
            let id = index.to_string();
            let child = (index + 1).to_string();
            let parent = index.checked_sub(1).map(|parent| parent.to_string());
            let children: Vec<&str> = if index + 1 < depth {
                vec![child.as_str()]
            } else {
                vec![]
            };
            nodes.push(node(&id, parent.as_deref(), "generic", "", &children));
        }
        let rendered = render(&[FrameTree { label: None, nodes }], 0);
        assert!(rendered.truncated);
        assert!(rendered.text.contains(TRUNCATION_NOTICE));
    }
}

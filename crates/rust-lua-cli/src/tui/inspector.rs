//! The inspector pane: globals and the traceback of the last error.
//!
//! The globals are read with raw table traversal ([`Table::pairs`]) and previews are built
//! from raw [`Value`]s only, so no Lua code runs while inspecting: `__tostring` and `__index`
//! are never called. Tables expand one level at a time; a table already open on its ancestor
//! path is marked as such and cannot be expanded again, and each table is capped at
//! [`MAX_CHILDREN`] entries with a `… N more` row.
//!
//! The traceback is the `stack traceback:` part of the last error message from the REPL core,
//! one frame per line. The next successful evaluation clears it.

use rust_lua::{Lua, Table, Value};

/// The maximum number of entries loaded below one table node.
pub const MAX_CHILDREN: usize = 500;
/// The longest string preview, in characters before the quotes.
const STRING_PREVIEW_LIMIT: usize = 40;

/// One node of the globals tree.
#[derive(Clone, Debug)]
struct Node {
    label: String,
    type_name: &'static str,
    preview: String,
    value: Option<Value>,
    children: Vec<Node>,
    expanded: bool,
    loaded: bool,
    cyclic: bool,
    sentinel: bool,
}

impl Node {
    fn sentinel(label: String) -> Node {
        Node {
            label,
            type_name: "",
            preview: String::new(),
            value: None,
            children: Vec::new(),
            expanded: false,
            loaded: true,
            cyclic: false,
            sentinel: true,
        }
    }

    fn is_expandable(&self) -> bool {
        !self.sentinel && !self.cyclic && matches!(self.value, Some(Value::Table(_)))
    }
}

/// One visible row of the inspector.
#[derive(Clone, Debug)]
pub struct Row {
    /// The path from the roots to the node, used for expansion and selection.
    path: Vec<usize>,
    /// The rendered text of the row, including indentation and preview.
    pub text: String,
    /// Whether this is the `… N more` sentinel row.
    pub sentinel: bool,
    /// Whether the node was already open on its ancestor path.
    pub cyclic: bool,
}

/// The inspector's state: the globals tree, flattened rows, selection, filter and traceback.
pub struct Inspector {
    globals: Option<Table>,
    roots: Vec<Node>,
    rows: Vec<Row>,
    selected: usize,
    filter: String,
    filtering: bool,
    traceback: Vec<String>,
    /// The globals view height, set while drawing; used for PageUp/PageDown.
    view_height: usize,
}

impl Default for Inspector {
    fn default() -> Inspector {
        Inspector {
            globals: None,
            roots: Vec::new(),
            rows: Vec::new(),
            selected: 0,
            filter: String::new(),
            filtering: false,
            traceback: Vec::new(),
            view_height: 10,
        }
    }
}

impl Inspector {
    /// An empty inspector; call [`Inspector::refresh`] with a Lua state to load the globals.
    pub fn new() -> Inspector {
        Inspector::default()
    }

    /// Reads the globals again, sorted by name, and rebuilds the visible rows.
    ///
    /// Expansion state is reset, because the tables and entries may have changed; the
    /// selected row is kept if it still exists. The traceback is not touched here.
    pub fn refresh(&mut self, lua: &mut Lua) {
        let globals = lua.globals();
        let ancestors = [globals.clone()];
        self.roots = table_children(lua, &globals, &ancestors);
        self.globals = Some(globals);
        self.rebuild_rows();
    }

    /// The visible rows.
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// The selected row index (0 when there are no rows).
    pub fn selected(&self) -> usize {
        self.selected
    }

    /// The current filter text.
    pub fn filter(&self) -> &str {
        &self.filter
    }

    /// Whether the user is typing a filter.
    pub fn is_filtering(&self) -> bool {
        self.filtering
    }

    /// The last error traceback, one frame per line.
    pub fn traceback(&self) -> &[String] {
        &self.traceback
    }

    /// The last known globals view height.
    pub fn view_height(&self) -> usize {
        self.view_height
    }

    /// Records the height of the globals area while drawing.
    pub fn set_view_height(&mut self, height: usize) {
        self.view_height = height.max(1);
    }

    /// Starts typing a filter: `/`.
    pub fn begin_filter(&mut self) {
        self.filtering = true;
        self.filter.clear();
        self.rebuild_rows();
    }

    /// Stops filter editing, keeping the filter text.
    pub fn end_filter(&mut self) {
        self.filtering = false;
    }

    /// Appends a character to the filter and refilters the rows.
    pub fn push_filter(&mut self, character: char) {
        self.filter.push(character);
        self.rebuild_rows();
    }

    /// Removes the last character of the filter and refilters the rows.
    pub fn pop_filter(&mut self) {
        self.filter.pop();
        self.rebuild_rows();
    }

    /// Sets the traceback from an error message, taking its `stack traceback:` part.
    pub fn set_error(&mut self, message: &str) {
        self.traceback = parse_traceback(message);
    }

    /// Clears the last error traceback.
    pub fn clear_error(&mut self) {
        self.traceback.clear();
    }

    /// Moves the selection by `delta` rows, clamped to the visible rows.
    pub fn move_selection(&mut self, delta: isize) {
        if self.rows.is_empty() {
            self.selected = 0;
            return;
        }
        let last = self.rows.len() - 1;
        let next = (self.selected as isize).saturating_add(delta);
        self.selected = next.clamp(0, last as isize) as usize;
    }

    /// Expands or collapses the selected table node (`Enter`).
    pub fn toggle_selected(&mut self, lua: &mut Lua) {
        let Some(row) = self.rows.get(self.selected).cloned() else {
            return;
        };
        if row.sentinel {
            return;
        }
        let expanded = node_ref(&self.roots, &row.path).is_some_and(|node| node.expanded);
        let has_children_loaded = node_ref(&self.roots, &row.path).is_some_and(|node| node.loaded);
        if expanded {
            self.collapse_path(&row.path);
        } else {
            if !has_children_loaded {
                self.expand_path(&row.path, lua);
            } else {
                if let Some(node) = node_mut(&mut self.roots, &row.path) {
                    node.expanded = true;
                }
                self.rebuild_rows();
                self.select_path(&row.path);
            }
        }
    }

    /// Expands the selected table node one level (`Right`).
    pub fn expand_selected(&mut self, lua: &mut Lua) {
        let Some(row) = self.rows.get(self.selected).cloned() else {
            return;
        };
        if row.sentinel {
            return;
        }
        let already = node_ref(&self.roots, &row.path).is_some_and(|node| node.expanded);
        if already || node_ref(&self.roots, &row.path).is_none_or(|node| !node.is_expandable()) {
            return;
        }
        self.expand_path(&row.path, lua);
    }

    /// Collapses the selected node, or moves to its parent when it is not expanded (`Left`).
    pub fn collapse_selected(&mut self) {
        let Some(row) = self.rows.get(self.selected).cloned() else {
            return;
        };
        if row.sentinel {
            return;
        }
        let expanded = node_ref(&self.roots, &row.path).is_some_and(|node| node.expanded);
        if expanded {
            self.collapse_path(&row.path);
        } else if row.path.len() > 1 {
            let parent = row.path[..row.path.len() - 1].to_vec();
            self.select_path(&parent);
        }
    }

    fn expand_path(&mut self, path: &[usize], lua: &mut Lua) {
        let ancestors = self.collect_ancestors(path);
        let Some(node) = node_mut(&mut self.roots, path) else {
            return;
        };
        if !node.is_expandable() {
            return;
        }
        if !node.loaded {
            load_children(node, lua, &ancestors);
        }
        node.expanded = true;
        self.rebuild_rows();
        self.select_path(path);
    }

    fn collapse_path(&mut self, path: &[usize]) {
        if let Some(node) = node_mut(&mut self.roots, path) {
            node.expanded = false;
        }
        self.rebuild_rows();
        self.select_path(path);
    }

    fn collect_ancestors(&self, path: &[usize]) -> Vec<Table> {
        let mut ancestors = Vec::new();
        if let Some(globals) = &self.globals {
            ancestors.push(globals.clone());
        }
        let mut nodes = &self.roots;
        for &index in path {
            let Some(node) = nodes.get(index) else {
                break;
            };
            if let Some(Value::Table(table)) = &node.value {
                ancestors.push(table.clone());
            }
            nodes = &node.children;
        }
        ancestors
    }

    fn select_path(&mut self, path: &[usize]) {
        if let Some(index) = self.rows.iter().position(|row| row.path == path) {
            self.selected = index;
        }
    }

    fn rebuild_rows(&mut self) {
        let previous = self.rows.get(self.selected).map(|row| row.path.clone());
        let filter = if self.filter.is_empty() {
            None
        } else {
            Some(self.filter.to_lowercase())
        };
        let mut rows = Vec::new();
        collect_rows(
            &self.roots,
            0,
            &mut Vec::new(),
            filter.as_deref(),
            &mut rows,
        );
        self.rows = rows;
        if self.rows.is_empty() {
            self.selected = 0;
        } else if let Some(path) = previous
            && let Some(index) = self.rows.iter().position(|row| row.path == path)
        {
            self.selected = index;
        } else {
            self.selected = self.selected.min(self.rows.len() - 1);
        }
    }
}

/// Renders a row from a node.
fn row_for(node: &Node, path: Vec<usize>, depth: usize) -> Row {
    let indent = "  ".repeat(depth);
    let text = if node.sentinel {
        format!("{indent}{} ", node.label)
    } else {
        let marker = if node.cyclic {
            "↻"
        } else if node.expanded {
            "▾"
        } else if node.is_expandable() {
            "▸"
        } else {
            " "
        };
        format!(
            "{indent}{marker} {}  {}: {}",
            node.label, node.type_name, node.preview
        )
    };
    Row {
        path,
        text,
        sentinel: node.sentinel,
        cyclic: node.cyclic,
    }
}

/// Flattens the expanded nodes into rows, applying an optional lowercase filter.
///
/// Returns whether the subtree had a match; with a filter, nodes that contain a matching
/// descendant are kept as context.
fn collect_rows(
    nodes: &[Node],
    depth: usize,
    path: &mut Vec<usize>,
    filter: Option<&str>,
    out: &mut Vec<Row>,
) -> bool {
    let mut any = false;
    for (index, node) in nodes.iter().enumerate() {
        path.push(index);
        let mut child_rows = Vec::new();
        let mut child_any = false;
        if node.expanded {
            child_any = collect_rows(&node.children, depth + 1, path, filter, &mut child_rows);
        }
        let self_matches = filter.is_none_or(|filter| {
            node.label.to_lowercase().contains(filter)
                || node.preview.to_lowercase().contains(filter)
        });
        let include = filter.is_none() || self_matches || child_any;
        if include {
            out.push(row_for(node, path.clone(), depth));
            out.append(&mut child_rows);
            any = true;
        }
        path.pop();
    }
    any
}

fn node_ref<'a>(nodes: &'a [Node], path: &[usize]) -> Option<&'a Node> {
    let (first, rest) = path.split_first()?;
    let node = nodes.get(*first)?;
    if rest.is_empty() {
        Some(node)
    } else {
        node_ref(&node.children, rest)
    }
}

fn node_mut<'a>(nodes: &'a mut [Node], path: &[usize]) -> Option<&'a mut Node> {
    let (first, rest) = path.split_first()?;
    let node = nodes.get_mut(*first)?;
    if rest.is_empty() {
        Some(node)
    } else {
        node_mut(&mut node.children, rest)
    }
}

fn load_children(node: &mut Node, lua: &mut Lua, ancestors: &[Table]) {
    let Some(Value::Table(table)) = &node.value else {
        return;
    };
    node.children = table_children(lua, table, ancestors);
    node.loaded = true;
}

/// The sorted children of `table`, capped at [`MAX_CHILDREN`] with a sentinel row.
fn table_children(lua: &mut Lua, table: &Table, ancestors: &[Table]) -> Vec<Node> {
    let mut entries = match table.pairs(lua) {
        Ok(entries) => entries,
        Err(_) => return Vec::new(),
    };
    entries.sort_by_key(|(key, _)| key_label(key));
    let total = entries.len();
    let capped = total > MAX_CHILDREN;
    entries.truncate(MAX_CHILDREN);
    let mut nodes: Vec<Node> = entries
        .into_iter()
        .map(|(key, value)| make_node(lua, key_label(&key), value, ancestors))
        .collect();
    if capped {
        nodes.push(Node::sentinel(format!("… {} more", total - MAX_CHILDREN)));
    }
    nodes
}

fn make_node(lua: &mut Lua, label: String, value: Value, ancestors: &[Table]) -> Node {
    let cyclic = matches!(&value, Value::Table(table) if ancestors.iter().any(|ancestor| table.equals(ancestor)));
    let type_name = value.type_name();
    let preview = preview_value(lua, &value, cyclic);
    Node {
        label,
        type_name,
        preview,
        value: Some(value),
        children: Vec::new(),
        expanded: false,
        loaded: false,
        cyclic,
        sentinel: false,
    }
}

/// A preview of `value` built without running Lua code.
pub fn preview_value(lua: &mut Lua, value: &Value, cyclic: bool) -> String {
    match value {
        Value::Nil => "nil".to_string(),
        Value::Boolean(value) => value.to_string(),
        Value::Integer(_) | Value::Float(_) => value.to_string(),
        Value::String(bytes) => quote_truncated(bytes, STRING_PREVIEW_LIMIT),
        Value::Table(table) => {
            let entries = table.pairs(lua).map_or(0, |entries| entries.len());
            if cyclic {
                format!("table ({entries} entries) (already open)")
            } else {
                format!("table ({entries} entries)")
            }
        }
        Value::Function(_) => "function".to_string(),
        Value::Userdata(_) | Value::LightUserdata(_) => "userdata".to_string(),
        Value::Thread(_) => "thread".to_string(),
        _ => value.type_name().to_string(),
    }
}

fn quote_truncated(bytes: &[u8], limit: usize) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut quoted = String::from("\"");
    let mut truncated = false;
    for (count, character) in text.chars().enumerate() {
        if count >= limit {
            truncated = true;
            break;
        }
        match character {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\t' => quoted.push_str("\\t"),
            character if character.is_control() => {
                use std::fmt::Write;
                let _ = write!(quoted, "\\u{{{:x}}}", character as u32);
            }
            character => quoted.push(character),
        }
    }
    if truncated {
        quoted.push('…');
    }
    quoted.push('"');
    quoted
}

fn key_label(key: &Value) -> String {
    match key {
        Value::String(bytes) => String::from_utf8_lossy(bytes).into_owned(),
        Value::Integer(_) | Value::Float(_) | Value::Boolean(_) => key.to_string(),
        _ => key.type_name().to_string(),
    }
}

/// The frames of the `stack traceback:` part of an error message, one per line.
pub fn parse_traceback(message: &str) -> Vec<String> {
    let Some((_, rest)) = message.split_once("stack traceback:") else {
        return Vec::new();
    };
    rest.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Lua {
        let mut lua = Lua::new();
        lua.exec(
            "s = 'hello world'\n\
             long = string.rep('x', 80)\n\
             n = 42\n\
             f = function() end\n\
             t = {a = 1, b = 2}\n\
             setmetatable(t, {\n\
               __tostring = function() error('__tostring called') end,\n\
               __index = function() error('__index called') end,\n\
             })\n\
             cycle = {}\n\
             cycle.self = cycle\n\
             big = {}\n\
             for i = 1, 600 do big[i] = i end\n\
             coro = coroutine.create(function() end)\n",
        )
        .unwrap();
        lua
    }

    #[test]
    fn globals_are_sorted_with_type_and_raw_preview() {
        let mut lua = fixture();
        let mut inspector = Inspector::new();
        inspector.refresh(&mut lua);
        let labels: Vec<&str> = inspector
            .rows()
            .iter()
            .map(|row| {
                let tokens: Vec<&str> = row.text.split_whitespace().collect();
                if matches!(tokens[0], "▸" | "▾" | "↻") {
                    tokens[1]
                } else {
                    tokens[0]
                }
            })
            .collect();
        let mut sorted = labels.clone();
        sorted.sort();
        assert_eq!(labels, sorted);
        let row = |name: &str| {
            inspector
                .rows()
                .iter()
                .find(|row| row.text.contains(&format!(" {name}  ")))
                .unwrap_or_else(|| panic!("missing row {name}"))
        };
        assert!(
            row("s").text.contains("string: \"hello world\""),
            "{}",
            row("s").text
        );
        let long = &row("long").text;
        assert!(long.contains("…\""), "{long}");
        assert!(long.len() < 80, "{long}");
        assert!(row("n").text.contains("number: 42"));
        assert!(row("f").text.contains("function: function"));
        assert!(row("t").text.contains("table: table (2 entries)"));
        assert!(row("big").text.contains("table: table (600 entries)"));
        assert!(row("coro").text.contains("thread: thread"));
        assert!(!row("t").text.contains("__tostring"));
    }

    #[test]
    fn tables_expand_one_level_and_cycles_stop() {
        let mut lua = fixture();
        let mut inspector = Inspector::new();
        inspector.refresh(&mut lua);
        let find = |inspector: &Inspector, needle: &str| {
            inspector
                .rows()
                .iter()
                .position(|row| row.text.contains(needle))
                .unwrap_or_else(|| {
                    let texts: Vec<&str> = inspector
                        .rows()
                        .iter()
                        .map(|row| row.text.as_str())
                        .collect();
                    panic!("missing {needle} in {texts:?}")
                })
        };
        let index = find(&inspector, " t  table");
        inspector.selected = index;
        inspector.toggle_selected(&mut lua);
        let rows = inspector.rows();
        assert!(rows.iter().any(|row| row.text.contains("a  number: 1")));
        assert!(rows.iter().any(|row| row.text.contains("b  number: 2")));

        let cycle_index = find(&inspector, " cycle  table");
        inspector.selected = cycle_index;
        inspector.toggle_selected(&mut lua);
        let self_index = find(&inspector, "self  table");
        assert!(inspector.rows()[self_index].cyclic);
        assert!(inspector.rows()[self_index].text.contains("already open"));
        let before = inspector.rows().len();
        inspector.selected = self_index;
        inspector.toggle_selected(&mut lua);
        assert_eq!(inspector.rows().len(), before);

        let globals_cycle = find(&inspector, "_G  table");
        assert!(inspector.rows()[globals_cycle].cyclic);
    }

    #[test]
    fn large_tables_are_capped_with_more_line() {
        let mut lua = fixture();
        let mut inspector = Inspector::new();
        inspector.refresh(&mut lua);
        let index = inspector
            .rows()
            .iter()
            .position(|row| row.text.contains(" big  table"))
            .unwrap();
        inspector.selected = index;
        inspector.toggle_selected(&mut lua);
        let sentinel = inspector
            .rows()
            .iter()
            .find(|row| row.sentinel)
            .expect("missing … N more row");
        assert_eq!(sentinel.text.trim(), "… 100 more");
        let children = inspector
            .rows()
            .iter()
            .filter(|row| row.path.len() == 2 && !row.sentinel)
            .count();
        assert_eq!(children, MAX_CHILDREN);
    }

    #[test]
    fn filter_keeps_matching_globals() {
        let mut lua = fixture();
        let mut inspector = Inspector::new();
        inspector.refresh(&mut lua);
        inspector.begin_filter();
        for character in "lo".chars() {
            inspector.push_filter(character);
        }
        assert!(
            inspector
                .rows()
                .iter()
                .any(|row| row.text.contains(" long "))
        );
        assert!(
            inspector
                .rows()
                .iter()
                .all(|row| row.text.contains("long") || row.text.contains("lo"))
        );
        inspector.pop_filter();
        inspector.pop_filter();
        assert!(
            inspector
                .rows()
                .iter()
                .any(|row| row.text.contains(" math "))
        );
    }

    #[test]
    fn traceback_parses_frames_and_success_clears_it() {
        let mut lua = fixture();
        let mut inspector = Inspector::new();
        inspector.refresh(&mut lua);
        let message = "stdin:1: boom\nstack traceback:\n\t[C]: in global 'error'\n\tstdin:1: in main chunk\n\t[C]: in ?";
        inspector.set_error(message);
        assert_eq!(
            inspector.traceback(),
            [
                "[C]: in global 'error'",
                "stdin:1: in main chunk",
                "[C]: in ?"
            ]
        );
        inspector.clear_error();
        assert!(inspector.traceback().is_empty());
    }
}

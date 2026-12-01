//! Small parsed DAP structs. Each keeps lenient parsing: missing fields take
//! defaults, so adapter quirks never turn into errors.

use serde_json::{Value, json};

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_owned()
}

fn os(v: &Value, k: &str) -> Option<String> {
    v[k].as_str().map(str::to_owned)
}

/// Adapter capabilities from the `initialize` response.
#[derive(Debug, Clone, PartialEq)]
pub struct Capabilities {
    /// The raw response body.
    pub raw: Value,
}

impl Capabilities {
    /// Whether a boolean capability (e.g. `supportsConfigurationDoneRequest`)
    /// is true.
    pub fn flag(&self, name: &str) -> bool {
        self.raw[name].as_bool().unwrap_or(false)
    }

    /// Whether the adapter advertises exception breakpoint filters.
    pub fn has_exception_filters(&self) -> bool {
        self.raw["exceptionBreakpointFilters"]
            .as_array()
            .is_some_and(|a| !a.is_empty())
    }
}

/// A breakpoint request entry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceBreakpoint {
    /// 1-based line.
    pub line: i64,
    /// Condition expression.
    pub condition: Option<String>,
    /// Hit-count condition (e.g. `>= 3`).
    pub hit_condition: Option<String>,
    /// Logpoint message.
    pub log_message: Option<String>,
}

impl SourceBreakpoint {
    /// A plain breakpoint on `line`.
    pub fn at(line: i64) -> Self {
        Self {
            line,
            ..Self::default()
        }
    }

    pub(crate) fn to_json(&self) -> Value {
        let mut v = json!({"line": self.line});
        if let Some(c) = &self.condition {
            v["condition"] = json!(c);
        }
        if let Some(c) = &self.hit_condition {
            v["hitCondition"] = json!(c);
        }
        if let Some(c) = &self.log_message {
            v["logMessage"] = json!(c);
        }
        v
    }
}

/// A breakpoint as reported by the adapter.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Breakpoint {
    /// Adapter id.
    pub id: Option<i64>,
    /// Whether it is bound.
    pub verified: bool,
    /// Actual line.
    pub line: Option<i64>,
    /// Explanation when unverified.
    pub message: Option<String>,
}

impl Breakpoint {
    pub(crate) fn parse(v: &Value) -> Self {
        Self {
            id: v["id"].as_i64(),
            verified: v["verified"].as_bool().unwrap_or(false),
            line: v["line"].as_i64(),
            message: os(v, "message"),
        }
    }
}

/// A `stopped` event.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StoppedEvent {
    /// `breakpoint`, `step`, `exception`, `pause`, `entry`, ...
    pub reason: String,
    /// Stopped thread, if reported.
    pub thread_id: Option<i64>,
    /// Human description.
    pub description: Option<String>,
    /// Extra text (e.g. exception message).
    pub text: Option<String>,
    /// Whether all threads stopped.
    pub all_threads_stopped: bool,
    /// Breakpoint ids that were hit.
    pub hit_breakpoint_ids: Vec<i64>,
}

impl StoppedEvent {
    pub(crate) fn parse(v: &Value) -> Self {
        Self {
            reason: s(v, "reason"),
            thread_id: v["threadId"].as_i64(),
            description: os(v, "description"),
            text: os(v, "text"),
            all_threads_stopped: v["allThreadsStopped"].as_bool().unwrap_or(false),
            hit_breakpoint_ids: v["hitBreakpointIds"]
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_i64).collect())
                .unwrap_or_default(),
        }
    }
}

/// A debuggee thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thread {
    /// Thread id.
    pub id: i64,
    /// Name.
    pub name: String,
}

impl Thread {
    pub(crate) fn parse(v: &Value) -> Self {
        Self {
            id: v["id"].as_i64().unwrap_or(0),
            name: s(v, "name"),
        }
    }
}

/// A stack frame.
#[derive(Debug, Clone, PartialEq)]
pub struct StackFrame {
    /// Frame id (valid until the debuggee resumes).
    pub id: i64,
    /// Method / frame name.
    pub name: String,
    /// Source file path, if any.
    pub source_path: Option<String>,
    /// 1-based line.
    pub line: i64,
    /// 1-based column.
    pub column: i64,
}

/// A `stackTrace` response.
#[derive(Debug, Clone, PartialEq)]
pub struct StackTrace {
    /// The raw body.
    pub raw: Value,
    /// Frames, innermost first.
    pub frames: Vec<StackFrame>,
    /// `totalFrames`, if reported.
    pub total_frames: Option<i64>,
}

impl StackTrace {
    pub(crate) fn parse(raw: Value) -> Self {
        let frames = raw["stackFrames"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|f| StackFrame {
                        id: f["id"].as_i64().unwrap_or(0),
                        name: s(f, "name"),
                        source_path: os(&f["source"], "path"),
                        line: f["line"].as_i64().unwrap_or(0),
                        column: f["column"].as_i64().unwrap_or(0),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self {
            total_frames: raw["totalFrames"].as_i64(),
            frames,
            raw,
        }
    }
}

/// A variable scope of a frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    /// `Locals`, `Arguments`, ...
    pub name: String,
    /// Reference for `variables`.
    pub variables_reference: i64,
    /// Whether fetching is expensive.
    pub expensive: bool,
}

impl Scope {
    pub(crate) fn parse(v: &Value) -> Self {
        Self {
            name: s(v, "name"),
            variables_reference: v["variablesReference"].as_i64().unwrap_or(0),
            expensive: v["expensive"].as_bool().unwrap_or(false),
        }
    }
}

/// A variable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variable {
    /// Name.
    pub name: String,
    /// Display value (strings include their quotes, adapter-dependent).
    pub value: String,
    /// Type name, if reported.
    pub type_name: Option<String>,
    /// Non-zero when it has children.
    pub variables_reference: i64,
}

impl Variable {
    pub(crate) fn parse(v: &Value) -> Self {
        Self {
            name: s(v, "name"),
            value: s(v, "value"),
            type_name: os(v, "type"),
            variables_reference: v["variablesReference"].as_i64().unwrap_or(0),
        }
    }
}

/// An `evaluate` response.
#[derive(Debug, Clone, PartialEq)]
pub struct EvaluateResult {
    /// The raw body.
    pub raw: Value,
    /// Result text.
    pub result: String,
    /// Result type, if reported.
    pub type_name: Option<String>,
    /// Non-zero when the result has children.
    pub variables_reference: i64,
}

impl EvaluateResult {
    pub(crate) fn parse(raw: Value) -> Self {
        Self {
            result: s(&raw, "result"),
            type_name: os(&raw, "type"),
            variables_reference: raw["variablesReference"].as_i64().unwrap_or(0),
            raw,
        }
    }
}

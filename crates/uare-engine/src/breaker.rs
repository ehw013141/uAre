use std::collections::HashMap;

use serde_json::Value;

use crate::client::ToolExecutionResult;

pub struct CircuitBreaker {
    limit: usize,
    consecutive_failures: usize,
    repeat_call: Option<(String, Value)>,
    repeat_steps: usize,
    writes: HashMap<String, usize>,
    any_failure: bool,
    tripped: bool,
}

impl CircuitBreaker {
    pub fn new(limit: usize) -> Self {
        Self {
            limit: limit.max(1),
            consecutive_failures: 0,
            repeat_call: None,
            repeat_steps: 0,
            writes: HashMap::new(),
            any_failure: false,
            tripped: false,
        }
    }

    pub fn tripped(&self) -> bool {
        self.tripped
    }

    pub fn record_step(&mut self, name: &str, arguments: &str, result: &ToolExecutionResult) {
        if self.tripped {
            return;
        }
        let failed = result.status != "ok";
        if failed {
            self.consecutive_failures += 1;
            self.any_failure = true;
        } else {
            self.consecutive_failures = 0;
        }
        let parsed = serde_json::from_str::<Value>(arguments)
            .unwrap_or_else(|_| Value::String(arguments.to_string()));
        match &self.repeat_call {
            Some((prev_name, prev_value)) if prev_name == name && *prev_value == parsed => {
                self.repeat_steps += 1;
            }
            _ => {
                self.repeat_call = Some((name.to_string(), parsed));
                self.repeat_steps = 1;
            }
        }
        if name == "write_file" {
            let path = write_target(arguments, &result.target_path);
            if !path.is_empty() {
                *self.writes.entry(path).or_insert(0) += 1;
            }
        }
        let write_storm =
            self.any_failure && self.writes.values().any(|count| *count >= self.limit);
        if self.consecutive_failures >= self.limit || self.repeat_steps >= self.limit || write_storm
        {
            self.tripped = true;
        }
    }
}

fn write_target(arguments: &str, fallback: &str) -> String {
    let raw = serde_json::from_str::<Value>(arguments)
        .ok()
        .and_then(|value| {
            value
                .get("path")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| fallback.to_string());
    normalize_path(&raw)
}

fn normalize_path(raw: &str) -> String {
    let trimmed = raw.trim();
    let stripped = trimmed.strip_prefix(r"\\?\").unwrap_or(trimmed);
    stripped.replace('/', "\\").to_ascii_lowercase()
}

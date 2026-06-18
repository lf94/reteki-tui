use anyhow::{Result, anyhow};
use serde_json::{Map, Value};

pub fn apply_patch(state: &mut Value, diff: &Value) -> Result<()> {
    let diff = diff
        .as_array()
        .ok_or_else(|| anyhow!("differ patch must be a JSON array"))?;
    let [alterations, removals] = diff.as_slice() else {
        return Err(anyhow!("differ patch must be [alterations, removals]"));
    };

    let current = std::mem::take(state);
    let current = apply_removals(current, removals);
    *state = apply_alterations(current, alterations);
    Ok(())
}

fn apply_alterations(state: Value, diff: &Value) -> Value {
    match (state, diff) {
        (Value::Object(state), Value::Object(diff)) => Value::Object(map_alterations(state, diff)),
        (Value::Array(state), Value::Array(diff)) => Value::Array(vec_alterations(state, diff)),
        (_, diff) => diff.clone(),
    }
}

fn map_alterations(mut state: Map<String, Value>, diff: &Map<String, Value>) -> Map<String, Value> {
    for (key, diff_value) in diff {
        let old_value = state.remove(key).unwrap_or(Value::Null);
        state.insert(key.clone(), apply_alterations(old_value, diff_value));
    }
    state
}

fn vec_alterations(state: Vec<Value>, diff: &[Value]) -> Vec<Value> {
    let mut result = Vec::with_capacity(state.len());
    let mut old_idx = 0;
    let mut diff_idx = 0;

    loop {
        let old_empty = old_idx >= state.len();
        let diff_empty = diff_idx >= diff.len();

        if old_empty && diff_empty {
            return result;
        }

        if diff_empty {
            result.extend_from_slice(&state[old_idx..]);
            return result;
        }

        let Some(target) = diff_target_index(&diff[diff_idx]) else {
            result.extend_from_slice(&state[old_idx..]);
            return result;
        };
        let Some(diff_value) = diff.get(diff_idx + 1) else {
            result.extend_from_slice(&state[old_idx..]);
            return result;
        };

        if old_empty || target == Some(old_idx) {
            let old_value = state.get(old_idx).cloned().unwrap_or(Value::Null);
            result.push(apply_alterations(old_value, diff_value));
            old_idx += usize::from(!old_empty);
            diff_idx += 2;
        } else {
            result.push(state[old_idx].clone());
            old_idx += 1;
        }
    }
}

fn apply_removals(state: Value, diff: &Value) -> Value {
    match (state, diff) {
        (Value::Object(state), Value::Object(diff)) => Value::Object(map_removals(state, diff)),
        (Value::Array(state), Value::Array(diff)) => Value::Array(vec_removals(state, diff)),
        (state, _) => state,
    }
}

fn map_removals(mut state: Map<String, Value>, diff: &Map<String, Value>) -> Map<String, Value> {
    for (key, diff_value) in diff {
        if is_zero(diff_value) {
            state.remove(key);
        } else if let Some(old_value) = state.remove(key) {
            state.insert(key.clone(), apply_removals(old_value, diff_value));
        }
    }
    state
}

fn vec_removals(state: Vec<Value>, diff: &[Value]) -> Vec<Value> {
    if diff.is_empty() {
        return state;
    }

    let remove_from_end = diff[0].as_i64().unwrap_or(0).max(0) as usize;
    let max_index = state.len().saturating_sub(remove_from_end);
    let mut result = Vec::with_capacity(max_index);
    let mut old_idx = 0;
    let mut diff_idx = 1;

    while old_idx < max_index && old_idx < state.len() {
        if diff_idx + 1 < diff.len() && diff[diff_idx].as_u64() == Some(old_idx as u64) {
            result.push(apply_removals(state[old_idx].clone(), &diff[diff_idx + 1]));
            diff_idx += 2;
        } else {
            result.push(state[old_idx].clone());
        }
        old_idx += 1;
    }

    result
}

fn diff_target_index(value: &Value) -> Option<Option<usize>> {
    match value {
        Value::Number(number) => number.as_u64().map(|value| Some(value as usize)),
        Value::String(value) if value == "+" || value == ":+" => Some(None),
        _ => None,
    }
}

fn is_zero(value: &Value) -> bool {
    matches!(value, Value::Number(number) if number.as_i64() == Some(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn applies_map_alterations_and_removals() {
        let mut state = json!({
            "corp": {"credit": 5, "click": 3},
            "runner": {"credit": 4},
            "gone": true
        });
        let diff = json!([
            {"corp": {"credit": 6}, "runner": {"tag": 1}},
            {"gone": 0}
        ]);

        apply_patch(&mut state, &diff).unwrap();
        assert_eq!(
            state,
            json!({
                "corp": {"credit": 6, "click": 3},
                "runner": {"credit": 4, "tag": 1}
            })
        );
    }

    #[test]
    fn applies_vector_changes_and_tail_removals() {
        let mut state = json!(["a", {"n": 1}, "c"]);
        let diff = json!([[1, {"n": 2}, "+", "d"], [1]]);

        apply_patch(&mut state, &diff).unwrap();
        assert_eq!(state, json!(["a", {"n": 2}, "d"]));
    }
}

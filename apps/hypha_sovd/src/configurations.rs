//! The parameters of a node as the configurations of the medkit clients, each read-only.
//!
//! The clients read the values from `x-medkit.parameters`, the fields of which only their code
//! names; `items` holds what the specification requires.

use hypha_sdk::parameters::{ListElement, ParamValue, Parameters};

use crate::json::{Json, obj, s};
use crate::parameters::{NoParameters, NodeParameters};

/// The `description` of every parameter of a file that changed.
const CHANGED: &str = "the file changed after the node started; the node may use another value";
/// Integers up to this one are exact in a JavaScript client.
const EXACT: u64 = 1 << 53;

/// One parameter in the clients' form.
struct Row {
    name: String,
    /// medkit's name of the type.
    kind: &'static str,
    value: Json,
}

impl Row {
    fn json(&self, changed: bool) -> Json {
        let fields = [
            ("name", s(&self.name)),
            ("value", self.value.clone()),
            ("type", s(self.kind)),
            ("read_only", Json::Bool(true)),
        ];
        obj(fields.into_iter().chain(changed.then(|| ("description", s(CHANGED)))))
    }
}

/// The parameters of `entity`, or an empty list with the reason why there is none.
#[must_use]
pub(crate) fn list(entity: &str, parameters: Result<&NodeParameters, &NoParameters>) -> Json {
    let (rows, changed) = parameters.map_or_else(
        |_| (Vec::new(), false),
        |parameters| (rows(&parameters.values), parameters.changed),
    );
    let item =
        |row: &Row| obj([("id", s(&row.name)), ("name", s(&row.name)), ("type", s("parameter"))]);
    let values = rows.iter().map(|row| row.json(changed)).collect();
    let medkit = obj([("entity_id", s(entity)), ("parameters", Json::Arr(values))]);
    let answer = [("items", Json::Arr(rows.iter().map(item).collect())), ("x-medkit", medkit)];
    let reason = parameters.err().map(|reason| obj([("reason", s(reason.to_string()))]));
    obj(answer.into_iter().chain(reason.map(|reason| ("x-hypha", reason))))
}

/// The parameter `name` of `entity`.
#[must_use]
pub(crate) fn one(entity: &str, parameters: &NodeParameters, name: &str) -> Option<Json> {
    let row = rows(&parameters.values).into_iter().find(|row| row.name == name)?;
    let parameter = row.json(parameters.changed);
    let medkit = obj([("entity_id", s(entity)), ("parameter", parameter)]);
    Some(obj([("id", s(name)), ("data", row.value), ("x-medkit", medkit)]))
}

fn rows(values: &Parameters) -> Vec<Row> {
    let mut rows = Vec::new();
    flatten(values, "", &mut rows);
    rows
}

/// Add each scalar and each list of scalars to `rows`, sorted by name. The tables of a list
/// are flattened, as `sensors[0].rate`.
fn flatten(values: &Parameters, prefix: &str, rows: &mut Vec<Row>) {
    let mut names: Vec<&str> = values.names().into_iter().chain(values.list_names()).collect();
    names.sort_unstable();
    for name in names {
        let full = format!("{prefix}{name}");
        if let Some(value) = values.value(name) {
            rows.push(Row { name: full, kind: kind(value), value: json(value) });
            continue;
        }
        let elements: Vec<_> = (0..).map_while(|n| values.list_element(name, n)).collect();
        let scalars: Vec<_> = elements.iter().filter_map(|element| element.scalar()).collect();
        if scalars.len() == elements.len() {
            let value = Json::Arr(scalars.iter().map(|value| json(value)).collect());
            rows.push(Row { name: full, kind: list_kind(&scalars), value });
            continue;
        }
        for (n, table) in elements.into_iter().filter_map(ListElement::table).enumerate() {
            flatten(table, &format!("{full}[{n}]."), rows);
        }
    }
}

const fn kind(value: &ParamValue) -> &'static str {
    match value {
        ParamValue::Bool(_) => "bool",
        ParamValue::Int(_) => "int",
        ParamValue::Float(_) => "double",
        ParamValue::Text(_) => "string",
    }
}

/// medkit's type of a list. One that is empty or mixes types has none, and is an `array`.
fn list_kind(values: &[&ParamValue]) -> &'static str {
    let all = |kinds: &[&str]| values.iter().all(|value| kinds.contains(&kind(value)));
    match values {
        [] => "array",
        _ if all(&["bool"]) => "bool_array",
        _ if all(&["int"]) => "int_array",
        _ if all(&["int", "double"]) => "double_array",
        _ if all(&["string"]) => "string_array",
        _ => "array",
    }
}

fn json(value: &ParamValue) -> Json {
    match value {
        ParamValue::Bool(value) => Json::Bool(*value),
        // A JavaScript client would round it: as text it shows the value the node uses.
        ParamValue::Int(value) if value.unsigned_abs() > EXACT => s(value.to_string()),
        ParamValue::Int(value) => Json::Int(*value),
        ParamValue::Float(value) => Json::Number(*value),
        ParamValue::Text(text) => s(text),
    }
}

#[cfg(test)]
#[path = "configurations_tests.rs"]
mod tests;

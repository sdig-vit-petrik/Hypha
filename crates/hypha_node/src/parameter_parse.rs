//! Parameter reads across the C boundary.
//!
//! `hypha_config_value` reads a scalar and `hypha_config_list_value` an element of a
//! TOML list, each as it is stored, with a type tag.

use hypha_core::parameters::{ListElement, ParamValue, Parameters};

use crate::config::HyphaConfig;

/// What a parameter read found.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ParamRead<T> {
    /// The parameter, as it is stored.
    Found(T),
    /// No parameter of that name, index or field.
    Absent,
    /// A parameter of another shape: a list read as a scalar, a scalar read as a
    /// list, or a table element read as a scalar.
    Malformed,
}

/// The scalar parameter `name` of `config`.
#[must_use]
pub fn config_value<'a>(config: &'a HyphaConfig, name: &str) -> ParamRead<&'a ParamValue> {
    let Some(value) = config.parameters.value(name) else {
        let is_list = config.parameters.has_list(name);
        return if is_list { ParamRead::Malformed } else { ParamRead::Absent };
    };
    ParamRead::Found(value)
}

/// The number of elements of the list `name` of `config`.
#[must_use]
pub fn config_list_len(config: &HyphaConfig, name: &str) -> ParamRead<usize> {
    let Some(len) = config.parameters.list_len(name) else {
        let is_scalar = config.parameters.has(name);
        return if is_scalar { ParamRead::Malformed } else { ParamRead::Absent };
    };
    ParamRead::Found(len)
}

/// Element `index` of the list `name` of `config`, or its `field` when the element is
/// a table; an empty `field` names the element itself.
#[must_use]
pub fn config_list_value<'a>(
    config: &'a HyphaConfig,
    name: &str,
    index: usize,
    field: &str,
) -> ParamRead<&'a ParamValue> {
    match find_list_value(&config.parameters, name, index, field) {
        ListRead::Value(value) => ParamRead::Found(value),
        ListRead::Missing => ParamRead::Absent,
        ListRead::Table => ParamRead::Malformed,
    }
}

enum ListRead<'a> {
    /// A scalar: the element itself, or a field of a table element.
    Value(&'a ParamValue),
    /// The list, the index or the field does not exist.
    Missing,
    /// The element is a table, and the read asked for it as a scalar.
    Table,
}

/// Find the scalar that `list[index]` holds, or its `field` when it is a table.
fn find_list_value<'a>(
    params: &'a Parameters,
    list: &str,
    index: usize,
    field: &str,
) -> ListRead<'a> {
    let Some(element) = params.list_element(list, index) else {
        return ListRead::Missing;
    };
    match (element, field.is_empty()) {
        (ListElement::Scalar(value), true) => ListRead::Value(value),
        (ListElement::Scalar(_), false) => ListRead::Missing,
        (ListElement::Table(_), true) => ListRead::Table,
        (ListElement::Table(table), false) => {
            table.value(field).map_or(ListRead::Missing, ListRead::Value)
        }
    }
}

/// The scalar that `key` names: a dotted scalar name, `list[index]` or
/// `list[index].field`. Marks what it reads as read.
pub(crate) fn scalar_at_key<'a>(params: &'a Parameters, key: &str) -> Option<&'a ParamValue> {
    let Some(bracket) = key.find('[') else {
        return params.value(key);
    };
    let list = key.get(..bracket)?;
    let after_bracket = key.get(bracket.checked_add(1)?..)?;
    let close = after_bracket.find(']')?;
    let index_text = after_bracket.get(..close)?;
    let index_is_digits =
        !index_text.is_empty() && index_text.bytes().all(|byte| byte.is_ascii_digit());
    if !index_is_digits {
        return None;
    }
    let index: usize = index_text.parse().ok()?;
    let rest = after_bracket.get(close.checked_add(1)?..)?;
    let field = if rest.is_empty() { "" } else { rest.strip_prefix('.')? };
    let field_is_valid = rest.is_empty() || !field.is_empty();
    if !field_is_valid {
        return None;
    }
    match find_list_value(params, list, index, field) {
        ListRead::Value(value) => Some(value),
        ListRead::Missing | ListRead::Table => None,
    }
}

//! Configuration a node reads at start-up.

use std::collections::{BTreeMap, BTreeSet};
use std::env::VarError;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use toml::Table;

use crate::parameters_load::load_from_toml_file;

const RESERVED_SCALARS: [&str; 1] = ["node.name"];

/// Names noted while the parameters are read. Two parameter sets are equal whatever was read.
#[derive(Default)]
struct NameSet(Mutex<BTreeSet<String>>);

impl NameSet {
    /// True when `name` was not in the set before.
    fn insert(&self, name: &str) -> bool {
        crate::locked(&self.0).insert(name.to_string())
    }

    fn contains(&self, name: &str) -> bool {
        crate::locked(&self.0).contains(name)
    }

    fn covers(&self, key: &str) -> bool {
        crate::locked(&self.0).iter().any(|prefix| key_is_under(key, prefix))
    }
}

impl Clone for NameSet {
    fn clone(&self) -> Self {
        let cloned = crate::locked(&self.0).clone();
        Self(Mutex::new(cloned))
    }
}

impl PartialEq for NameSet {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for NameSet {}

/// `list[index]` or `list[index].inner` as the list, the index and what follows the dot.
fn split_element_name(name: &str) -> Option<(&str, usize, &str)> {
    let (list, after_bracket) = name.split_once('[')?;
    let (index_text, after_index) = after_bracket.split_once(']')?;
    let index_is_digits =
        !index_text.is_empty() && index_text.bytes().all(|byte| byte.is_ascii_digit());
    if !index_is_digits {
        return None;
    }
    let inner = if after_index.is_empty() { "" } else { after_index.strip_prefix('.')? };
    Some((list, index_text.parse().ok()?, inner))
}

/// The table and the last name of a dotted key; the table is empty at the top level.
fn split_table(key: &str) -> (&str, &str) {
    key.rsplit_once('.').unwrap_or(("", key))
}

/// How many characters to add, remove or replace to turn `from` into `to`.
fn edit_distance(from: &str, to: &str) -> usize {
    let mut above: Vec<usize> = (0..=to.chars().count()).collect();
    let mut edits = to.chars().count();
    for (row, have) in (1_usize..).zip(from.chars()) {
        edits = row;
        let mut current = vec![row];
        for ((corner, up), want) in above.iter().zip(above.iter().skip(1)).zip(to.chars()) {
            let replaced = corner.saturating_add(usize::from(have != want));
            edits = replaced.min(up.saturating_add(1)).min(edits.saturating_add(1));
            current.push(edits);
        }
        above = current;
    }
    edits
}

/// True when `key` is `prefix` or a dotted or indexed name under it.
fn key_is_under(key: &str, prefix: &str) -> bool {
    key == prefix
        || key
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('.') || rest.starts_with('['))
}

impl fmt::Debug for NameSet {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let set = crate::locked(&self.0);
        fmt::Debug::fmt(&*set, out)
    }
}

/// Why a TOML parameter file could not be loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParameterLoadError {
    /// The configured file path or source label.
    pub path: String,
    /// The parameter key that caused the error, when available.
    pub key: String,
    /// The reason the file could not be loaded.
    pub reason: String,
}

impl fmt::Display for ParameterLoadError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "could not load TOML configuration `{}`", self.path)?;
        if !self.key.is_empty() {
            write!(out, " at `{}`", self.key)?;
        }
        write!(out, ": {}", self.reason)
    }
}

impl std::error::Error for ParameterLoadError {}

/// A parameter value, with the type the TOML file gave it.
#[derive(Debug, Clone, PartialEq)]
pub enum ParamValue {
    /// `true` or `false`.
    Bool(bool),
    /// A whole number.
    Int(i64),
    /// A number with a fraction.
    Float(f64),
    /// Text, with `${NAME}` references already replaced.
    Text(String),
}

impl fmt::Display for ParamValue {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bool(value) => write!(out, "{value}"),
            Self::Int(value) => write!(out, "{value}"),
            // The Debug form keeps the decimal point and the exponent, as TOML does.
            Self::Float(value) if value.is_nan() => write!(out, "nan"),
            Self::Float(value) => write!(out, "{value:?}"),
            Self::Text(value) => write!(out, "{value:?}"),
        }
    }
}

/// A key of an included file that an including file replaced with its own value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParameterOverride {
    /// The dotted key; a list replaced whole names the list.
    pub key: String,
    /// The including file, whose value replaced the included one.
    pub winner: PathBuf,
    /// The included file whose value was discarded.
    pub overridden: PathBuf,
}

/// The file that wrote each scalar and list, by dotted name, `[log]` keys included.
pub(crate) type Origins = BTreeMap<String, PathBuf>;

/// Where the values of a composed file set came from.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Sources {
    pub(crate) origins: Origins,
    /// The keys of included files that an including file replaced, in file order.
    pub(crate) overrides: Vec<ParameterOverride>,
    /// The files read, the root first, a file included twice listed twice.
    pub(crate) files: Vec<PathBuf>,
}

/// One element of a TOML array. An array holds one kind of element.
#[derive(Debug, Clone, PartialEq)]
pub enum ListElement {
    /// A scalar element.
    Scalar(ParamValue),
    /// A table element. It has its own scalar keys, tables and lists.
    Table(Parameters),
}

impl ListElement {
    /// The scalar value, or nothing for a table element.
    #[must_use]
    pub fn scalar(&self) -> Option<&ParamValue> {
        match self {
            Self::Scalar(value) => Some(value),
            Self::Table(_) => None,
        }
    }

    /// The table, or nothing for a scalar element.
    #[must_use]
    pub fn table(&self) -> Option<&Parameters> {
        match self {
            Self::Table(params) => Some(params),
            Self::Scalar(_) => None,
        }
    }
}

/// The validated parameters one node was started with.
///
/// Scalars and tables are flat dotted names. A TOML array is a list, held apart from
/// the scalars; a list holds scalars or tables, never lists (a table element may hold lists of its own). Any duplicate across included files is refused.
///
/// `node`, `ports` and `log` are reserved. The `log` table is not a parameter and is
/// left out of the flat map; read it with `log_table`.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Parameters {
    values: BTreeMap<String, ParamValue>,
    lists: BTreeMap<String, Vec<ListElement>>,
    log: Option<Table>,
    /// Boxed, like `missing` and `ignored`, to keep a table list element small.
    sources: Box<Sources>,
    read_values: NameSet,
    read_lists: NameSet,
    /// The names a read asked for and did not find.
    missing: Box<NameSet>,
    /// The keys and tables that code skips on purpose.
    ignored: Box<NameSet>,
}

impl Parameters {
    /// An empty set.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn with_sources(log: Option<Table>, sources: Sources) -> Self {
        Self { log, sources: Box::new(sources), ..Self::default() }
    }

    /// The keys of included files that an including file replaced, in file order.
    #[must_use]
    pub fn overrides(&self) -> &[ParameterOverride] {
        &self.sources.overrides
    }

    /// Every file the parameters were read from, the root first; a file included twice is
    /// listed twice. Empty for parameters that are not from a file.
    #[must_use]
    pub fn files(&self) -> &[PathBuf] {
        &self.sources.files
    }

    /// The file that wrote the value `name`: a scalar, a list, or a list element or field
    /// (`sensors[0].file`). Nothing when not from a file. Does not mark `name` as read.
    #[must_use]
    pub fn file_of(&self, name: &str) -> Option<&Path> {
        let owner = name.split_once('[').map_or(name, |(list, _)| list);
        self.sources.origins.get(owner).map(PathBuf::as_path)
    }

    /// The directory of [`Parameters::file_of`], against which a relative file name in the
    /// value resolves.
    #[must_use]
    pub fn origin_of(&self, name: &str) -> Option<&Path> {
        self.file_of(name)?.parent()
    }

    pub(crate) fn insert_scalar(&mut self, key: String, value: ParamValue) -> Option<ParamValue> {
        self.values.insert(key, value)
    }

    pub(crate) fn insert_list(
        &mut self,
        key: String,
        elements: Vec<ListElement>,
    ) -> Option<Vec<ListElement>> {
        self.lists.insert(key, elements)
    }

    /// Load immutable parameters from a TOML file.
    ///
    /// A top-level `include` array lists other TOML files, resolved against the directory
    /// of the file that holds them. Tables merge key by key; duplicate scalars or lists
    /// are refused. Every string may contain `${NAME}` environment references.
    ///
    /// # Errors
    /// Returns an error when a file, an include, a value, or an environment
    /// reference is invalid, and when a referenced variable is unset or empty.
    pub fn from_toml_file(path: &Path) -> Result<Self, ParameterLoadError> {
        load_from_toml_file(path, &|name| std::env::var(name))
    }

    /// As [`Parameters::from_toml_file`], but a `${NAME}` reference takes the value that
    /// `environment` gives: a tool reads the parameters of another process with that process's
    /// variables, not its own.
    ///
    /// # Errors
    /// Those of [`Parameters::from_toml_file`].
    pub fn from_toml_file_with(
        path: &Path,
        environment: impl Fn(&str) -> Result<String, VarError>,
    ) -> Result<Self, ParameterLoadError> {
        load_from_toml_file(path, &environment)
    }

    /// The `log` table of the parameter file, unchanged.
    #[must_use]
    pub fn log_table(&self) -> Option<&Table> {
        self.log.as_ref()
    }

    /// True when `name` is a scalar with a value, or a scalar of a table element
    /// (`sensors[1].topic`). Does not mark `name` as read.
    #[must_use]
    pub fn has(&self, name: &str) -> bool {
        self.values.contains_key(name)
            || self.element_of(name, false).is_some_and(|(element, inner)| element.has(inner))
    }

    /// True when `name` is a list, or `list[index].inner` is a list of a table element.
    /// Does not mark `name` as read.
    #[must_use]
    pub fn has_list(&self, name: &str) -> bool {
        self.lists.contains_key(name)
            || self.element_of(name, false).is_some_and(|(element, inner)| element.has_list(inner))
    }

    /// The table element that `name` starts in, and the rest of `name` inside it:
    /// `sensors[1].gains` is element 1 of `sensors` and `gains`. A read sets `reads`: the
    /// element counts as read, and a name in no element is noted as missing.
    fn element_of<'s, 'n>(
        &'s self,
        name: &'n str,
        reads: bool,
    ) -> Option<(&'s Parameters, &'n str)> {
        let found = split_element_name(name).and_then(|(list, index, inner)| {
            let element = self.lists.get(list)?.get(index)?.table()?;
            Some((element, list, index, inner))
        });
        let Some((element, list, index, inner)) = found else {
            if reads {
                self.missing.insert(name);
            }
            return None;
        };
        if reads {
            self.read_lists.insert(list);
            self.read_values.insert(&format!("{list}[{index}]"));
        }
        Some((element, inner))
    }

    /// Where a key that is not set is set instead: the nearest scopes that hold a scalar
    /// or a list of the same last name, as `found at the top level` or
    /// `found in [height_filter]` (`found in [a] and [b]` for a tie). Nearest means the
    /// fewest tables deep. `None` when `name` is set or no scope holds that name.
    /// Marks nothing as read.
    #[must_use]
    pub fn key_hint(&self, name: &str) -> Option<String> {
        if let Some((element, inner)) = self.element_of(name, false) {
            return element.key_hint(inner);
        }
        if self.has(name) || self.has_list(name) {
            return None;
        }
        let leaf = name.rsplit('.').next().unwrap_or(name);
        let mut scopes: Vec<&str> = self
            .values
            .keys()
            .chain(self.lists.keys())
            .filter(|key| *key != name)
            .filter_map(|key| match key.rsplit_once('.') {
                Some((scope, last)) => (last == leaf).then_some(scope),
                None => (key == leaf).then_some(""),
            })
            .collect();
        let depth = |scope: &str| if scope.is_empty() { 0 } else { scope.split('.').count() };
        let nearest = scopes.iter().map(|scope| depth(scope)).min()?;
        scopes.retain(|scope| depth(scope) == nearest);
        scopes.sort_unstable();
        scopes.dedup();
        let places: Vec<String> = scopes
            .iter()
            .map(|scope| {
                if scope.is_empty() {
                    "at the top level".to_string()
                } else {
                    format!("in [{scope}]")
                }
            })
            .collect();
        Some(format!("found {}", places.join(" and ")))
    }

    /// Each table element of every list, as `list[index]` and its parameters. Marks nothing.
    pub(crate) fn table_elements(&self) -> Vec<(String, &Parameters)> {
        let mut found = Vec::new();
        for (list, elements) in &self.lists {
            for (index, element) in elements.iter().enumerate() {
                if let ListElement::Table(table) = element {
                    found.push((format!("{list}[{index}]"), table));
                }
            }
        }
        found
    }

    /// True when the scalar `name` has been read. Does not mark `name` as read.
    #[must_use]
    pub fn is_read(&self, name: &str) -> bool {
        self.read_values.contains(name)
    }

    /// The value of the scalar `name`, if present; `name` may be a scalar of a table
    /// element (`sensors[1].topic`). Marks `name` as read when present.
    #[must_use]
    pub fn value(&self, name: &str) -> Option<&ParamValue> {
        let Some(found) = self.values.get(name) else {
            let (element, inner) = self.element_of(name, true)?;
            return element.value(inner);
        };
        self.read_values.insert(name);
        Some(found)
    }

    /// Every scalar parameter, ordered by dotted name. Lists are not included.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &ParamValue)> {
        self.values.iter().map(|(name, value)| (name.as_str(), value))
    }

    /// Every scalar name that has a value, in order. Lists are not included.
    #[must_use]
    pub fn names(&self) -> Vec<&str> {
        self.values.keys().map(String::as_str).collect()
    }

    /// The number of elements in the list `name`, which may be a list inside a table
    /// element (`sensors[1].gains`). Marks `name` as read when present.
    #[must_use]
    pub fn list_len(&self, name: &str) -> Option<usize> {
        let Some(list) = self.lists.get(name) else {
            let (element, inner) = self.element_of(name, true)?;
            return element.list_len(inner);
        };
        self.read_lists.insert(name);
        Some(list.len())
    }

    /// Element `index` of the list `name`, in TOML order; `name` may name a list inside a
    /// table element (`sensors[1].gains`). Marks the list and `name[index]` as read when
    /// present.
    #[must_use]
    pub fn list_element(&self, name: &str, index: usize) -> Option<&ListElement> {
        let Some(list) = self.lists.get(name) else {
            let (element, inner) = self.element_of(name, true)?;
            return element.list_element(inner, index);
        };
        let element = list.get(index)?;
        self.read_lists.insert(name);
        self.read_values.insert(&format!("{name}[{index}]"));
        Some(element)
    }

    /// Every list name, sorted. Scalar names are not included; see `names`.
    #[must_use]
    pub fn list_names(&self) -> Vec<&str> {
        self.lists.keys().map(String::as_str).collect()
    }

    /// Marks `key_or_prefix`, a key, a table or a list entry, as skipped on purpose: it and
    /// every key under it leave the unread keys. A key the configuration does not set is
    /// accepted. True when it was not ignored before.
    pub fn ignore(&self, key_or_prefix: &str) -> bool {
        self.ignored.insert(key_or_prefix)
    }

    /// The name a read asked for and did not find that the unread `key` most likely stands
    /// for: a near spelling in the same table, or the same name in another table.
    #[must_use]
    pub fn meant_by(&self, key: &str) -> Option<String> {
        if let Some((element, inner)) = self.element_of(key, false) {
            let entry = key.strip_suffix(inner)?;
            return element.meant_by(inner).map(|meant| format!("{entry}{meant}"));
        }
        let (table, name) = split_table(key);
        let longest = name.chars().count();
        crate::locked(&self.missing.0)
            .iter()
            .filter(|asked| !self.has(asked) && !self.has_list(asked))
            .filter_map(|asked| {
                let (asked_table, asked_name) = split_table(asked);
                let edits = edit_distance(name, asked_name);
                // One edit in three characters is a typing error; more is another word.
                let is_near = edits.saturating_mul(3) <= longest;
                let is_meant = if asked_table == table { is_near } else { edits == 0 };
                is_meant.then_some((edits, asked))
            })
            .min()
            .map(|(_, asked)| asked.clone())
    }

    /// Every configured key that has not been read yet and is not ignored, sorted.
    ///
    /// `node.name` is excluded. Table list elements report each field as `list[index].field`.
    #[must_use]
    pub fn unread_keys(&self) -> Vec<String> {
        let mut unread = self.unread_keys_inner(false);
        unread.retain(|key| !self.ignored.covers(key));
        unread
    }

    /// Every unread key under `prefix`, sorted.
    #[must_use]
    pub fn unread_keys_under(&self, prefix: &str) -> Vec<String> {
        let all = self.unread_keys();
        if prefix.is_empty() {
            return all;
        }
        all.into_iter().filter(|key| key_is_under(key, prefix)).collect()
    }

    fn unread_keys_inner(&self, in_list_element: bool) -> Vec<String> {
        let mut unread = Vec::new();
        for key in self.values.keys() {
            if !in_list_element && RESERVED_SCALARS.contains(&key.as_str()) {
                continue;
            }
            if !self.read_values.contains(key) {
                unread.push(key.clone());
            }
        }
        for (list_name, elements) in &self.lists {
            let has_tables = elements.iter().any(|item| item.table().is_some());
            if has_tables {
                // The loader refuses a list that mixes scalars and tables, so every element
                // of a list with a table is a table.
                let tables = elements
                    .iter()
                    .enumerate()
                    .filter_map(|(index, item)| item.table().map(|table| (index, table)));
                for (index, table) in tables {
                    let is_empty = table.values.is_empty() && table.lists.is_empty();
                    if is_empty && !self.read_lists.contains(list_name) {
                        unread.push(format!("{list_name}[{index}]"));
                    } else {
                        for sub_key in table.unread_keys_inner(true) {
                            unread.push(format!("{list_name}[{index}].{sub_key}"));
                        }
                    }
                }
            } else if !self.read_lists.contains(list_name) {
                unread.push(list_name.clone());
            } else {
                for index in 0..elements.len() {
                    let indexed = format!("{list_name}[{index}]");
                    if !self.read_values.contains(&indexed) {
                        unread.push(indexed);
                    }
                }
            }
        }
        unread.sort();
        unread.dedup();
        unread
    }
}

/// The value `text` of the on/off environment variable `variable`: `1` or `true` is on,
/// `0` or `false` is off, in any letter case.
///
/// # Errors
/// A message naming the variable for any other text: a wrong deployment setting must stop
/// the process.
pub fn parse_switch(variable: &str, text: &str) -> Result<bool, String> {
    if text == "1" || text.eq_ignore_ascii_case("true") {
        Ok(true)
    } else if text == "0" || text.eq_ignore_ascii_case("false") {
        Ok(false)
    } else {
        Err(format!("{variable} must be 1, true, 0 or false, not '{text}'"))
    }
}

/// The on/off environment variable `variable`; unset is off.
///
/// # Errors
/// The message of [`parse_switch`], or one for a value that is not text.
pub fn switch_from_env(variable: &str) -> Result<bool, String> {
    match std::env::var(variable) {
        Ok(text) => parse_switch(variable, &text),
        Err(VarError::NotPresent) => Ok(false),
        Err(VarError::NotUnicode(_)) => Err(format!("{variable} is not readable text")),
    }
}

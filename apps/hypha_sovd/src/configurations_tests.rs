use super::*;

/// The parameters of a file with `text`.
fn parameters(label: &str, text: &str, changed: bool) -> NodeParameters {
    let name = format!("sovd_configurations_{}_{label}.toml", std::process::id());
    let path = std::env::temp_dir().join(name);
    std::fs::write(&path, text).unwrap();
    let values = Parameters::from_toml_file(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    NodeParameters { values, changed }
}

#[test]
fn every_parameter_has_its_value_and_medkits_type() {
    let text = "
        rate = 20.0
        name = 'left'
        large = 9007199254740993
        exact = -9007199254740992
        [filter]
        on = true
        window = 5
        gains = [1, 2.5]
        [[sensors]]
        topic = '/a'
        axes = ['x', 'y']
        [[sensors]]
        topic = '/b'
        bits = [1, 2]
        flags = [true]
        none = []
        mixed = [1, 'a']
        [log]
        level = 'info'
        ";
    let parameters = parameters("types", text, false);
    let found: Vec<String> = rows(&parameters.values)
        .iter()
        .map(|row| format!("{}: {} = {}", row.name, row.kind, row.value))
        .collect();
    let expected = [
        "exact: int = -9007199254740992",
        "filter.gains: double_array = [1,2.5]",
        "filter.on: bool = true",
        "filter.window: int = 5",
        r#"large: int = "9007199254740993""#,
        r#"name: string = "left""#,
        "rate: double = 20",
        r#"sensors[0].axes: string_array = ["x","y"]"#,
        r#"sensors[0].topic: string = "/a""#,
        "sensors[1].bits: int_array = [1,2]",
        "sensors[1].flags: bool_array = [true]",
        r#"sensors[1].mixed: array = [1,"a"]"#,
        "sensors[1].none: array = []",
        r#"sensors[1].topic: string = "/b""#,
    ];
    assert_eq!(found, expected);
}

#[test]
fn the_answers_say_what_is_read_only_and_what_may_differ() {
    let same = parameters("same", "rate = 20\n", false);
    let changed = parameters("changed", "rate = 20\n", true);
    assert_eq!(
        list("gnss", Ok(&same)).to_string(),
        r#"{"items":[{"id":"rate","name":"rate","type":"parameter"}],"x-medkit":{"entity_id":"gnss","parameters":[{"name":"rate","value":20,"type":"int","read_only":true}]}}"#
    );
    assert_eq!(
        one("gnss", &changed, "rate").unwrap().to_string(),
        r#"{"id":"rate","data":20,"x-medkit":{"entity_id":"gnss","parameter":{"name":"rate","value":20,"type":"int","read_only":true,"description":"the file changed after the node started; the node may use another value"}}}"#
    );
    assert!(list("gnss", Ok(&changed)).to_string().contains(CHANGED));
    assert_eq!(one("gnss", &same, "speed"), None);
    assert_eq!(
        list("gnss", Err(&NoParameters::NotRunning)).to_string(),
        r#"{"items":[],"x-medkit":{"entity_id":"gnss","parameters":[]},"x-hypha":{"reason":"the node does not run"}}"#
    );
}

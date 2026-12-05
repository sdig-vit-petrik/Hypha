//! Registry rows follow their handle lifetime.

use hypha_core::introspection::{
    EndpointRow, InputBindingRow, InputRole, IntrospectionRegistry, IntrospectionRow, Row,
};

#[test]
fn an_input_binding_names_its_subscriber_and_rows_follow_their_handles() {
    let registry = IntrospectionRegistry::shared();
    let subscriber =
        IntrospectionRow::new(&registry, Row::Subscriber(EndpointRow::new("/in", "x/Y")));
    let binding = IntrospectionRow::new(
        &registry,
        Row::InputBinding(InputBindingRow {
            cycle: "control".into(),
            index: 0,
            topic: "/in".into(),
            subscriber: Some(subscriber.id()),
            role: InputRole::Required,
        }),
    );

    let snapshot = registry.snapshot();
    let subscriber_id = snapshot.subscribers.first().map(|row| row.id);
    assert_eq!(subscriber_id, Some(subscriber.id()));
    let input = snapshot.input_bindings.first();
    assert_eq!(input.and_then(|row| row.subscriber), subscriber_id);

    drop(binding);
    drop(subscriber);
    assert_eq!(registry.snapshot(), hypha_core::introspection::Snapshot::default());
}

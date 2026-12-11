//! A node cannot be created on a bus domain that the transport refuses. This is its own test
//! binary: the domain is read once per process, from `HYPHA_DOMAIN`.

use hypha_node::safe::{self, Error};
use hypha_node::timeline::HostOnly;

#[test]
fn a_domain_name_that_is_not_one_refuses_the_node_with_an_invalid_argument() {
    hypha_testkit::set_env("HYPHA_DOMAIN", "Not A Domain");
    // A CLI tool name skips the registry check, so the transport is the first to meet the domain.
    let refused = safe::node_create(&HostOnly, "_hyphacli_domain", None, None).map(drop);
    hypha_testkit::remove_env("HYPHA_DOMAIN");
    assert_eq!(refused, Err(Error::InvalidArgument));
}

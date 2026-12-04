//! A low open-file limit is raised when the process first uses the domain.
#![expect(clippy::expect_used, reason = "a failing test stops with its message")]

use hypha_sys::{Limit, open_file_limit, set_open_file_limit};

#[test]
fn the_first_use_of_the_domain_raises_a_low_open_file_limit() {
    let limit = open_file_limit().expect("read the limit");
    set_open_file_limit(Limit { current: Some(256), ..limit }).expect("lower the limit");
    hypha_iceoryx2::domain::config().expect("the domain");
    let soft = open_file_limit().expect("read the limit").current;
    let wanted = limit.maximum.map_or(10_240, |max| max.min(10_240));
    assert_eq!(soft, Some(wanted.max(256)));
}

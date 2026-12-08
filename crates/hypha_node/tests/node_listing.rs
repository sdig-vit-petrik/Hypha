//! The node listing of a domain leaves out a node whose registered name or executable the
//! C string cannot carry. This is its own test binary: the domain is read once per process.
#![expect(clippy::expect_used, reason = "a failed setup is a test failure")]

use hypha_node::safe;

#[test]
fn a_node_file_with_a_nul_byte_in_its_name_or_executable_is_left_out_of_the_listing() {
    let domain = format!("t_node_listing_{}", std::process::id());
    hypha_testkit::set_env("HYPHA_DOMAIN", &domain);
    let name = hypha_testkit::unique_name("listed");
    let node = safe::node_create(&name, None, None).expect("a node");
    let nodes = std::path::Path::new(hypha_shm::domain::SHARED_MEMORY_ROOT)
        .join(format!("hypha-{domain}"))
        .join("nodes");
    // A node file is the name, the pid and the executable, one per line. Nothing holds the
    // lock of these files, so their nodes are dead.
    let forged =
        [("1", "bad\0name\n7\nexe\n"), ("2", "badexe\n7\nex\0e\n"), ("3", "fine\n7\nexe\n")];
    for (id, text) in forged {
        std::fs::write(nodes.join(format!("{id}.node")), text).expect("a node file");
    }
    let mut listed = Vec::new();
    safe::list_nodes(&mut |node| {
        listed.push((node.name.to_string_lossy().into_owned(), node.pid, node.alive));
    })
    .expect("the listing");
    safe::node_destroy(&node);
    hypha_testkit::remove_env("HYPHA_DOMAIN");
    // Only the node of the forged file whose name and executable are C strings is listed.
    let listed_forged: Vec<_> = listed.into_iter().filter(|node| node.0 != name).collect();
    assert_eq!(listed_forged, [("fine".to_owned(), 7, false)]);
    let _ = std::fs::remove_dir_all(nodes.parent().expect("the domain directory"));
}

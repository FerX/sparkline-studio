use i_tree::tree::Tree;
use std::panic::{catch_unwind, AssertUnwindSafe};

#[test]
fn invalid_shared_node_indices_panic_instead_of_creating_invalid_references() {
    let tree = Tree::new(0_i32, 8);
    for index in [8, u32::MAX] {
        assert!(catch_unwind(|| tree.node(index)).is_err());
    }
}

#[test]
fn invalid_mutable_node_indices_panic_without_changing_the_store() {
    let mut tree = Tree::new(0_i32, 8);
    tree.insert(42);
    let root = tree.root;
    for index in [8, u32::MAX] {
        assert!(catch_unwind(AssertUnwindSafe(|| { tree.mut_node(index); })).is_err());
        assert_eq!(tree.root, root);
        assert_eq!(tree.find(42), Some(42));
    }
}

#[test]
fn valid_node_access_retains_the_same_backing_reference() {
    let mut tree = Tree::new(0_i32, 8);
    tree.insert(42);
    let index = tree.root;
    let expected = tree.node(index) as *const _;
    assert_eq!(tree.mut_node(index) as *mut _ as *const _, expected);
    tree.mut_node(index).value = 43;
    assert_eq!(tree.find(43), Some(43));
}

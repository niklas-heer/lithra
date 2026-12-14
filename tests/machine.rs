use lithra::capsule::{MAX_SOURCE, Machine};
use std::fs;

const EMBER: &str = include_str!("../examples/ember.mr");

#[test]
fn morrow_writes_only_the_declared_compiler_inputs() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("current");
    let machine = Machine::parse(EMBER).unwrap();
    machine.write(&dest).unwrap();
    assert_eq!(fs::read(dest.join("hostname")).unwrap(), b"ember");
    assert_eq!(fs::read(dest.join("start")).unwrap(), b"hello");
    let code = fs::read_to_string(dest.join("apps/hello.c")).unwrap();
    assert!(code.starts_with("#include <stdio.h>\nint main("));
    assert!(machine.write(&dest).is_err());
}

#[test]
fn reject_invalid_machine_inputs_before_the_guest_runs() {
    for source in [
        EMBER.replace("ember", "bad-host-"),
        EMBER.replace("hello", "../outside"),
        EMBER.replace("start: \"hello\"", "start: \"missing\""),
        EMBER.replace("machine()", "other()"),
        EMBER.replace("EMBER", "two\\nlines"),
        EMBER.replace("hostname: \"ember\"", "hostname: 42"),
        " ".repeat(MAX_SOURCE.saturating_add(1)),
    ] {
        assert!(Machine::parse(&source).is_err(), "{source}");
    }
}

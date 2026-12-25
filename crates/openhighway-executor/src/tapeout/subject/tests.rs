use super::version_in;

#[test]
fn tools_tell_their_versions() {
    for (log, tool, expected) in [
        ("\n Yosys 0.71 (git sha1 ab)\n", "Yosys", Some("0.71")),
        (
            " |  yosys -- Yosys Open SYnthesis Suite\nYosys 0.68\n",
            "Yosys",
            Some("0.68"),
        ),
        (
            "Magic 8.3 revision 715 - Compiled on\n",
            "Magic",
            Some("8.3.715"),
        ),
        (
            "OpenROAD 26Q4-4490-g51b519df38 \n",
            "OpenROAD",
            Some("26Q4-4490-g51b519df38"),
        ),
        ("Reading OpenROAD database\n", "OpenROAD", None),
        ("\u{fffd}\n", "Netgen", None),
    ] {
        assert_eq!(
            version_in(log.as_bytes(), tool).as_deref(),
            expected,
            "{log}"
        );
    }
}

use super::*;

const HASH: &str = "0123456789abcdef0123456789abcdef01234567";

fn dates(author: &str, committer: &str) -> [(String, String); 2] {
    let fields = |terminator: &str| {
        format!(
            "{HASH}\0\0Synthetic Author\0author@example.invalid\0{author}\0Synthetic Committer\0committer@example.invalid\0{committer}\0\0subject{terminator}"
        )
    };
    let [listed] = <[_; 1]>::try_from(parse_commit_list(&fields("\x1e"))).unwrap();
    let details = parse_commit_details(&fields("\0body"));
    [
        (listed.author_date, listed.committer_date),
        (details.author_date, details.committer_date),
    ]
}

#[test]
fn reports_a_zero_offset_as_z_whichever_git_rendered_it() {
    for (author, committer) in [
        ("2026-01-02T03:04:05+00:00", "2026-01-02T03:04:06+00:00"),
        ("2026-01-02T03:04:05Z", "2026-01-02T03:04:06Z"),
    ] {
        for parsed in dates(author, committer) {
            assert_eq!(
                parsed,
                ("2026-01-02T03:04:05Z".into(), "2026-01-02T03:04:06Z".into()),
                "{author}"
            );
        }
    }
}

#[test]
fn keeps_a_nonzero_offset() {
    for parsed in dates("2026-01-02T05:04:05+02:00", "2026-01-01T22:04:05-05:00") {
        assert_eq!(
            parsed,
            (
                "2026-01-02T05:04:05+02:00".into(),
                "2026-01-01T22:04:05-05:00".into()
            )
        );
    }
}

#[test]
fn keeps_an_unknown_local_offset() {
    for parsed in dates("2026-01-02T03:04:05-00:00", "2026-01-02T03:04:06-00:00") {
        assert_eq!(
            parsed,
            (
                "2026-01-02T03:04:05-00:00".into(),
                "2026-01-02T03:04:06-00:00".into()
            )
        );
    }
}

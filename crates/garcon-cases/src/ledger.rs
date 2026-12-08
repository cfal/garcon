//! Records each replayed corpus, so CI can prove that every tracked corpus ran.

use std::{
    env, fs,
    io::{self, Write},
    path::Path,
};

/// Names a directory that receives one entry per replayed corpus directory.
const LEDGER_VARIABLE: &str = "GARCON_CASES_LEDGER";

/// The file name suffix of a ledger entry. Each entry holds the canonical path
/// of one corpus directory and a newline.
const ENTRY_SUFFIX: &str = ".corpus";

/// Records `corpus` in the ledger named by [`LEDGER_VARIABLE`], if it is set.
/// A ledger that is set but cannot be written fails the replay, so a record
/// with a missing corpus never passes for complete.
pub(crate) fn record_replay(corpus: &Path) {
    let Some(ledger) = env::var_os(LEDGER_VARIABLE) else {
        return;
    };
    let ledger = Path::new(&ledger);
    record(ledger, corpus).unwrap_or_else(|error| {
        panic!(
            "{LEDGER_VARIABLE}: cannot record {} in {}: {error}",
            corpus.display(),
            ledger.display()
        )
    });
}

// An entry is named by a hash of the corpus path. Test threads and binaries
// that replay the same corpus at once write identical entries, each through its
// own temporary file and an atomic rename.
fn record(ledger: &Path, corpus: &Path) -> io::Result<()> {
    let path = fs::canonicalize(corpus)?;
    let path = path
        .to_str()
        .ok_or_else(|| io::Error::other("the corpus path is not UTF-8"))?;
    let line = format!("{path}\n");
    fs::create_dir_all(ledger)?;
    let mut entry = tempfile::NamedTempFile::new_in(ledger)?;
    entry.write_all(line.as_bytes())?;
    entry.persist(ledger.join(format!("{:016x}{ENTRY_SUFFIX}", fnv1a(line.as_bytes()))))?;
    Ok(())
}

fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeSet, thread};

    use super::*;

    fn entries(ledger: &Path) -> BTreeSet<String> {
        fs::read_dir(ledger)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.to_string_lossy().ends_with(ENTRY_SUFFIX))
            .map(|path| fs::read_to_string(path).unwrap())
            .collect()
    }

    #[test]
    fn concurrent_replays_record_each_corpus_once_by_its_canonical_path() {
        let root = tempfile::tempdir().unwrap();
        let ledger = root.path().join("ledger");
        let corpora = ["first", "second"].map(|name| {
            let corpus = root.path().join(name);
            fs::create_dir(&corpus).unwrap();
            corpus
        });
        thread::scope(|scope| {
            for _ in 0..8 {
                for corpus in &corpora {
                    let ledger = &ledger;
                    // The same corpus through a path that is not canonical.
                    let indirect = corpus.join("..").join(corpus.file_name().unwrap());
                    scope.spawn(move || record(ledger, &indirect).unwrap());
                }
            }
        });
        let expected: BTreeSet<String> = corpora
            .iter()
            .map(|corpus| format!("{}\n", fs::canonicalize(corpus).unwrap().to_str().unwrap()))
            .collect();
        assert_eq!(entries(&ledger), expected);
        let names = fs::read_dir(&ledger)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(names.len(), 2, "{names:?}");
    }

    const CHILD_CORPUS: &str = "GARCON_CASES_LEDGER_TEST_CORPUS";

    #[test]
    fn replay_child() {
        let Some(corpus) = env::var_os(CHILD_CORPUS) else {
            return;
        };
        crate::replay(corpus, |_, _| Ok(serde_json::json!(true)));
    }

    #[tokio::test]
    async fn replay_records_its_corpus_when_the_ledger_is_set() {
        let root = tempfile::tempdir().unwrap();
        let corpus = root.path().join("corpus");
        fs::create_dir(&corpus).unwrap();
        fs::write(
            corpus.join("cases.jsonl"),
            "{\"id\":\"f#0\",\"fn\":\"f\",\"args\":[],\"result\":true}\n",
        )
        .unwrap();
        let ledger = root.path().join("ledger");
        let mut child = tokio::process::Command::new(env::current_exe().unwrap());
        child
            .args(["--exact", "ledger::tests::replay_child", "--nocapture"])
            .env(CHILD_CORPUS, &corpus)
            .env(LEDGER_VARIABLE, &ledger);
        crate::child_test::run_passing_child_test(child).await;
        let canonical = fs::canonicalize(&corpus).unwrap();
        assert_eq!(
            entries(&ledger),
            BTreeSet::from([format!("{}\n", canonical.to_str().unwrap())])
        );
    }

    #[test]
    fn a_missing_corpus_is_an_error_rather_than_a_silent_gap() {
        let root = tempfile::tempdir().unwrap();
        let error = record(&root.path().join("ledger"), &root.path().join("absent")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }
}

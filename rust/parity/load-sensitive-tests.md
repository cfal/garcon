# Load-sensitive tests

The gate runs the workspace tests serially and then once in parallel. A test
binary that fails only in the parallel run is run again alone. One that then
passes is recorded here with the gated commit and is owed a fix that replaces
its timing with barriers or paused time. A binary already recorded here that
needs a second rerun stops the push.

| Gated commit | Rerun arguments | Tests that failed under load |
| --- | --- | --- |
| 025f1101d | `-p garcon-agents-common --lib` | test acp::transport::tests::accepts_a_final_unterminated_stdout_reply_when_the_child_exits ... FAILED test result: FAILED. 384 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 9.51s test broadcasts_each_snippet_and_preamble_catalog_mutation ... FAILED test result: FAILED. 53 pass |
| 025f1101d | `-p garcon-controller --test catalog_routes` | test acp::transport::tests::accepts_a_final_unterminated_stdout_reply_when_the_child_exits ... FAILED test result: FAILED. 384 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 9.51s test broadcasts_each_snippet_and_preamble_catalog_mutation ... FAILED test result: FAILED. 53 pass |

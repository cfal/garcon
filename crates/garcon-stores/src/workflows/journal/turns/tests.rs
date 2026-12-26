use super::{CONFIRM_TURN, OWNED_SETTINGS, READ_SETTINGS, RESERVE_TURN, SAVE_SETTINGS};
use crate::workflows::schema::JOURNAL_SCHEMA;
use rusqlite::{Connection, StatementStatus, params_from_iter};

#[test]
fn preparing_the_last_launch_avoids_scanning_prior_attempts() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(&JOURNAL_SCHEMA.join(";")).unwrap();
    db.execute_batch(
        "INSERT INTO frozen_source VALUES ('bundle','{}');
         INSERT INTO execution_state(id,name,status,bundle_digest,snapshot_version,evaluator_version,
             snapshot_json,journal_version,journal_bytes,last_event,archived,created_at,updated_at)
         VALUES ('run','Run','active','bundle',1,'garcon-workflows/5 monty-1.7.0','{}',0,0,0,0,'t0','t0');
         WITH RECURSIVE history(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM history WHERE n<2048)
         INSERT INTO workflow_operations(run_id,id,ordinal,branch_key,sequence,action_id,occurrence,
             kind,origin,status,intent_digest,data_json,causes_json,attempts,created_version)
         SELECT 'run','op'||n,n,'main',n,'write',n,'agent','program',
             CASE WHEN n=2048 THEN 'running' ELSE 'completed' END,'intent','{}','[]',1,1 FROM history;
         INSERT INTO workflow_attempts(run_id,operation_id,number,status,executor_id,chat_id,
             request_id,turn_id,client_message_id,chat_confirmed,claimed_at,settled_at,turn_reserved,
             settings_json,receipt_json,accepted_turn)
         SELECT run_id,id,1,CASE WHEN ordinal=2048 THEN 'claimed' ELSE 'succeeded' END,
             'local','chat'||ordinal,'request'||ordinal,'turn'||ordinal,'message'||ordinal,
             1,'t0',CASE WHEN ordinal<2048 THEN 't1' END,ordinal<2048,
             CASE WHEN ordinal<2048 THEN '{}' END,CASE WHEN ordinal<2048 THEN '{}' END,
             CASE WHEN ordinal<2048 THEN 'turn'||ordinal END
         FROM workflow_operations ORDER BY ordinal;",
    ).unwrap();

    for (sql, args) in [
        (READ_SETTINGS, &["run", "op2048", "1"][..]),
        (SAVE_SETTINGS, &["{}", "run", "op2048", "1"][..]),
        (RESERVE_TURN, &["run", "op2048", "1"][..]),
        (CONFIRM_TURN, &["{}", "turn2048", "run", "op2048", "1"][..]),
        (OWNED_SETTINGS, &["chat2048"][..]),
    ] {
        let mut statement = db.prepare(sql).unwrap();
        let args = params_from_iter(args);
        if statement.column_count() == 0 {
            assert_eq!(statement.execute(args).unwrap(), 1);
        } else {
            assert!(statement.exists(args).unwrap());
        }
        let steps = statement.get_status(StatementStatus::VmStep);
        assert!(steps < 1000, "{sql} took {steps} steps");
    }

    for ordinal in [2049, 2050] {
        db.execute(
            "INSERT INTO workflow_operations(run_id,id,ordinal,branch_key,sequence,action_id,occurrence,
                 kind,origin,status,intent_digest,data_json,causes_json,attempts,created_version)
             VALUES ('run','resume'||?1,?1,'main',?1,'resume',?1,'resume_agent','program','completed',
                 'intent','{}','[]',1,2)",
            [ordinal],
        ).unwrap();
        db.execute(
            "INSERT INTO workflow_attempts(run_id,operation_id,number,status,executor_id,chat_id,
                 request_id,turn_id,client_message_id,chat_confirmed,claimed_at,settled_at,settings_json)
             VALUES ('run','resume'||?1,1,'succeeded','local','chat2048','request'||?1,'turn'||?1,
                 'message'||?1,1,'t1','t2','{\"executorId\":\"local\"}')",
            [ordinal],
        ).unwrap();
        let mut statement = db.prepare(OWNED_SETTINGS).unwrap();
        let original: String = statement.query_row(["chat2048"], |row| row.get(0)).unwrap();
        assert_eq!(original, "{}");
        let steps = statement.get_status(StatementStatus::VmStep);
        assert!(
            steps < 1000,
            "ownership lookup after {ordinal} attempts took {steps} steps"
        );
    }
}

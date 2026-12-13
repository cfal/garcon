use std::collections::BTreeMap;
use std::rc::Rc;

use garcon_contract::workflows::{WorkflowBundle, WorkflowData};

use super::*;

const SOURCE: &str = r#"
local writer = agent { id = "write", prompt = "Draft." }
local helpers = { seen = {} }
return workflow {
  name = "Release",
  run = function(wf)
    local results = wf:parallel {
      a = function() helpers.seen[#helpers.seen + 1] = "a"; return writer:run({ part = "a" }) end,
      b = function() helpers.seen[#helpers.seen + 1] = "b"; return writer:run({ part = "b" }) end,
    }
    return results.a.text
  end
}
"#;

#[test]
fn long_simulated_chat_ids_hash_raw_operation_bytes() {
    let operation = format!("sim/1:verify:{}/1", "%C3%A9".repeat(20));
    let chat = simulated_chat(&operation, 2).expect("valid simulated chat");
    assert_eq!(
        chat.as_str(),
        "sim:sim/hash:de528cd6a888d9346d5818b95c0a83f5f29b5578f6221c325ddcfa28d7db0ccd:2"
    );
}

#[test]
fn every_evaluation_releases_its_lua_state_and_host() {
    let source = WorkflowBundle {
        entry: "main.lua".into(),
        semantics_version: Default::default(),
        files: BTreeMap::from([("main.lua".into(), SOURCE.into())]),
    };
    let bundle = Bundle::capture(&source, &Limits::SERVER).expect("the bundle is valid");
    for _ in 0..300 {
        let mut engine = Engine::load(
            &bundle,
            Domain::Simulation,
            &Limits::SERVER,
            &Interrupt::new(),
        )
        .ok()
        .expect("the workflow loads");
        engine.begin(&WorkflowData::new(), BTreeMap::new());
        engine.drive();
        let host = Rc::downgrade(&engine.sandbox.host);
        let lua = engine.sandbox.lua.weak();
        let evaluation = engine.finish(0);
        assert_eq!(evaluation.status, EvaluationStatus::Waiting);
        assert_eq!(evaluation.operations.len(), 2);
        assert!(host.upgrade().is_none());
        assert!(lua.try_upgrade().is_none());
    }
}

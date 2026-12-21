use serde_json::Value;

pub(super) fn inputs(
    module: &str,
    functions: &[(&'static str, usize)],
) -> Vec<(&'static str, Value)> {
    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../garcon-contract/tests/cases/common")
        .join(module);
    let mut inputs = Vec::new();
    for line in garcon_cases::read_case_text(&corpus).unwrap().lines() {
        let mut row: Value = garcon_js::json::from_str(line).unwrap();
        if row["result"]["$"] != "error"
            || !row["result"]["message"]
                .as_str()
                .is_some_and(|text| text.contains("[..]"))
        {
            continue;
        }
        let &(function, _) = functions
            .iter()
            .find(|(name, _)| row["fn"] == *name)
            .expect("unexpected request wildcard");
        let args = row["args"].as_array_mut().unwrap();
        garcon_cases::markers::expand_repeats(args.iter_mut()).unwrap();
        inputs.push((
            function,
            garcon_cases::unknown(function, args.first())
                .unwrap()
                .into_owned(),
        ));
    }
    for &(function, expected) in functions {
        assert_eq!(
            inputs.iter().filter(|(name, _)| *name == function).count(),
            expected,
            "{function}"
        );
    }
    inputs
}

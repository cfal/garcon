use super::*;

use std::process::Command;

use serde::Deserialize;

#[derive(Deserialize)]
struct Cases {
    zones: Vec<(Vec<String>, ZoneCases)>,
    instants: Vec<i64>,
    intl: Vec<(String, IntlCase)>,
}

impl Cases {
    fn load() -> Self {
        crate::json::from_str(include_str!("../../tests/fixtures/date-semantics.json")).unwrap()
    }
}

#[derive(Deserialize)]
struct ZoneCases {
    dates: Vec<(String, Option<i64>)>,
    local: Vec<(i64, Option<[i64; 9]>)>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum IntlCase {
    Accepted { days: Vec<IntlDay> },
    Rejected { error: [String; 2] },
}

#[derive(Deserialize)]
#[serde(untagged)]
enum IntlDay {
    Day { day: String },
    Rejected { error: [String; 2] },
}

#[test]
fn dates_and_time_zones_match_frozen_cases_in_separate_processes() {
    let binary = std::env::current_exe().unwrap();
    let cases = Cases::load();
    let zones = cases.zones.iter().flat_map(|(names, _)| names);
    assert_eq!(zones.clone().count(), 16);
    for zone in zones {
        let output = Command::new(&binary)
            .args([
                "--exact",
                "date_parse::tests::check_current_zone",
                "--nocapture",
            ])
            .env("TZ", zone)
            .env("GARCON_DATE_CASE_TZ", zone)
            .output()
            .unwrap();
        // A selector that matches no test also exits successfully.
        let stdout = String::from_utf8_lossy(&output.stdout);
        let summary = stdout
            .lines()
            .rev()
            .find(|line| line.starts_with("test result: "));
        assert!(
            output.status.success()
                && summary.is_some_and(
                    |line| line.starts_with("test result: ok. 1 passed; 0 failed; 0 ignored;")
                ),
            "TZ={zone}:\n{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr),
        );
    }
}

#[test]
fn check_current_zone() {
    // This entry point runs once per TZ in a fresh process, not through set_var.
    let Ok(zone) = std::env::var("GARCON_DATE_CASE_TZ") else {
        return;
    };
    let (_, cases) = Cases::load()
        .zones
        .into_iter()
        .find(|(names, _)| names.contains(&zone))
        .unwrap();
    for (text, expected) in cases.dates {
        assert_eq!(date_parse(&text), expected, "Date.parse({text:?})");
    }
    for (time, expected) in cases.local {
        let actual = local_calendar_fields(time).map(|fields| {
            [
                fields.year,
                fields.month.into(),
                fields.day.into(),
                fields.weekday.into(),
                fields.hour.into(),
                fields.minute.into(),
                fields.second.into(),
                fields.millisecond.into(),
                fields.timezone_offset.into(),
            ]
        });
        assert_eq!(actual, expected, "Date({time}) local fields");
    }
}

#[test]
fn explicit_intl_zones_are_independent_of_local_time() {
    let cases = Cases::load();
    for (name, expected) in cases.intl {
        match expected {
            IntlCase::Accepted { days } => {
                let zone = IntlTimeZone::parse(&name).unwrap();
                assert_eq!(days.len(), cases.instants.len());
                for (&time, expected) in cases.instants.iter().zip(days) {
                    let actual = zone.calendar_day(time);
                    match expected {
                        IntlDay::Day { day } => {
                            assert_eq!(actual.unwrap().to_string(), day, "{name}: {time}")
                        }
                        IntlDay::Rejected { error } => assert_eq!(
                            ["RangeError", actual.unwrap_err().to_string().as_str()],
                            error,
                            "{name}: {time}"
                        ),
                    }
                }
            }
            IntlCase::Rejected { error } => assert_eq!(
                [
                    "RangeError",
                    IntlTimeZone::parse(&name).unwrap_err().to_string().as_str()
                ],
                error,
                "{name}"
            ),
        }
    }
}

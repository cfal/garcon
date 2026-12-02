use garcon_agents_common::usage::{
    model_prices::MODEL_PRICES,
    usage_aggregator::{UsageAggregation, UsageAggregator},
    usage_pricing::{lookup_model_price, price_table_key, price_usage_record},
    usage_record::{
        NativeUsageTokenTotals, UsageRecord, UsageSpeed, merge_usage_copies, parse_timestamp_ms,
        token_count,
    },
};
use garcon_base::event_loop::EventLoopSteps;
use garcon_cases::{CaseError, replay, text, unknown};
use garcon_contract::usage::UsageReadRequest;
use garcon_interface::errors::AgentIntegrationError;
use garcon_js::{Number, date_parse::date_parse, json::from_slice};
use serde::Serialize;
use serde_json::{Value, json};

fn wire<T: Serialize>(value: T) -> Value {
    from_slice(&serde_json::to_vec(&value).unwrap()).unwrap()
}

fn record(function: &str, arg: Option<&Value>) -> Result<UsageRecord, CaseError> {
    let mut value = unknown(function, arg)?.into_owned();
    let timestamp_ms = value["timestampMs"]
        .as_f64()
        .expect("recorded usage timestamp");
    value["timestampMs"] = Value::from(timestamp_ms as i64);
    Ok(serde_json::from_value(value).expect("recorded usage record"))
}

#[test]
fn usage_pricing_matches_recorded_cases() {
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/usage-pricing"),
        |function, args| {
            Ok(match function {
                "priceTableKey" => wire(price_table_key(
                    text(function, args.first())?.expect("recorded model"),
                )),
                "lookupModelPrice" => wire(lookup_model_price(
                    text(function, args.first())?.expect("recorded model"),
                )),
                "priceUsageRecord" => wire(price_usage_record(&record(function, args.first())?)),
                _ => return Err(CaseError::unhandled(function)),
            })
        },
    );
}

#[test]
fn usage_records_match_recorded_cases() {
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/usage-record"),
        |function, args| {
            Ok(match function {
                "tokenCount" => wire(Number(token_count(
                    unknown(function, args.first())?.as_ref(),
                ))),
                "parseTimestampMs" => wire(parse_timestamp_ms(
                    unknown(function, args.first())?.as_ref(),
                )),
                "mergeUsageCopies" => wire(merge_usage_copies(
                    &record(function, args.first())?,
                    &record(function, args.get(1))?,
                )),
                _ => return Err(CaseError::unhandled(function)),
            })
        },
    );
}

#[test]
fn published_rates_are_non_negative_and_finite() {
    use garcon_agents_common::usage::model_prices::TokenRates;
    for (model, price) in MODEL_PRICES.iter() {
        let tiers = [Some(price.rates), price.long_context.map(|tier| tier.rates)];
        for TokenRates {
            input,
            output,
            cache_read,
            cache_write,
            cache_write_1h,
        } in tiers.into_iter().flatten()
        {
            for value in [input, output, cache_read, cache_write, cache_write_1h] {
                assert!(value.0.is_finite() && value.0 >= 0.0, "{model}");
            }
            assert!(cache_read.0 <= input.0, "{model}");
        }
    }
}

#[test]
fn model_price_table_matches_recording() {
    replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/usage-model-prices"
        ),
        |function, _| {
            if function != "modelPrices" {
                return Err(CaseError::unhandled(function));
            }
            Ok(wire(&*MODEL_PRICES))
        },
    );
}

#[test]
fn usage_aggregate_counts_match_the_wire_boundary() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/usage-aggregation"),
        |function, args| {
            if function != "aggregateUsage" {
                return Err(CaseError::unhandled(function));
            }
            let model = text(function, args.first())?.expect("recorded model");
            let counts: Vec<[f64; 2]> =
                serde_json::from_value(unknown(function, args.get(1))?.into_owned()).unwrap();
            let mut usage = UsageAggregator::new(UsageReadRequest {
                since_day: "2026-10-01".into(),
                until_day: "2026-10-31".into(),
                time_zone: "UTC".into(),
            })
            .unwrap();
            for [input, output] in counts {
                usage.add(&UsageRecord {
                    timestamp_ms: date_parse("2026-10-10T00:00:00Z").unwrap(),
                    model: model.into(),
                    session_id: "session".into(),
                    totals: NativeUsageTokenTotals {
                        uncached_input_tokens: Number(input),
                        cached_input_tokens: Number(0.0),
                        cache_write_tokens: Number(0.0),
                        output_tokens: Number(output),
                        reasoning_tokens: Number(0.0),
                    },
                    cache_write_1h_tokens: Number(0.0),
                    speed: UsageSpeed::Standard,
                    dedupe_key: None,
                });
            }
            Ok(
                match runtime.block_on(async {
                    usage
                        .finish(&mut EventLoopSteps::new("usage-aggregation-test"), None)
                        .await
                }) {
                    Ok(result) => wire(result),
                    Err(error) => {
                        let error = error
                            .downcast_ref::<AgentIntegrationError>()
                            .expect("typed usage report error");
                        json!({"$":"error","name":"AgentIntegrationError","message":error.message,
                    "properties":{"code":error.code.as_str(),"retryable":error.retryable}})
                    }
                },
            )
        },
    );
}

fn usage_record(timestamp: &str) -> UsageRecord {
    UsageRecord {
        timestamp_ms: date_parse(timestamp).unwrap(),
        model: "claude-sonnet-5-5".into(),
        session_id: "session-a".into(),
        totals: NativeUsageTokenTotals {
            uncached_input_tokens: Number(100.0),
            cached_input_tokens: Number(1000.0),
            cache_write_tokens: Number(0.0),
            output_tokens: Number(50.0),
            reasoning_tokens: Number(0.0),
        },
        cache_write_1h_tokens: Number(0.0),
        speed: UsageSpeed::Standard,
        dedupe_key: None,
    }
}

fn usage_window(zone: &str) -> UsageAggregator {
    UsageAggregator::new(UsageReadRequest {
        since_day: "2026-10-01".into(),
        until_day: "2026-10-31".into(),
        time_zone: zone.into(),
    })
    .unwrap()
}

async fn aggregate(records: &[UsageRecord], zone: &str) -> UsageAggregation {
    let mut aggregator = usage_window(zone);
    for record in records {
        aggregator.add(record);
    }
    aggregator
        .finish(&mut EventLoopSteps::new("usage-test"), None)
        .await
        .unwrap()
}

#[tokio::test]
async fn buckets_by_calendar_day_in_the_requested_zone() {
    let late = usage_record("2026-10-15T06:30:00Z");
    for (zone, expected) in [
        ("UTC", "2026-10-15"),
        ("America/Los_Angeles", "2026-10-14"),
        ("Asia/Kolkata", "2026-10-15"),
    ] {
        let result = aggregate(std::slice::from_ref(&late), zone).await;
        assert_eq!(
            result
                .buckets
                .iter()
                .map(|bucket| bucket.day.as_str())
                .collect::<Vec<_>>(),
            [expected],
            "{zone}"
        );
    }
}

#[tokio::test]
async fn drops_records_outside_the_window() {
    let result = aggregate(
        &[
            usage_record("2026-09-30T23:59:59Z"),
            usage_record("2026-10-01T00:00:00Z"),
            usage_record("2026-11-01T00:00:00Z"),
        ],
        "UTC",
    )
    .await;
    assert_eq!(result.buckets.len(), 1);
    assert_eq!(result.buckets[0].records, 1);
}

#[tokio::test]
async fn counts_one_copy_of_a_request_seen_in_several_transcripts_at_its_earliest_time() {
    let mut original = usage_record("2026-10-10T10:00:00Z");
    original.dedupe_key = Some("msg:req".into());
    let mut forked = original.clone();
    forked.timestamp_ms = date_parse("2026-10-12T10:00:00Z").unwrap();
    forked.session_id = "session-b".into();
    let mut streamed = original.clone();
    streamed.timestamp_ms = date_parse("2026-10-10T10:00:01Z").unwrap();
    streamed.totals.output_tokens = Number(80.0);
    let result = aggregate(&[forked, original, streamed], "UTC").await;
    assert_eq!(result.buckets.len(), 1);
    let bucket = &result.buckets[0];
    assert_eq!(bucket.day, "2026-10-10");
    assert_eq!(bucket.records, 1);
    assert_eq!(bucket.sessions, 1);
    assert_eq!(bucket.totals.output_tokens, 80);
    assert_eq!(result.distinct_sessions, 1);
}

#[tokio::test]
async fn keeps_unpriced_usage_as_tokens_without_inventing_a_cost() {
    let mut unpriced = usage_record("2026-10-10T10:00:00Z");
    unpriced.model = "unreleased-model".into();
    let result = aggregate(&[unpriced, usage_record("2026-10-10T11:00:00Z")], "UTC").await;
    let unpriced = result
        .buckets
        .iter()
        .find(|bucket| bucket.model == "unreleased-model")
        .unwrap();
    assert_eq!(wire(unpriced)["costUsd"], 0);
    assert_eq!(
        (
            unpriced.records,
            unpriced.unpriced_records,
            unpriced.unpriced_tokens
        ),
        (1, 1, 1150)
    );
    let priced = result
        .buckets
        .iter()
        .find(|bucket| bucket.model == "claude-sonnet-5-5")
        .unwrap();
    let expected = (100.0 * 2.0 + 1000.0 * 0.1 + 50.0 * 10.0) / 1_000_000.0;
    assert!((priced.cost_usd.0 - expected).abs() < 0.000_000_5);
    assert_eq!(priced.unpriced_records, 0);
}

#[tokio::test]
async fn counts_malformed_usage_only_inside_the_window_and_of_unknown_time_always() {
    let mut usage = usage_window("UTC");
    for time in [
        date_parse("2026-10-05T00:00:00Z"),
        date_parse("2026-08-05T00:00:00Z"),
        None,
    ] {
        usage.add_malformed(time).unwrap();
    }
    let result = usage
        .finish(&mut EventLoopSteps::new("usage-test"), None)
        .await
        .unwrap();
    assert_eq!(result.malformed_records, 2);
}

#[tokio::test]
async fn bounds_model_names_a_provider_writes() {
    let mut record = usage_record("2026-10-10T10:00:00Z");
    record.model = "x".repeat(500);
    assert_eq!(
        aggregate(&[record], "UTC").await.buckets[0].model,
        "x".repeat(200)
    );
}

#[tokio::test]
async fn sorts_buckets_by_day_and_model_and_counts_distinct_sessions_across_them() {
    let mut first = usage_record("2026-10-11T10:00:00Z");
    first.model = "gpt-5.4".into();
    first.session_id = "session-b".into();
    let mut second = usage_record("2026-10-10T10:00:00Z");
    second.model = "gpt-5.4".into();
    let mut third = usage_record("2026-10-10T11:00:00Z");
    third.model = "claude-opus-5-5".into();
    let result = aggregate(&[first, second, third], "UTC").await;
    assert_eq!(
        result
            .buckets
            .iter()
            .map(|bucket| format!("{} {}", bucket.day, bucket.model))
            .collect::<Vec<_>>(),
        [
            "2026-10-10 claude-opus-5-5",
            "2026-10-10 gpt-5.4",
            "2026-10-11 gpt-5.4",
        ]
    );
    assert_eq!(result.distinct_sessions, 2);
}

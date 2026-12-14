use std::{collections::HashMap, sync::LazyLock};

use garcon_contract::usage::UsageCategoryCost;
use garcon_js::{Number, trim};
use regex::Regex;
use serde::Serialize;

use super::{
    model_prices::{MODEL_PRICES, ModelPrice},
    usage_record::{UsageRecord, UsageSpeed},
};

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PricedUsage {
    pub cost_usd: Number,
    pub category_cost_usd: UsageCategoryCost,
    pub cache_savings_usd: Number,
}

const PRICE_CACHE_LIMIT: usize = 1024;

#[derive(Default)]
pub(super) struct PriceCache {
    prices: HashMap<String, Option<&'static ModelPrice>>,
}

impl PriceCache {
    fn lookup(&mut self, model: &str) -> Option<&'static ModelPrice> {
        if let Some(price) = self.prices.get(model) {
            return *price;
        }
        let price = lookup_model_price(model);
        if self.prices.len() >= PRICE_CACHE_LIMIT {
            self.prices.clear();
        }
        self.prices.insert(model.to_owned(), price);
        price
    }

    pub(super) fn price(&mut self, record: &UsageRecord) -> Option<PricedUsage> {
        price_with(record, |model| self.lookup(model))
    }
}

pub fn price_table_key(model: &str) -> String {
    static SUFFIXES: LazyLock<[Regex; 3]> = LazyLock::new(|| {
        [
            r"-v[0-9]+(?::[0-9]+)?$",
            r"-[0-9]{8}$",
            r"-[0-9]{4}-[0-9]{2}-[0-9]{2}$",
        ]
        .map(|pattern| Regex::new(pattern).expect("version suffix pattern"))
    });
    static CLAUDE_DOTTED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[0-9]\.[0-9]").expect("dotted Claude version pattern"));
    let key = trim(model).to_lowercase();
    let key = key.rsplit_once('/').map_or(key.as_str(), |(_, name)| name);
    let key = key.split_once('[').map_or(key, |(name, _)| name);
    let mut key = key.split_once("anthropic.").map_or(key, |(_, name)| name);
    for pattern in SUFFIXES.iter() {
        if let Some(suffix) = pattern.find(key) {
            key = &key[..suffix.start()];
        }
    }
    if !key.starts_with("claude-") {
        return key.into();
    }
    let mut result = key.to_owned();
    for matched in CLAUDE_DOTTED.find_iter(key) {
        let dot = matched.start() + 1;
        result.replace_range(dot..dot + 1, "-");
    }
    result
}

pub fn lookup_model_price(model: &str) -> Option<&'static ModelPrice> {
    MODEL_PRICES.get(price_table_key(model).as_str())
}

fn speed_multiplier(price: &ModelPrice, speed: UsageSpeed) -> Option<f64> {
    match speed {
        UsageSpeed::Standard => Some(1.0),
        UsageSpeed::Fast => Some(price.fast_multiplier.map_or(1.0, |value| value.0)),
        UsageSpeed::Flex => Some(price.flex_multiplier.map_or(1.0, |value| value.0)),
        UsageSpeed::Ultrafast => price.ultrafast_multiplier.map(|value| value.0),
        UsageSpeed::Unknown => None,
    }
}

pub fn price_usage_record(record: &UsageRecord) -> Option<PricedUsage> {
    price_with(record, lookup_model_price)
}

fn price_with(
    record: &UsageRecord,
    lookup: impl FnOnce(&str) -> Option<&'static ModelPrice>,
) -> Option<PricedUsage> {
    if record.speed == UsageSpeed::Unknown {
        return None;
    }
    let price = lookup(&record.model)?;
    let multiplier = speed_multiplier(price, record.speed)?;
    let uncached_input_tokens = record.totals.uncached_input_tokens.0;
    let cached_input_tokens = record.totals.cached_input_tokens.0;
    let cache_write_tokens = record.totals.cache_write_tokens.0;
    let output_tokens = record.totals.output_tokens.0;
    let prompt_tokens = uncached_input_tokens + cached_input_tokens + cache_write_tokens;
    let rates = price
        .long_context
        .filter(|context| prompt_tokens > context.prompt_tokens_above.0)
        .map_or(price.rates, |context| context.rates);
    let scale = multiplier / 1_000_000.0;
    let write_1h = record.cache_write_1h_tokens.0.min(cache_write_tokens);
    let category_cost_usd = UsageCategoryCost {
        input: Number(uncached_input_tokens * rates.input.0 * scale),
        cache_read: Number(cached_input_tokens * rates.cache_read.0 * scale),
        cache_write: Number(
            ((cache_write_tokens - write_1h) * rates.cache_write.0
                + write_1h * rates.cache_write_1h.0)
                * scale,
        ),
        output: Number(output_tokens * rates.output.0 * scale),
    };
    Some(PricedUsage {
        cost_usd: Number(
            category_cost_usd.input.0
                + category_cost_usd.cache_read.0
                + category_cost_usd.cache_write.0
                + category_cost_usd.output.0,
        ),
        category_cost_usd,
        cache_savings_usd: Number(
            cached_input_tokens * (rates.input.0 - rates.cache_read.0) * scale,
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_prices_match_direct_lookup_for_aliases_and_missing_models() {
        use super::super::usage_record::NativeUsageTokenTotals;
        let mut cache = PriceCache::default();
        for model in ["anthropic.claude-opus-4.6-20241022-v2:0", "missing-model"] {
            let mut record = UsageRecord {
                model: model.into(),
                timestamp_ms: 0,
                session_id: String::new(),
                dedupe_key: None,
                speed: UsageSpeed::Standard,
                cache_write_1h_tokens: Number(2.0),
                totals: NativeUsageTokenTotals {
                    uncached_input_tokens: Number(10.0),
                    cached_input_tokens: Number(3.0),
                    cache_write_tokens: Number(4.0),
                    output_tokens: Number(5.0),
                    reasoning_tokens: Number(0.0),
                },
            };
            assert_eq!(cache.price(&record).is_some(), model != "missing-model");
            for speed in [
                UsageSpeed::Standard,
                UsageSpeed::Fast,
                UsageSpeed::Flex,
                UsageSpeed::Ultrafast,
                UsageSpeed::Unknown,
            ] {
                record.speed = speed;
                assert_eq!(cache.price(&record), price_usage_record(&record));
            }
        }
    }

    #[test]
    fn aggregation_caches_are_independent_and_evict_only_on_a_miss_at_capacity() {
        let mut first = PriceCache::default();
        let model = "claude-opus-4-6";
        assert!(first.lookup(model).is_some());
        for i in 1..1024 {
            assert!(first.lookup(&format!("unknown-{i}")).is_none());
        }
        let mut second = PriceCache::default();
        assert!(
            second.prices.is_empty(),
            "a new aggregation inherited prices"
        );
        assert!(second.lookup("other").is_none());
        assert!(first.lookup(model).is_some());
        assert!(first.lookup("unknown-1").is_none());
        assert_eq!(first.prices.len(), 1024);
        assert!(first.lookup("next").is_none());
        assert_eq!(first.prices.len(), 1);
        assert!(first.prices.contains_key("next"));
        assert!(second.prices.contains_key("other"));
    }

    #[test]
    fn strips_version_suffixes_and_dotted_versions_with_ascii_digits_only() {
        assert_eq!(
            price_table_key("anthropic.claude-3.5-sonnet-20241022-v2:0"),
            "claude-3-5-sonnet"
        );
        assert_eq!(
            price_table_key(
                "claude-3.\u{663}-model-\u{663}\u{663}\u{663}\u{663}\u{663}\u{663}\u{663}\u{663}"
            ),
            "claude-3.\u{663}-model-\u{663}\u{663}\u{663}\u{663}\u{663}\u{663}\u{663}\u{663}"
        );
    }
}

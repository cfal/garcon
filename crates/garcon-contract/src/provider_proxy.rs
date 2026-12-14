use serde::{
    Deserialize, Deserializer, Serialize,
    de::{Error, MapAccess, Visitor, value::MapAccessDeserializer},
};
use url::Url;

const DEFAULT_NO_PROXY: &str = "localhost,127.0.0.1";
const MAX_ADDRESS_BYTES: usize = 2048;
const MAX_BYPASS_BYTES: usize = 4096;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(
    tag = "mode",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
pub enum ProviderProxyPolicy {
    #[default]
    Inherit,
    Direct,
    Custom {
        #[serde(skip_serializing_if = "Option::is_none")]
        http_proxy: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        https_proxy: Option<String>,
        no_proxy: String,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Input {
    mode: String,
    #[serde(default, deserialize_with = "present_string")]
    http_proxy: Option<String>,
    #[serde(default, deserialize_with = "present_string")]
    https_proxy: Option<String>,
    #[serde(default, deserialize_with = "present_string")]
    no_proxy: Option<String>,
}

fn present_string<'de, D: Deserializer<'de>>(reader: D) -> Result<Option<String>, D::Error> {
    String::deserialize(reader).map(Some)
}

impl<'de> Deserialize<'de> for ProviderProxyPolicy {
    fn deserialize<D: Deserializer<'de>>(reader: D) -> Result<Self, D::Error> {
        struct PolicyObject;
        impl<'de> Visitor<'de> for PolicyObject {
            type Value = ProviderProxyPolicy;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a proxy policy object")
            }

            fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<Self::Value, M::Error> {
                let input = Input::deserialize(MapAccessDeserializer::new(map))?;
                input.try_into().map_err(M::Error::custom)
            }
        }
        reader.deserialize_struct(
            "ProviderProxyPolicy",
            &["mode", "httpProxy", "httpsProxy", "noProxy"],
            PolicyObject,
        )
    }
}

impl TryFrom<Input> for ProviderProxyPolicy {
    type Error = &'static str;

    fn try_from(input: Input) -> Result<Self, Self::Error> {
        let Input {
            mode,
            http_proxy,
            https_proxy,
            no_proxy,
        } = input;
        if mode != "custom" {
            if http_proxy.is_some() || https_proxy.is_some() || no_proxy.is_some() {
                return Err("Proxy fields require Custom mode");
            }
            return match mode.as_str() {
                "direct" => Ok(Self::Direct),
                "inherit" => Ok(Self::Inherit),
                _ => Err("Invalid proxy mode"),
            };
        }
        let http_proxy = address(http_proxy.as_deref()).map_err(|_| "Invalid httpProxy")?;
        let https_proxy = address(https_proxy.as_deref()).map_err(|_| "Invalid httpsProxy")?;
        if http_proxy.is_none() && https_proxy.is_none() {
            return Err("Custom mode requires httpProxy or httpsProxy");
        }
        let list = no_proxy.as_deref().unwrap_or(DEFAULT_NO_PROXY);
        if list.len() > MAX_BYPASS_BYTES || list.chars().any(char::is_control) {
            return Err("Invalid noProxy");
        }
        let no_proxy = list
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(",");
        Ok(Self::Custom {
            http_proxy,
            https_proxy,
            no_proxy,
        })
    }
}

fn address(raw: Option<&str>) -> Result<Option<String>, ()> {
    let Some(raw) = raw else { return Ok(None) };
    if raw.len() > MAX_ADDRESS_BYTES || raw.chars().any(char::is_control) {
        return Err(());
    }
    let text = raw.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let (scheme, rest) = text.split_once("://").ok_or(())?;
    let authority = rest.strip_suffix('/').unwrap_or(rest);
    if !scheme.eq_ignore_ascii_case("http")
        || authority.contains(['/', '\\', '@', '?', '#'])
        || authority.ends_with(':')
    {
        return Err(());
    }
    let url = Url::parse(text).map_err(|_| ())?;
    let origin = url.origin().ascii_serialization();
    if !url.has_host() || url.port() == Some(0) || origin.len() > MAX_ADDRESS_BYTES {
        return Err(());
    }
    Ok(Some(origin))
}

#[cfg(test)]
mod tests {
    use serde_json::{from_value, json};

    use super::*;

    #[test]
    fn normalizes_origins_and_preserves_an_explicit_empty_bypass() {
        let input =
            json!({"mode":"custom","httpsProxy":" HTTP://EXAMPLE.test:80/ ","httpProxy":" "});
        let parsed: ProviderProxyPolicy = from_value(input).unwrap();
        assert_eq!(
            json!(parsed),
            json!({"mode":"custom","httpsProxy":"http://example.test","noProxy":"localhost,127.0.0.1"})
        );
        for (list, expected) in [("", ""), (" , ::1 , .internal, ", "::1,.internal")] {
            let input = json!({"mode":"custom","httpProxy":"http://[::1]:3128","noProxy":list});
            let policy: ProviderProxyPolicy = from_value(input).unwrap();
            assert_eq!(json!(policy)["noProxy"], expected);
            assert_eq!(
                from_value::<ProviderProxyPolicy>(json!(policy)).unwrap(),
                policy
            );
        }
    }

    #[test]
    fn rejects_invalid_or_ambiguous_routes_without_echoing_addresses() {
        for value in [
            json!(null),
            json!(["direct"]),
            json!(["custom", "http://proxy"]),
            json!({"mode":"inherit","httpProxy":""}),
            json!({"mode":"direct","noProxy":null}),
            json!({"mode":"custom"}),
            json!({"mode":"other"}),
            json!({"mode":"direct","env":{}}),
            json!({"mode":"custom","httpProxy":"http://localhost","noProxy":"a\nb"}),
            json!({"mode":"custom","httpProxy":"http://localhost","noProxy":"x".repeat(MAX_BYPASS_BYTES+1)}),
        ] {
            assert!(from_value::<ProviderProxyPolicy>(value).is_err());
        }
        for address in [
            "socks5://host",
            "https://host",
            "http:///host",
            "http://host:",
            "http://host:0",
            "http://host:65536",
            "http://host/a/..",
            "http://host?",
            "http://host#x",
            "http://user:private@host",
            "http://@host",
            "http://host\\",
            "http://h\nost",
        ] {
            let error =
                from_value::<ProviderProxyPolicy>(json!({"mode":"custom","httpProxy":address}))
                    .unwrap_err();
            assert!(!error.to_string().contains(address));
        }
    }
}

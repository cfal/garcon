use std::{fmt, io};

use garcon_base::private_file::secure_directory::PrivateFileName;
use serde_json::{Map, Value, json};

const GENERATION_BYTES: usize = 32;
const FILE_SUFFIX: &str = ".json";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CredentialNamespace {
    ApiProviders,
    Telegram,
}

impl CredentialNamespace {
    pub(super) fn directory(self) -> &'static str {
        match self {
            Self::ApiProviders => "api-providers",
            Self::Telegram => "telegram",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CredentialSlot {
    ProviderApiKey {
        provider_id: String,
        endpoint_id: String,
    },
    ProviderHeader {
        provider_id: String,
        endpoint_id: String,
        name: String,
    },
    TelegramBotToken,
}

impl CredentialSlot {
    pub fn namespace(&self) -> CredentialNamespace {
        match self {
            Self::ProviderApiKey { .. } | Self::ProviderHeader { .. } => {
                CredentialNamespace::ApiProviders
            }
            Self::TelegramBotToken => CredentialNamespace::Telegram,
        }
    }

    pub(super) fn identifiers_fit(&self, limit: usize) -> bool {
        match self {
            Self::ProviderApiKey {
                provider_id,
                endpoint_id,
            } => provider_id.len() <= limit && endpoint_id.len() <= limit,
            Self::ProviderHeader {
                provider_id,
                endpoint_id,
                name,
            } => provider_id.len() <= limit && endpoint_id.len() <= limit && name.len() <= limit,
            Self::TelegramBotToken => true,
        }
    }

    pub(super) fn to_value(&self) -> Value {
        match self {
            Self::ProviderApiKey {
                provider_id,
                endpoint_id,
            } => json!({
                "type": "provider-api-key",
                "providerId": provider_id,
                "endpointId": endpoint_id,
            }),
            Self::ProviderHeader {
                provider_id,
                endpoint_id,
                name,
            } => json!({
                "type": "provider-header",
                "providerId": provider_id,
                "endpointId": endpoint_id,
                "name": name,
            }),
            Self::TelegramBotToken => json!({ "type": "telegram-bot-token" }),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct CredentialGeneration([u8; GENERATION_BYTES]);

impl CredentialGeneration {
    pub(super) fn random() -> io::Result<Self> {
        let mut bytes = [0; GENERATION_BYTES];
        getrandom::fill(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
        Ok(Self(bytes))
    }

    pub fn parse(text: &str) -> Option<Self> {
        if text.len() != GENERATION_BYTES * 2 {
            return None;
        }
        let mut bytes = [0; GENERATION_BYTES];
        for (index, pair) in text.as_bytes().as_chunks::<2>().0.iter().enumerate() {
            bytes[index] = (hex_digit(pair[0])? << 4) | hex_digit(pair[1])?;
        }
        Some(Self(bytes))
    }

    pub(super) fn file_name(self) -> io::Result<PrivateFileName> {
        PrivateFileName::new(&format!("{self}{FILE_SUFFIX}"))
            .ok_or_else(|| io::Error::other("Invalid credential file name"))
    }

    pub(super) fn from_file_name(name: &PrivateFileName) -> Option<Self> {
        Self::parse(name.as_str().strip_suffix(FILE_SUFFIX)?)
    }
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

impl fmt::Display for CredentialGeneration {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0
            .iter()
            .try_for_each(|byte| write!(formatter, "{byte:02x}"))
    }
}

impl fmt::Debug for CredentialGeneration {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("CredentialGeneration")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CredentialReference {
    generation: CredentialGeneration,
}

impl CredentialReference {
    pub(super) fn new(generation: CredentialGeneration) -> Self {
        Self { generation }
    }

    pub fn generation(&self) -> CredentialGeneration {
        self.generation
    }

    pub fn parse(value: &Value) -> Option<Self> {
        let object = value.as_object().filter(|object| object.len() == 1)?;
        let generation = CredentialGeneration::parse(object.get("generation")?.as_str()?)?;
        Some(Self { generation })
    }

    pub fn to_value(&self) -> Value {
        Value::Object(Map::from_iter([(
            "generation".to_owned(),
            Value::String(self.generation.to_string()),
        )]))
    }
}

impl serde::Serialize for CredentialReference {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut fields = serializer.serialize_struct("CredentialReference", 1)?;
        fields.serialize_field("generation", &self.generation.to_string())?;
        fields.end()
    }
}

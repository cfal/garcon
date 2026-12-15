use garcon_js::utf16;
use serde::{Deserialize, Serialize};

pub const GIT_NAME_DESCRIPTION_LIMIT: usize = 2_000;
pub const GIT_NAME_LIMIT: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GenerateGitNameResponse {
    pub name: String,
}

#[derive(Deserialize)]
#[serde(try_from = "NameFields")]
pub struct GenerateGitNameRequest {
    pub description: String,
    pub previous_name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct NameFields {
    description: String,
    previous_name: String,
}

impl TryFrom<NameFields> for GenerateGitNameRequest {
    type Error = &'static str;

    fn try_from(fields: NameFields) -> Result<Self, Self::Error> {
        if utf16::len(&fields.description) > GIT_NAME_DESCRIPTION_LIMIT
            || utf16::len(&fields.previous_name) > GIT_NAME_LIMIT
        {
            return Err("Invalid Git name suggestion request.");
        }
        Ok(Self {
            description: fields.description,
            previous_name: fields.previous_name,
        })
    }
}

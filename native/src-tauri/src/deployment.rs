use url::Url;

#[derive(Clone, Debug)]
pub(crate) struct Deployment(Url);

impl Deployment {
    pub(crate) fn parse(input: &str) -> Result<Self, String> {
        let input = input.trim();
        if input.contains(['\\', '%'])
            || input.chars().any(char::is_control)
            || input.split('/').any(|part| part == "." || part == "..")
        {
            return Err("Enter a valid HTTP or HTTPS server URL.".into());
        }
        let mut url =
            Url::parse(input).map_err(|_| "Enter a complete HTTP or HTTPS server URL.")?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err("Use an HTTP or HTTPS server URL.".into());
        }
        if url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(
                "Use a server URL without credentials, query parameters, or a fragment.".into(),
            );
        }
        if url.path().contains('%') || url.path().contains("//") {
            return Err("Use an unescaped server mount path without repeated slashes.".into());
        }
        if !url.path().ends_with('/') {
            url.set_path(&format!("{}/", url.path()));
        }
        Ok(Self(url))
    }

    pub(crate) fn url(&self) -> &Url {
        &self.0
    }

    pub(crate) fn allows(&self, url: &Url) -> bool {
        url.origin() == self.0.origin()
            && url.username().is_empty()
            && url.password().is_none()
            && !url.path().contains('%')
            && !url.path().contains("//")
            && (url.path().starts_with(self.0.path())
                || url.path() == self.0.path().trim_end_matches('/'))
    }
}

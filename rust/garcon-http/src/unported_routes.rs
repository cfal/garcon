use indexmap::IndexMap;
use serde::Deserialize;

const INVENTORY: &str = include_str!("unported-routes.json");

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UnportedRoute {
    pub method: String,
    pub path: String,
    #[serde(default)]
    pub no_auth: bool,
    #[serde(default)]
    pub no_store: bool,
    #[serde(default)]
    pub response_headers: IndexMap<String, String>,
}

pub fn unported_routes() -> Result<Vec<UnportedRoute>, serde_json::Error> {
    parse_inventory(INVENTORY)
}

fn parse_inventory(source: &str) -> Result<Vec<UnportedRoute>, serde_json::Error> {
    garcon_js::json::from_str(source)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unported_routes_keep_auth_and_response_metadata() {
        let routes = parse_inventory(r#"[
          {"method":"POST","path":"/fixture","noStore":true},
          {"method":"GET","path":"/fixture/:id","noAuth":true,"responseHeaders":{"Referrer-Policy":"no-referrer"}}
        ]"#).unwrap();
        let routes: IndexMap<_, _> = routes
            .into_iter()
            .map(|route| {
                (
                    (route.method, route.path),
                    (route.no_auth, route.no_store, route.response_headers),
                )
            })
            .collect();
        assert!(!routes[&("POST".into(), "/fixture".into())].0);
        assert!(routes[&("POST".into(), "/fixture".into())].1);
        let public = &routes[&("GET".into(), "/fixture/:id".into())];
        assert!(public.0);
        assert!(!public.1);
        assert_eq!(public.2["Referrer-Policy"], "no-referrer");
    }
}

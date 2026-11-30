use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use http::header::{CONTENT_DISPOSITION, RANGE};
use http::{Method, Response};

use super::super::app_title::PublicAppTitle;
use super::super::asset_cache::{ASSET_CACHE_BUDGET, AssetCache};
use super::super::compose_routes::RouteMap;
use super::super::compression::NativeResponse;
use super::super::http_route_types::{Route, RouteMetadata, RouteResponse};
use super::super::static_assets::{serve_manifest, serve_path, serve_shell};

pub struct StaticRoutes {
    pub web_build_dir: PathBuf,
    pub base_path: String,
    pub app_title: Rc<dyn Fn() -> PublicAppTitle>,
}

fn as_route_response(native: NativeResponse) -> RouteResponse {
    let mut response = Response::new(Some(native.body));
    *response.status_mut() = native.status;
    *response.headers_mut() = native.headers;
    response
}

pub fn create_static_routes(options: StaticRoutes) -> RouteMap<Route> {
    let options = Rc::new(options);
    let public = RouteMetadata {
        no_auth: true,
        ..Default::default()
    };
    let shell_options = Rc::clone(&options);
    let shell = Route::new(public.clone(), move |_, _, _| {
        let options = Rc::clone(&shell_options);
        async move {
            let title = (options.app_title)();
            Ok(as_route_response(
                serve_shell(&options.web_build_dir, &options.base_path, &title).await?,
            ))
        }
    });
    let manifest_options = Rc::clone(&options);
    let manifest = Route::new(public.clone(), move |_, _, _| {
        let options = Rc::clone(&manifest_options);
        async move {
            let title = (options.app_title)();
            Ok(as_route_response(
                serve_manifest(&options.web_build_dir, &title).await?,
            ))
        }
    });
    let file_options = Rc::clone(&options);
    let cache = Arc::new(AssetCache::new(ASSET_CACHE_BUDGET));
    let file_cache = Arc::clone(&cache);
    let file = Route::with_file_body(public.clone(), move |request, url, _| {
        let options = Rc::clone(&file_options);
        let cache = file_cache.clone();
        let head = request.method() == Method::HEAD;
        let buffer = !head && !request.headers().contains_key(RANGE);
        async move {
            let mut file =
                serve_path(&options.web_build_dir, url.path(), buffer.then_some(&cache)).await;
            if head {
                // Bun adds this implicit header only when sending the file body.
                file.headers_mut().remove(CONTENT_DISPOSITION);
            }
            Ok(file)
        }
    });
    let worker = Route::with_file_body(public, move |request, _, _| {
        let options = Rc::clone(&options);
        let cache = cache.clone();
        let buffer = request.method() != Method::HEAD && !request.headers().contains_key(RANGE);
        async move {
            Ok(serve_path(
                &options.web_build_dir,
                "/service-worker.js",
                buffer.then_some(&cache),
            )
            .await)
        }
    });
    let get = |route| [(Method::GET, route)].into();
    RouteMap::from([
        ("/".into(), get(shell.clone())),
        ("/index.html".into(), get(shell.clone())),
        ("/icons/*".into(), get(file.clone())),
        ("/site.webmanifest".into(), get(manifest)),
        ("/service-worker.js".into(), get(worker)),
        ("/_app/*".into(), get(file)),
        ("/chat".into(), get(shell.clone())),
        ("/chat/".into(), get(shell.clone())),
        ("/chat/:id".into(), get(shell.clone())),
        ("/setup".into(), get(shell.clone())),
        ("/login".into(), get(shell)),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn routes() -> RouteMap<Route> {
        create_static_routes(StaticRoutes {
            web_build_dir: PathBuf::new(),
            base_path: String::new(),
            app_title: Rc::new(PublicAppTitle::default),
        })
    }

    #[test]
    fn serves_the_spa_shell_for_the_bare_chat_route() {
        let routes = routes();
        for path in ["/chat", "/chat/"] {
            assert!(routes[path].contains_key(&Method::GET));
        }
    }

    #[test]
    fn serves_checksum_addressed_icon_assets_through_a_bounded_public_route() {
        let routes = routes();
        assert!(routes["/icons/*"].contains_key(&Method::GET));
        assert!(!routes.contains_key("/favicon.ico"));
    }
}

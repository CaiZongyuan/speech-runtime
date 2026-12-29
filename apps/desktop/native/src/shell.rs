use nsh_core::{
    element::desktop::window,
    prelude::*,
    web_resource::{WebResource, WebResourceRequest},
};
use nsh_platform_windows::{AppOptions, AppSource, Root, run_app};

const ORIGIN: &str = "app-assets://app/";
const APP_ID: &str = "dev.speech-runtime.desktop";

fn resource(url: &str) -> Option<(&'static str, &'static [u8])> {
    let path = url.strip_prefix(ORIGIN)?.split(['?', '#']).next()?;
    match path {
        "" | "index.html" | "developer/events" | "settings" => {
            Some(("text/html", include_bytes!("../../dist/index.html")))
        }
        "app.js" => Some(("text/javascript", include_bytes!("../../dist/app.js"))),
        "index.css" => Some(("text/css", include_bytes!("../../dist/index.css"))),
        "inter-latin-wght-normal.woff2" => Some((
            "font/woff2",
            include_bytes!("../../dist/inter-latin-wght-normal.woff2"),
        )),
        _ => None,
    }
}

fn serve(request: WebResourceRequest) {
    if request.method() == "GET"
        && let Some((mime, bytes)) = resource(request.url())
    {
        request.respond(WebResource::new(mime, bytes));
    } else {
        request.fail();
    }
}

#[component]
pub fn Desktop() -> impl IntoElement {
    window().id("main").content(|| {
        let web = element_ref();
        web_view(ORIGIN)
            .flex_1()
            .element_ref(&web)
            .url_scheme("app-assets", serve)
            .on_message(move |message: &str| web.post_message(speech_desktop::reply(message)))
    })
}

pub fn run() -> std::process::ExitCode {
    run_app(
        AppSource::Rust(Root::of::<Desktop>().app_id(APP_ID)),
        AppOptions {
            app_id: APP_ID.into(),
            title: "Speech Runtime".into(),
            size: (1120, 760),
            ..Default::default()
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_entry_points_and_restricted_assets() {
        let (_, home) = resource(ORIGIN).unwrap();
        let html = std::str::from_utf8(home).unwrap();
        for route in ["developer/events?from=reload#event", "settings"] {
            assert_eq!(resource(&format!("{ORIGIN}{route}")).unwrap().1, home);
        }
        for file in ["app.js", "index.css"] {
            assert!(html.contains(&format!("/{file}")));
            assert!(!resource(&format!("{ORIGIN}{file}")).unwrap().1.is_empty());
        }
        assert!(resource("app-assets://other/app.js").is_none());
        assert!(resource("app-assets://app/../Cargo.toml").is_none());
        assert!(resource("app-assets://app/missing.js").is_none());
    }
}

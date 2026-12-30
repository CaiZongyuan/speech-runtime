use nsh_core::{
    desktop::WindowAttributes,
    element::desktop::{on_app_quit, on_quit_request, quit, window},
    prelude::*,
    web_resource::{WebResource, WebResourceRequest},
};
use nsh_platform_windows::{AppOptions, AppSource, Root, run_app};
use speech_desktop::Host;
use std::{cell::RefCell, rc::Rc};

const ORIGIN: &str = "app-assets://app/";
const APP_ID: &str = "dev.speech-runtime.desktop";

fn index() -> &'static [u8] {
    #[cfg(feature = "push-to-talk")]
    {
        static PAGE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        PAGE.get_or_init(|| {
            include_str!("../../dist/index.html").replacen(
                "<head>",
                r#"<head><meta name="speech-push-to-talk" content="1">"#,
                1,
            )
        })
        .as_bytes()
    }
    #[cfg(not(feature = "push-to-talk"))]
    include_bytes!("../../dist/index.html")
}

fn resource(url: &str) -> Option<(&'static str, &'static [u8])> {
    let path = url.strip_prefix(ORIGIN)?.split(['?', '#']).next()?;
    match path {
        "" | "index.html" | "realtime" | "models" | "developer/events" | "settings" => {
            Some(("text/html", index()))
        }
        "app.js" => Some(("text/javascript", include_bytes!("../../dist/app.js"))),
        "index.css" => Some(("text/css", include_bytes!("../../dist/index.css"))),
        "licenses.txt" => Some((
            "text/plain; charset=utf-8",
            concat!(
                include_str!("../../THIRD_PARTY_NOTICES.md"),
                "\n\n",
                include_str!("../../dist/dependencies.md")
            )
            .as_bytes(),
        )),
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
    let host = Rc::new(RefCell::new(Some(Host::default())));
    let close = {
        let host = host.clone();
        move || {
            if let Some(mut speech) = host.borrow_mut().take() {
                speech.cancel();
                spawn(async move {
                    let _ = blocking(move || speech.shutdown()).await;
                    quit();
                });
            }
        }
    };
    on_quit_request(close.clone());
    let fallback = host.clone();
    on_app_quit(move || {
        let speech = fallback.borrow_mut().take();
        if let Some(host) = &speech {
            host.cancel();
        }
        async move {
            if let Some(mut speech) = speech {
                let _ = blocking(move || speech.shutdown()).await;
            }
        }
    });
    let mut attributes = WindowAttributes::default();
    attributes.title = Some("Speech Runtime".into());
    attributes.close_on_press = Some(false);
    window()
        .id("main")
        .attributes(attributes)
        .on_close_press(move |_| close())
        .content(move || {
            let web = element_ref();
            let host = host.clone();
            let disconnect = {
                let host = host.clone();
                move || {
                    if let Some(speech) = host.borrow().as_ref() {
                        speech.cancel();
                    }
                }
            };
            let reload = disconnect.clone();
            web_view(format!("{ORIGIN}realtime"))
                .flex_1()
                .element_ref(&web)
                .url_scheme("app-assets", serve)
                .allow_navigation([] as [&str; 0])
                .on_load_start(move |_: &nsh_core::element::WebNavigation| reload())
                .on_error(move |_: &str| disconnect())
                .on_message(move |message: &str| {
                    if let Some(speech) = host.borrow_mut().as_mut() {
                        web.post_message(speech.reply(message));
                    }
                })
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
        assert_eq!(
            html.contains("speech-push-to-talk"),
            cfg!(feature = "push-to-talk")
        );
        for route in [
            "models",
            "realtime",
            "realtime?from=reload",
            "developer/events?from=reload#event",
            "settings",
        ] {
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

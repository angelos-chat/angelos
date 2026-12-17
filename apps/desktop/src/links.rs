//! Web links in what a gateway sends: a reply's Markdown links, and message files that are web
//! addresses. On every gateway a link asks before it opens, unless the owner trusts its site.
//! Core decides what a link's site is and whether the trusted sites cover it, so every app agrees.

use std::collections::BTreeSet;

use gpui::{App, ClipboardItem, Global, PromptLevel, Window};

/// The sites whose links open without asking, saved with the window state.
#[derive(Default)]
pub struct TrustedSites(pub BTreeSet<String>);

impl Global for TrustedSites {}

/// What clicking a link does.
#[derive(Debug, PartialEq, Eq)]
pub enum Click {
    /// Its site is trusted: open it.
    Open,
    /// Ask first, offering to trust this site.
    Ask(String),
}

/// What clicking `url` does, or `None` when it is not a safe web link and must not open.
pub fn click(url: &str, trusted: Vec<String>) -> Option<Click> {
    let site = hermes_core::link_site(url.to_owned())?;
    Some(if hermes_core::link_is_trusted(url.to_owned(), trusted) {
        Click::Open
    } else {
        Click::Ask(site)
    })
}

/// Opens a link from a chat: at once when its site is trusted, else after asking. Returns `false`
/// for a link that is not safe to open, which it leaves alone.
pub fn open(url: &str, window: &mut Window, cx: &mut App) -> bool {
    match click(url, trusted(cx)) {
        None => return false,
        Some(Click::Open) => cx.open_url(url),
        Some(Click::Ask(site)) => ask(url.to_owned(), site, window, cx),
    }
    true
}

fn ask(url: String, site: String, window: &mut Window, cx: &mut App) {
    let always = format!("Always Open Links to {site}");
    let answer = window.prompt(
        PromptLevel::Info,
        "Open Link?",
        Some(&url),
        &["Open", &always, "Copy Link", "Cancel"],
        cx,
    );
    window
        .spawn(cx, async move |cx| {
            let Ok(answer) = answer.await else {
                return;
            };
            let _ = cx.update(|window, cx| match answer {
                0 => cx.open_url(&url),
                1 => {
                    trust(site, cx);
                    cx.open_url(&url);
                }
                2 => {
                    cx.write_to_clipboard(ClipboardItem::new_string(url));
                    if let Some(Some(desktop)) = window.root::<crate::window::Desktop>() {
                        desktop.update(cx, |desktop, cx| desktop.show_notice("Link copied.", cx));
                    }
                }
                _ => {}
            });
        })
        .detach();
}

/// Trusts `site` from now on. The window saves the change.
pub fn trust(site: String, cx: &mut App) {
    cx.default_global::<TrustedSites>().0.insert(site);
}

/// Stops trusting `site`: its links ask again. The window saves the change.
pub fn forget(site: &str, cx: &mut App) {
    cx.default_global::<TrustedSites>().0.remove(site);
}

/// The trusted sites, in order.
pub fn trusted(cx: &App) -> Vec<String> {
    cx.try_global::<TrustedSites>()
        .map(|sites| sites.0.iter().cloned().collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sites(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn a_link_asks_unless_its_site_is_trusted() {
        let url = "https://docs.example.com/guide";
        assert_eq!(
            click(url, sites(&[])),
            Some(Click::Ask("docs.example.com".into()))
        );
        assert_eq!(click(url, sites(&["example.com"])), Some(Click::Open));
        assert_eq!(
            click(url, sites(&["other.org"])),
            Some(Click::Ask("docs.example.com".into()))
        );
        assert_eq!(
            click("https://www.Example.com/", sites(&[])),
            Some(Click::Ask("example.com".into())),
            "the site offered is the one core names"
        );
    }

    #[test]
    fn an_unsafe_link_never_opens_even_when_trusted() {
        let trusted = sites(&["example.com"]);
        for url in [
            "https://user:pw@example.com/",
            "https://user@example.com/",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "example.com",
            "",
        ] {
            assert_eq!(click(url, trusted.clone()), None, "{url:?}");
        }
    }

    #[gpui::test]
    fn trusting_a_site_opens_its_links_and_forgetting_it_asks_again(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let url = "https://example.com/a";
            let now = |cx: &App| click(url, trusted(cx));
            assert_eq!(now(cx), Some(Click::Ask("example.com".into())));
            trust("example.com".into(), cx);
            assert_eq!(trusted(cx), vec!["example.com".to_owned()]);
            assert_eq!(now(cx), Some(Click::Open));
            forget("example.com", cx);
            assert!(trusted(cx).is_empty());
            assert_eq!(now(cx), Some(Click::Ask("example.com".into())));
        });
    }
}

//! Which web links open without asking. A link in a chat (in a reply's Markdown, or a message file
//! that is a web address) asks the owner before it opens, on every gateway, unless its site is one
//! the owner trusts. The apps keep the trusted sites; these calls decide what a link's site is and
//! whether a list covers it, so every app agrees.

/// The site `url` goes to, as the owner trusts it: its host in lower case, without a closing dot
/// or a leading `www.` (`https://www.Example.com/a` → `example.com`). `None` for anything but an
/// `http`/`https` link with a host and no user name or password.
#[uniffi::export]
pub fn link_site(url: String) -> Option<String> {
    let parsed = url::Url::parse(url.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") || !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    site(parsed.host_str()?)
}

/// Whether `url` goes to one of `trusted_sites` or a subdomain of one: trusting `example.com`
/// covers `docs.example.com`, not `badexample.com`. A site without a dot (`localhost`) covers
/// only itself.
#[uniffi::export]
pub fn link_is_trusted(url: String, trusted_sites: Vec<String>) -> bool {
    let Some(host) = link_site(url) else { return false };
    trusted_sites.iter().filter_map(|trusted| site(trusted)).any(|trusted| {
        host == trusted
            || (trusted.contains('.') && host.strip_suffix(trusted.as_str()).is_some_and(|sub| sub.ends_with('.')))
    })
}

fn site(host: &str) -> Option<String> {
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    (!host.is_empty()).then(|| host.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site_of(url: &str) -> Option<String> {
        link_site(url.into())
    }

    fn trusted(url: &str, sites: &[&str]) -> bool {
        link_is_trusted(url.into(), sites.iter().map(|s| (*s).to_owned()).collect())
    }

    #[test]
    fn a_links_site_is_its_host_without_www() {
        assert_eq!(site_of("https://www.Example.com/a?b#c").as_deref(), Some("example.com"));
        assert_eq!(site_of("http://docs.example.com:8080/").as_deref(), Some("docs.example.com"));
        assert_eq!(site_of(" https://example.com./ ").as_deref(), Some("example.com"));
        assert_eq!(site_of("https://192.168.1.4/x").as_deref(), Some("192.168.1.4"));
        assert_eq!(site_of("https://bücher.de/").as_deref(), Some("xn--bcher-kva.de"), "shown as the browser goes");
        for url in ["mailto:a@example.com", "file:///etc/passwd", "javascript:alert(1)", "https://user:pw@example.com/",
                    "https://user@example.com/", "example.com", ""] {
            assert_eq!(site_of(url), None, "{url:?}");
        }
    }

    #[test]
    fn a_trusted_site_covers_itself_and_its_subdomains_only() {
        let sites = ["example.com", "WWW.GitHub.com"];
        assert!(trusted("https://example.com/x", &sites));
        assert!(trusted("https://www.example.com/x", &sites));
        assert!(trusted("https://docs.example.com/x", &sites));
        assert!(trusted("http://github.com/", &sites), "a stored www. counts as the site");
        assert!(!trusted("https://badexample.com/", &sites));
        assert!(!trusted("https://example.com.evil.net/", &sites));
        assert!(!trusted("https://user@example.com/", &sites), "an unsafe link is never trusted");
        assert!(!trusted("https://example.com/", &[]));
        assert!(!trusted("https://example.com/", &["", "  "]));
        assert!(trusted("http://localhost:3000/", &["localhost"]));
        assert!(!trusted("https://example.com/", &["com"]), "a site without a dot covers only itself");
    }
}

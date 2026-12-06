// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! What people paste into "Join a community": a bare code, or an invite link as the server's
//! preview page gives it, `https://<host>/invite/<code>`.

/// Where an invite has to be accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InviteTarget {
    /// The home server.
    Home { code: String },
    /// Another server. `domain` is the host of the link, `server_url` how to reach it.
    Foreign {
        domain: String,
        server_url: String,
        code: String,
    },
}

fn valid_code(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= 128
        && code
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Parses a code or link. `home_hosts` are the names the home server answers to (its domain
/// and the host of the URL it is reached at).
pub fn parse_invite(input: &str, home_hosts: &[&str]) -> Result<InviteTarget, String> {
    let input = input.trim();
    let bad = || "That is not an invite code or link.".to_owned();
    if input.is_empty() {
        return Err("Paste an invite code or link.".to_owned());
    }
    if !input.contains('/') {
        return valid_code(input)
            .then(|| InviteTarget::Home {
                code: input.to_owned(),
            })
            .ok_or_else(bad);
    }
    let with_scheme = if input.contains("://") {
        input.to_owned()
    } else {
        format!("https://{input}")
    };
    let url = reqwest::Url::parse(&with_scheme).map_err(|_| bad())?;
    let host = url.host_str().ok_or_else(bad)?.to_owned();
    let mut segments = url.path_segments().ok_or_else(bad)?;
    let code = segments
        .by_ref()
        .skip_while(|s| *s != "invite")
        .nth(1)
        .filter(|c| valid_code(c))
        .ok_or_else(bad)?
        .to_owned();
    let port = url.port().map_or_else(String::new, |p| format!(":{p}"));
    let authority = format!("{host}{port}");
    if home_hosts
        .iter()
        .any(|h| host.eq_ignore_ascii_case(h) || authority.eq_ignore_ascii_case(h))
    {
        return Ok(InviteTarget::Home { code });
    }
    // A server reached over HTTPS names itself with its port (core §3.1: `b.test:8443`); the
    // port of a plain-HTTP development server is not part of its name.
    let domain = if url.scheme() == "https" {
        authority.to_ascii_lowercase()
    } else {
        host.to_ascii_lowercase()
    };
    Ok(InviteTarget::Foreign {
        server_url: format!("{}://{host}{port}", url.scheme()),
        domain,
        code,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home(code: &str) -> InviteTarget {
        InviteTarget::Home { code: code.into() }
    }

    #[test]
    fn a_bare_code_is_for_the_home_server() {
        assert_eq!(
            parse_invite("  abc-123_X ", &["localhost"]),
            Ok(home("abc-123_X"))
        );
    }

    #[test]
    fn a_link_to_the_home_server_gives_its_code() {
        assert_eq!(
            parse_invite("http://localhost:8080/invite/k3j", &["localhost"]),
            Ok(home("k3j"))
        );
        assert_eq!(
            parse_invite(
                "https://Chat.Example.org/invite/k3j/",
                &["chat.example.org"]
            ),
            Ok(home("k3j"))
        );
    }

    #[test]
    fn a_link_to_another_host_is_foreign_and_keeps_scheme_and_port() {
        assert_eq!(
            parse_invite("https://b.localhost/invite/zz9", &["a.localhost"]),
            Ok(InviteTarget::Foreign {
                domain: "b.localhost".into(),
                server_url: "https://b.localhost".into(),
                code: "zz9".into()
            })
        );
        assert_eq!(
            parse_invite("http://B.test:8443/invite/zz9?x=1", &["a.test"]),
            Ok(InviteTarget::Foreign {
                domain: "b.test".into(),
                server_url: "http://b.test:8443".into(),
                code: "zz9".into()
            })
        );
    }

    #[test]
    fn a_ported_https_server_is_named_with_its_port() {
        assert_eq!(
            parse_invite("https://B.test:8443/invite/zz9", &["a.test:8443"]),
            Ok(InviteTarget::Foreign {
                domain: "b.test:8443".into(),
                server_url: "https://b.test:8443".into(),
                code: "zz9".into()
            })
        );
        // The home server's own ported link is home, and so is its port-less name.
        assert_eq!(
            parse_invite("https://a.test:8443/invite/k3j", &["a.test:8443", "a.test"]),
            Ok(home("k3j"))
        );
        // Another port of the same host is another server.
        assert!(matches!(
            parse_invite("https://a.test:9443/invite/k3j", &["a.test:8443"]),
            Ok(InviteTarget::Foreign { .. })
        ));
    }

    #[test]
    fn a_link_without_a_scheme_is_https() {
        let t = parse_invite("b.localhost/invite/zz9", &["a.localhost"]).unwrap();
        assert!(
            matches!(t, InviteTarget::Foreign { server_url, .. } if server_url == "https://b.localhost")
        );
    }

    #[test]
    fn garbage_is_refused() {
        for bad in [
            "",
            "   ",
            "a b",
            "https://x.test/other/abc",
            "https://x.test/invite/",
            "https://x.test/invite/a b",
        ] {
            assert!(parse_invite(bad, &["x.test"]).is_err(), "{bad:?}");
        }
    }
}

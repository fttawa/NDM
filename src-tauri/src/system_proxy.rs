//! 跟随系统代理时，本机和局域网设备直连。自定义代理不使用这些规则。

use base64::{engine::general_purpose::STANDARD, Engine as _};
use hyper_util::client::proxy::matcher::{Intercept, Matcher};
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use reqwest::{Proxy, Url};
use std::net::IpAddr;

fn local_host(host: &str) -> bool {
    let host = host.trim_end_matches('.');
    if let Ok(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
        return match ip.to_canonical() {
            IpAddr::V4(ip) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
            IpAddr::V6(ip) => {
                ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local()
            }
        };
    }
    // 仅依据 URL 本身判断，不为代理请求提前进行 DNS 查询。
    !host.contains('.') || host.ends_with(".localhost") || host.ends_with(".local")
}

// hyper-util 的代理地址和认证信息分开保存，reqwest 自定义路由需要一个完整的 URL。
fn proxy_url(proxy: Intercept) -> Option<Url> {
    let mut url = Url::parse(&proxy.uri().to_string()).ok()?;
    let decoded;
    let (user, pass) = if let Some(auth) = proxy.raw_auth() {
        auth
    } else if let Some(auth) = proxy.basic_auth() {
        decoded = STANDARD
            .decode(auth.as_bytes().strip_prefix(b"Basic ")?)
            .ok()?;
        std::str::from_utf8(&decoded).ok()?.split_once(':')?
    } else {
        return Some(url);
    };
    let encode = |s: &str| utf8_percent_encode(s, NON_ALPHANUMERIC).to_string();
    url.set_username(&encode(user)).ok()?;
    url.set_password(Some(&encode(pass))).ok()?;
    Some(url)
}

fn route(system: &Matcher, destination: &Url) -> Option<Url> {
    if local_host(destination.host_str()?) {
        return None;
    }
    let uri = destination.as_str().parse().ok()?;
    proxy_url(system.intercept(&uri)?)
}

pub fn for_downloads() -> Proxy {
    // 与 reqwest 默认行为使用同一个系统匹配器，保留环境变量、系统例外和逐跳重定向。
    let system = Matcher::from_system();
    Proxy::custom(move |url| route(&system, url))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_addresses_are_matched_without_dns() {
        for host in [
            "localhost",
            "nas",
            "printer.local.",
            "log.localhost",
            "127.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "172.31.255.254",
            "192.168.100.8",
            "169.254.1.10",
            "[::1]",
            "[fd00::2]",
            "[fe80::1]",
            "[::ffff:192.168.0.8]",
        ] {
            assert!(local_host(host), "{host}");
        }
        for host in [
            "localhost.example.org",
            "notlocal.example.org",
            "192.168.1.1.example.org",
            "172.15.0.1",
            "172.32.0.1",
            "192.169.0.1",
            "[2001:db8::1]",
            "[::ffff:192.0.2.1]",
        ] {
            assert!(!local_host(host), "{host}");
        }
    }

    #[test]
    fn system_rules_keep_scheme_exceptions_and_proxy_auth() {
        let system = Matcher::builder()
            .http("http://test:p%40ss%3Ax%25@proxy.invalid:8080")
            .https("socks5h://test:p%40ss%3Ax%25@proxy.invalid:1080")
            .no("direct.invalid,192.0.2.0/24")
            .build();
        let via = |url: &str| route(&system, &Url::parse(url).unwrap());
        for url in [
            "http://NAS:80",
            "http://10.0.0.2",
            "https://files.direct.invalid",
            "http://192.0.2.1",
        ] {
            assert!(via(url).is_none(), "{url}");
        }
        for url in ["http://files.invalid/", "https://files.invalid/"] {
            let uri = url.parse().unwrap();
            let original = system.intercept(&uri).unwrap();
            let routed = Matcher::builder()
                .all(via(url).unwrap().to_string())
                .build()
                .intercept(&uri)
                .unwrap();
            assert_eq!(routed.uri(), original.uri());
            assert_eq!(routed.basic_auth(), original.basic_auth());
            assert_eq!(routed.raw_auth(), original.raw_auth());
        }
    }
}

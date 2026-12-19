use std::time::Duration;

use reqwest::{Client, ClientBuilder};
use vpn_geo_app::{AppError, AppResult};
use vpn_geo_domain::{VERSION, model::ProxyEndpoint};

pub fn build_client(timeout: Duration, proxy: Option<&ProxyEndpoint>) -> AppResult<Client> {
    let mut builder = ClientBuilder::new()
        .timeout(timeout)
        .connect_timeout(timeout.min(Duration::from_secs(5)))
        .pool_max_idle_per_host(0)
        .user_agent(format!("vpn-geo/{VERSION}"))
        .redirect(reqwest::redirect::Policy::limited(3))
        .no_proxy();
    if let Some(proxy) = proxy {
        let proxy = reqwest::Proxy::all(proxy.to_url_string())
            .map_err(|error| AppError::http(format!("configure HTTP proxy: {error}")))?;
        builder = builder.proxy(proxy);
    }
    builder
        .build()
        .map_err(|error| AppError::http(format!("create HTTP client: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use vpn_geo_domain::model::ProxyScheme;

    #[test]
    fn builds_explicit_http_and_socks_proxy_clients() {
        let http = ProxyEndpoint {
            scheme: ProxyScheme::Http,
            host: "127.0.0.1".to_owned(),
            port: 7897,
            username: None,
            password: None,
        };
        assert!(build_client(Duration::from_secs(2), Some(&http)).is_ok());
        let socks = ProxyEndpoint {
            scheme: ProxyScheme::Socks5,
            host: "127.0.0.1".to_owned(),
            port: 7897,
            username: Some("user".to_owned()),
            password: Some("secret".to_owned()),
        };
        assert!(build_client(Duration::from_secs(2), Some(&socks)).is_ok());
        assert!(build_client(Duration::from_secs(2), None).is_ok());
    }
}

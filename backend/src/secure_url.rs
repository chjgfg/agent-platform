//! 安全连接第三方 API：仅允许 HTTPS 公网地址，并把 DNS 结果固定到本次连接。
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use reqwest::{Client, Url};

use crate::service::ServiceError;

/// 解析并校验主机地址，拒绝内网、回环、链路本地、保留和文档示例地址。
pub async fn client_for_public_https(url: &Url, timeout: Duration) -> Result<Client, ServiceError> {
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(ServiceError::invalid(
            "模型渠道必须使用不含凭证、查询参数或片段的 HTTPS URL",
        ));
    }

    let host = url
        .host_str()
        .ok_or_else(|| ServiceError::invalid("模型渠道 URL 缺少主机名"))?;
    let port = url
        .port_or_known_default()
        .ok_or_else(|| ServiceError::invalid("模型渠道 URL 缺少有效端口"))?;
    let mut builder = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        // 不读取 HTTP_PROXY/HTTPS_PROXY 等环境变量，否则请求可能绕过固定的公网 DNS 地址。
        .no_proxy()
        .timeout(timeout);

    // IP 字面量不会再经过 DNS；域名则在连接前解析并固定地址，避免 DNS 重绑定。
    if let Ok(address) = host.parse::<IpAddr>() {
        if !is_public_ip(address) {
            return Err(ServiceError::invalid("模型渠道不能指向非公网地址"));
        }
    } else {
        let resolved: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
            .await
            .map_err(|_| ServiceError::invalid("模型渠道主机名无法解析"))?
            .collect();
        if !resolved_addresses_are_public(&resolved) {
            return Err(ServiceError::invalid("模型渠道不能解析到非公网地址"));
        }
        builder = builder.resolve_to_addrs(host, &resolved);
    }

    builder
        .build()
        .map_err(|_| ServiceError::internal("无法初始化安全的模型渠道连接"))
}

/// DNS 结果中只要混入一个非公网地址就拒绝整个渠道，避免不同连接尝试落到内网。
fn resolved_addresses_are_public(addresses: &[SocketAddr]) -> bool {
    !addresses.is_empty() && addresses.iter().all(|address| is_public_ip(address.ip()))
}

/// 只把可全球路由的 IPv4/IPv6 地址交给第三方请求客户端。
fn is_public_ip(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => is_public_ipv4(ip),
        IpAddr::V6(ip) => is_public_ipv6(ip),
    }
}

fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    let value = u32::from(ip);
    let in_range = |network: [u8; 4], prefix: u32| {
        let mask = u32::MAX << (32 - prefix);
        value & mask == u32::from(Ipv4Addr::from(network)) & mask
    };

    // 这些网段包括私网、共享地址、回环、链路本地、文档、基准测试和多播地址。
    !(in_range([0, 0, 0, 0], 8)
        || in_range([10, 0, 0, 0], 8)
        || in_range([100, 64, 0, 0], 10)
        || in_range([127, 0, 0, 0], 8)
        || in_range([169, 254, 0, 0], 16)
        || in_range([172, 16, 0, 0], 12)
        || in_range([192, 0, 0, 0], 24)
        || in_range([192, 0, 2, 0], 24)
        || in_range([192, 88, 99, 0], 24)
        || in_range([192, 168, 0, 0], 16)
        || in_range([198, 18, 0, 0], 15)
        || in_range([198, 51, 100, 0], 24)
        || in_range([203, 0, 113, 0], 24)
        || in_range([224, 0, 0, 0], 4)
        || in_range([240, 0, 0, 0], 4))
}

fn is_public_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return is_public_ipv4(mapped);
    }
    let value = u128::from(ip);
    let in_range = |network: Ipv6Addr, prefix: u32| {
        let mask = u128::MAX << (128 - prefix);
        value & mask == u128::from(network) & mask
    };

    // 仅接受全球单播 2000::/3，并再排除协议、文档、6to4 等特殊用途网段。
    in_range(Ipv6Addr::new(0x2000, 0, 0, 0, 0, 0, 0, 0), 3)
        && !in_range(Ipv6Addr::new(0x2001, 0, 0, 0, 0, 0, 0, 0), 23)
        && !in_range(Ipv6Addr::new(0x2001, 0x0db8, 0, 0, 0, 0, 0, 0), 32)
        && !in_range(Ipv6Addr::new(0x2002, 0, 0, 0, 0, 0, 0, 0), 16)
}

#[cfg(test)]
mod tests {
    use std::net::IpAddr;

    use std::net::SocketAddr;

    use reqwest::Url;

    use super::{is_public_ip, resolved_addresses_are_public};

    #[test]
    fn only_public_routable_ip_literals_are_accepted() {
        for address in [
            "127.0.0.1",
            "10.1.2.3",
            "172.20.1.1",
            "192.168.1.1",
            "169.254.10.20",
            "100.64.0.1",
            "192.0.2.10",
            "198.18.0.1",
            "224.0.0.1",
            "::1",
            "fc00::1",
            "fe80::1",
            "2001:db8::1",
            "2002::1",
            "::ffff:127.0.0.1",
        ] {
            assert!(
                !is_public_ip(address.parse::<IpAddr>().unwrap()),
                "{address}"
            );
        }

        for address in ["8.8.8.8", "1.1.1.1", "2606:4700:4700::1111"] {
            assert!(
                is_public_ip(address.parse::<IpAddr>().unwrap()),
                "{address}"
            );
        }
    }

    #[test]
    fn dns_results_must_be_nonempty_and_entirely_public() {
        let public = "8.8.8.8:443".parse::<SocketAddr>().unwrap();
        let private = "127.0.0.1:443".parse::<SocketAddr>().unwrap();

        assert!(!resolved_addresses_are_public(&[]));
        assert!(resolved_addresses_are_public(&[public]));
        assert!(!resolved_addresses_are_public(&[public, private]));
    }

    #[tokio::test]
    async fn model_channel_urls_cannot_embed_credentials_or_redirect_targets() {
        for value in [
            "http://example.com/v1/models",
            "https://user:pass@example.com/v1/models",
            "https://example.com/v1/models?target=127.0.0.1",
            "https://example.com/v1/models#fragment",
        ] {
            let url = Url::parse(value).unwrap();
            assert!(
                super::client_for_public_https(&url, std::time::Duration::from_secs(1))
                    .await
                    .is_err(),
                "{value}"
            );
        }
    }
}

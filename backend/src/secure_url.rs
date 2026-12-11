//! 安全连接第三方 API：仅允许 HTTPS 公网地址，并把 DNS 结果固定到本次连接。
use std::env;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use reqwest::{Client, Url};

use crate::service::ServiceError;

/// 解析并校验主机地址，拒绝内网、回环、链路本地、保留和文档示例地址。
pub async fn client_for_public_https(url: &Url, timeout: Duration) -> Result<Client, ServiceError> {
    // URL 形式合格后仍要检查解析地址，禁止重定向和代理绕过公网限制。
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
        let resolved = resolve_addresses(host, port, timeout).await?;
        if !resolved_addresses_are_public(&resolved) {
            return Err(ServiceError::invalid("模型渠道不能解析到非公网地址"));
        }
        builder = builder.resolve_to_addrs(host, &resolved);
    }

    builder
        .build()
        .map_err(|_| ServiceError::internal("无法初始化安全的模型渠道连接"))
}

/// 代理的 fake-IP 不能作为公网目标。显式选择公共 HTTPS DNS 时，仍逐个校验真实 IP，
/// 再由调用者固定地址并校验原域名的 TLS 证书；不改系统 DNS，也不放行虚拟网段。
async fn resolve_addresses(
    host: &str,
    port: u16,
    timeout: Duration,
) -> Result<Vec<SocketAddr>, ServiceError> {
    let configured = env::var("PLATFORM_DNS_RESOLVER").unwrap_or_else(|_| "system".to_owned());
    match resolver_config(&configured)? {
        DnsResolver::System => Ok(tokio::net::lookup_host((host, port))
            .await
            .map_err(|_| ServiceError::invalid("渠道主机名无法解析"))?
            .collect()),
        DnsResolver::Https {
            hostname,
            endpoint,
            bootstrap,
        } => {
            // 只访问明确选定的解析器；失败不静默换服务，也不把上游域名硬编码到 IP。
            let resolver = Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .resolve_to_addrs(hostname, &bootstrap)
                .timeout(timeout)
                .build()
                .map_err(|_| ServiceError::internal("无法创建 HTTPS DNS 客户端"))?;
            let mut addresses = Vec::new();
            for record_type in ["A", "AAAA"] {
                let response = resolver
                    .get(endpoint)
                    .header(reqwest::header::ACCEPT, "application/dns-json")
                    .query(&[("name", host), ("type", record_type)])
                    .send()
                    .await
                    .map_err(|_| ServiceError::unavailable("HTTPS DNS 查询失败"))?;
                if !response.status().is_success() {
                    return Err(ServiceError::unavailable("HTTPS DNS 未返回成功"));
                }
                // 只接收有限的 DNS JSON，避免解析服务异常回包占用不受限内存。
                let mut response = response;
                let mut body = Vec::new();
                while let Some(chunk) = response
                    .chunk()
                    .await
                    .map_err(|_| ServiceError::unavailable("HTTPS DNS 响应中断"))?
                {
                    if body.len().saturating_add(chunk.len()) > 65536 {
                        return Err(ServiceError::invalid("HTTPS DNS 响应过大"));
                    }
                    body.extend_from_slice(&chunk);
                }
                addresses.extend(decode_dns_addresses(&body, port)?);
            }
            addresses.sort_unstable();
            addresses.dedup();
            Ok(addresses)
        }
    }
}

/// 配置错误必须明确拒绝，不能悄悄退回本机 fake-IP 解析。固定的是解析器引导地址，
/// 业务目标仍经 HTTPS DNS 动态查询，解析器与目标都验证各自域名的 TLS 证书。
#[derive(Debug)]
enum DnsResolver {
    System,
    Https {
        hostname: &'static str,
        endpoint: &'static str,
        bootstrap: [SocketAddr; 2],
    },
}

fn resolver_config(value: &str) -> Result<DnsResolver, ServiceError> {
    let (hostname, endpoint, addresses) = match value {
        "" | "system" => return Ok(DnsResolver::System),
        "alidns" => (
            "dns.alidns.com",
            "https://dns.alidns.com/resolve",
            [[223, 5, 5, 5], [223, 6, 6, 6]],
        ),
        "google" => (
            "dns.google",
            "https://dns.google/resolve",
            [[8, 8, 8, 8], [8, 8, 4, 4]],
        ),
        _ => {
            return Err(ServiceError::invalid(
                "PLATFORM_DNS_RESOLVER 只允许 system、alidns 或 google",
            ));
        }
    };
    Ok(DnsResolver::Https {
        hostname,
        endpoint,
        bootstrap: addresses.map(|ip| SocketAddr::from((ip, 443))),
    })
}

/// CNAME 留给解析服务展开；任何 A/AAAA 中的非公网地址都会拒绝整次解析。
fn decode_dns_addresses(body: &[u8], port: u16) -> Result<Vec<SocketAddr>, ServiceError> {
    let data: serde_json::Value = serde_json::from_slice(body)
        .map_err(|_| ServiceError::invalid("HTTPS DNS 响应格式无效"))?;
    if data.get("Status").and_then(serde_json::Value::as_u64) != Some(0) {
        return Err(ServiceError::invalid("HTTPS DNS 未成功解析主机"));
    }
    let mut addresses = Vec::new();
    if let Some(answers) = data.get("Answer") {
        for answer in answers
            .as_array()
            .ok_or_else(|| ServiceError::invalid("HTTPS DNS 应答格式无效"))?
        {
            let kind = answer.get("type").and_then(serde_json::Value::as_u64);
            if kind != Some(1) && kind != Some(28) {
                continue;
            }
            let ip: IpAddr = answer
                .get("data")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| ServiceError::invalid("HTTPS DNS 缺少地址"))?
                .parse()
                .map_err(|_| ServiceError::invalid("HTTPS DNS 返回无效 IP"))?;
            if !is_public_ip(ip) || (ip.is_ipv4() != (kind == Some(1))) {
                return Err(ServiceError::invalid(
                    "HTTPS DNS 返回非公网或类型不匹配地址",
                ));
            }
            addresses.push(SocketAddr::new(ip, port));
        }
    }
    Ok(addresses)
}

/// DNS 结果中只要混入一个非公网地址就拒绝整个渠道，避免不同连接尝试落到内网。
fn resolved_addresses_are_public(addresses: &[SocketAddr]) -> bool {
    // 必须非空且全部公网，不能只挑一个安全地址而把混入的内网地址留给连接回退。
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
    // 先还原 IPv4 映射形式再判地址范围，避免私网地址换成 IPv6 表示后被放行。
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
    use serde_json::json;

    use super::{is_public_ip, resolved_addresses_are_public};

    #[test]
    fn https_dns_selection_is_explicit_and_keeps_tls_host_and_bootstrap_together() {
        use super::{DnsResolver, resolver_config};
        use std::matches;

        for name in ["", "system"] {
            assert!(matches!(
                resolver_config(name).unwrap(),
                DnsResolver::System
            ));
        }
        for (name, host, first_ip) in [
            ("alidns", "dns.alidns.com", "223.5.5.5"),
            ("google", "dns.google", "8.8.8.8"),
        ] {
            let DnsResolver::Https {
                hostname,
                endpoint,
                bootstrap,
            } = resolver_config(name).unwrap()
            else {
                panic!("明确 HTTPS DNS 选择不能退回系统解析");
            };
            let url = Url::parse(endpoint).unwrap();
            assert_eq!(url.scheme(), "https");
            assert_eq!(url.host_str(), Some(host));
            assert_eq!(hostname, host);
            assert_eq!(bootstrap[0].ip(), first_ip.parse::<IpAddr>().unwrap());
            assert!(bootstrap.iter().all(|address| address.port() == 443));
            assert!(resolved_addresses_are_public(&bootstrap));
        }
        for name in [
            "automatic",
            "Google",
            "https://dns.google/resolve",
            "google ",
        ] {
            assert_eq!(resolver_config(name).unwrap_err().code, "invalid_argument");
        }
    }

    #[test]
    fn https_dns_answers_reject_private_mixed_or_malformed_records() {
        let valid = json!({"Status":0,"Answer":[{"type":5,"data":"alias.example"},{"type":1,"data":"8.8.8.8"},{"type":28,"data":"2606:4700:4700::1111"}]});
        assert_eq!(
            super::decode_dns_addresses(&serde_json::to_vec(&valid).unwrap(), 443)
                .unwrap()
                .len(),
            2
        );
        for invalid in [
            json!({"Status":3}),
            json!({"Status":0,"Answer":{}}),
            json!({"Status":0,"Answer":[{"type":1,"data":"8.8.8.8"},{"type":1,"data":"198.18.0.193"}]}),
            json!({"Status":0,"Answer":[{"type":1,"data":"::1"}]}),
            json!({"Status":0,"Answer":[{"type":28,"data":"8.8.8.8"}]}),
            json!({"Status":0,"Answer":[{"type":1,"data":"invalid"}]}),
        ] {
            assert!(
                super::decode_dns_addresses(&serde_json::to_vec(&invalid).unwrap(), 443).is_err()
            );
        }
        assert!(super::decode_dns_addresses(b"invalid json", 443).is_err());
    }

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

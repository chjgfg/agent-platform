use std::{env, net::SocketAddr};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub bind_address: SocketAddr,
    pub environment: String,
}

impl Config {
    pub fn from_env() -> Result<Self, &'static str> {
        // 默认只监听本机回环地址，防止开发服务在未配置防护时暴露到局域网。
        let bind_address =
            env::var("PLATFORM_BIND").unwrap_or_else(|_| "127.0.0.1:8080".to_owned());
        let environment = env::var("PLATFORM_ENV").unwrap_or_else(|_| "development".to_owned());

        Self::from_values(&bind_address, &environment)
    }

    fn from_values(bind_address: &str, environment: &str) -> Result<Self, &'static str> {
        // 地址解析失败时停止启动，避免程序误用默认地址而造成排查困难。
        let bind_address = bind_address
            .parse::<SocketAddr>()
            .map_err(|_| "PLATFORM_BIND 必须是有效的 IP:端口地址")?;

        Ok(Self {
            bind_address,
            environment: environment.to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::Config;

    #[test]
    fn accepts_a_valid_bind_address() {
        let config = Config::from_values("127.0.0.1:9090", "test").expect("有效地址应该能生成配置");

        assert_eq!(config.bind_address.to_string(), "127.0.0.1:9090");
        assert_eq!(config.environment, "test");
    }

    #[test]
    fn rejects_an_invalid_bind_address() {
        let result = Config::from_values("not-an-address", "test");

        assert!(result.is_err(), "错误地址必须阻止服务启动");
    }
}

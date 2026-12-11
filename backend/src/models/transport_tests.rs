//! 只调用正文读取边界；本地监听器不属于生产发送入口，不绕过 HTTPS、公网或预算门。
use super::read_response;
use std::{format, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

#[tokio::test]
async fn real_http_body_handles_limits_invalid_json_and_truncation() {
    // 本机服务注入真实长度边界、非法 JSON 和断流，测试正文读取，不执行生产模型发送。
    for (body, declared, accepted) in [
        ("{}".to_owned(), Some(2), true),
        ("[".to_owned(), None, false),
        ("{}".to_owned(), Some(20), false),
        (" ".repeat(2 * 1024 * 1024 - 2) + "{}", None, true),
        (" ".repeat(2 * 1024 * 1024) + "{}", None, false),
        ("{}".to_owned(), Some(2 * 1024 * 1024 + 1), false),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0; 4096];
            assert!(socket.read(&mut request).await.unwrap() > 0);
            let length = declared.map_or(String::new(), |n| format!("Content-Length: {n}\r\n"));
            let header = format!("HTTP/1.1 200 OK\r\nConnection: close\r\n{length}\r\n");
            socket.write_all(header.as_bytes()).await.unwrap();
            // 超限读端可提前断开；服务端写失败属于预期，不靠完整发完才判断上限。
            let _ = socket.write_all(body.as_bytes()).await;
        });
        let response = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap()
            .get(format!("http://{address}"))
            .send()
            .await
            .unwrap();
        assert_eq!(read_response(response).await.is_ok(), accepted);
        server.await.unwrap();
    }
}

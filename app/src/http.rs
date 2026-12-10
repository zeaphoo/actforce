//! 最小 loopback HTTP 客户端。
//!
//! 桌面壳只读自己子进程的一个 JSON 端点（是否有会话在跑），为这点需求引入
//! 完整 HTTP 客户端不划算；这里用一次性的 TCP 连接加 500ms 超时。任何失败都
//! 返回 `None`：调用方按“服务不可达”处理。

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_millis(500);

/// `GET 127.0.0.1:<port><path>`，返回响应体；连接/读写/非 2xx 都返回 `None`。
pub fn get_body(port: u16, path: &str) -> Option<String> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, TIMEOUT).ok()?;
    stream.set_read_timeout(Some(TIMEOUT)).ok()?;
    stream.set_write_timeout(Some(TIMEOUT)).ok()?;
    let _ = stream.set_nodelay(true);
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
    )
    .ok()?;
    let mut response = String::new();
    stream.read_to_string(&mut response).ok()?;
    let (head, body) = response.split_once("\r\n\r\n")?;
    if !head.lines().next()?.contains(" 200 ") {
        return None;
    }
    Some(body.trim().to_string())
}

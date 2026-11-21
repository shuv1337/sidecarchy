//! TCP dial with `TCP_NODELAY` and a 5 s timeout (PROTOCOL.md §1, §8.2).

use std::net::SocketAddr;
use std::time::Duration;

use thiserror::Error;
use tokio::net::TcpStream;

pub const DEFAULT_PORT: u16 = 9000;
pub const DIAL_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Error)]
pub enum DialError {
    #[error("dial timed out after {0:?}")]
    Timeout(Duration),
    #[error("connection refused")]
    Refused,
    #[error("no addresses for host")]
    NoAddress,
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl DialError {
    pub fn is_refused(&self) -> bool {
        match self {
            Self::Refused => true,
            Self::Io(e) => e.kind() == std::io::ErrorKind::ConnectionRefused,
            _ => false,
        }
    }

    fn from_io(e: std::io::Error) -> Self {
        if e.kind() == std::io::ErrorKind::ConnectionRefused {
            Self::Refused
        } else {
            Self::Io(e)
        }
    }
}

/// Dial `addr` with `TCP_NODELAY` and the default 5 s timeout.
pub async fn dial(addr: SocketAddr) -> Result<TcpStream, DialError> {
    dial_timeout(addr, DIAL_TIMEOUT).await
}

pub async fn dial_timeout(addr: SocketAddr, timeout: Duration) -> Result<TcpStream, DialError> {
    let stream = match tokio::time::timeout(timeout, TcpStream::connect(addr)).await {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => return Err(DialError::from_io(e)),
        Err(_) => return Err(DialError::Timeout(timeout)),
    };
    stream.set_nodelay(true).map_err(DialError::from_io)?;
    Ok(stream)
}

/// Resolve `host` and try each address with `timeout` per attempt.
pub async fn dial_host(host: &str, port: u16, timeout: Duration) -> Result<TcpStream, DialError> {
    let mut addrs = tokio::net::lookup_host((host, port))
        .await
        .map_err(DialError::from_io)?
        .collect::<Vec<_>>();
    if addrs.is_empty() {
        return Err(DialError::NoAddress);
    }
    // Prefer IPv4: iOS advertisements often include an unscoped link-local v6.
    addrs.sort_by_key(|a| a.is_ipv6());
    let mut last = DialError::NoAddress;
    for addr in addrs {
        match dial_timeout(addr, timeout).await {
            Ok(s) => return Ok(s),
            Err(e) => last = e,
        }
    }
    Err(last)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn dials_loopback_with_nodelay() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let accept = tokio::spawn(async move {
            let (s, _) = listener.accept().await.unwrap();
            s
        });
        let client = dial_timeout(addr, Duration::from_secs(1)).await.unwrap();
        assert!(client.nodelay().unwrap());
        accept.await.unwrap();
    }

    #[tokio::test]
    async fn timeout_on_blackhole() {
        // RFC 5737 TEST-NET-1; should not be routed. Keep the wait short.
        let addr: SocketAddr = "192.0.2.1:9".parse().unwrap();
        let err = dial_timeout(addr, Duration::from_millis(50))
            .await
            .unwrap_err();
        assert!(matches!(err, DialError::Timeout(_)));
    }

    #[tokio::test]
    async fn refused_is_distinguished() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let err = dial_timeout(addr, Duration::from_secs(1))
            .await
            .unwrap_err();
        assert!(err.is_refused(), "{err:?}");
    }
}

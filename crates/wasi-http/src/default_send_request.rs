use crate::{Error, RequestOptions};
use bytes::Bytes;
use core::future::poll_fn;
use core::pin::{Pin, pin};
use core::task::{Poll, ready};
use http::uri::Scheme;
use http::{Request, Response};
use http_body::Body;
use std::sync::{Arc, Weak};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use wasmtime_wasi::runtime::AbortOnDropJoinHandle;

trait TokioStream: AsyncRead + AsyncWrite + Send + Sync + Unpin + 'static {
    fn boxed(self) -> Box<dyn TokioStream>
    where
        Self: Sized,
    {
        Box::new(self)
    }
}
impl<T> TokioStream for T where T: AsyncRead + AsyncWrite + Send + Sync + Unpin + 'static {}

/// The default implementation of how an outgoing request is sent.
///
/// This implementation is used by the `wasi:http/handler` interface
/// default implementation.
///
/// The returned [Future] can be used to communicate
/// a request processing error, if any, to the constructor of the request.
/// For example, if the request was constructed via `wasi:http/types.request#new`,
/// a result resolved from it will be forwarded to the guest on the future handle returned.
/// It resolves once the request, including its body and trailers, has been
/// handed to the connection, which keeps being driven for as long as the
/// response body is alive.
///
/// This function performs no `Content-Length` validation.
pub async fn default_send_request(
    mut req: Request<impl Body<Data = Bytes, Error = Error> + Send + 'static>,
    options: Option<RequestOptions>,
) -> Result<
    (
        Response<impl Body<Data = Bytes, Error = Error>>,
        impl Future<Output = Result<(), Error>> + Send,
    ),
    Error,
> {
    let uri = req.uri();
    let authority = uri.authority().ok_or(Error::HttpRequestUriInvalid)?;
    let use_tls = uri.scheme() == Some(&Scheme::HTTPS);
    let authority = if authority.port().is_some() {
        authority.to_string()
    } else {
        let port = if use_tls { 443 } else { 80 };
        format!("{authority}:{port}")
    };

    let connect_timeout = options
        .and_then(|r| r.connect_timeout)
        .unwrap_or(Duration::from_secs(600));

    let first_byte_timeout = options
        .and_then(|r| r.first_byte_timeout)
        .unwrap_or(Duration::from_secs(600));

    let between_bytes_timeout = options
        .and_then(|r| r.between_bytes_timeout)
        .unwrap_or(Duration::from_secs(600));

    // `connect_timeout` covers everything up to a usable connection: the TCP
    // connect, the TLS handshake, and the HTTP handshake.
    let connect = async {
        let stream = TcpStream::connect(&authority)
            .await
            .map_err(Error::Connect)?;
        let stream = if use_tls {
            // derived from https://github.com/rustls/rustls/blob/main/examples/src/bin/simpleclient.rs
            let root_cert_store = rustls::RootCertStore {
                roots: webpki_roots::TLS_SERVER_ROOTS.into(),
            };
            let config = rustls::ClientConfig::builder()
                .with_root_certificates(root_cert_store)
                .with_no_client_auth();
            let connector = tokio_rustls::TlsConnector::from(std::sync::Arc::new(config));
            let domain = tls_server_name(&authority)?;
            let stream = connector
                .connect(domain, stream)
                .await
                .map_err(Error::Tls)?;
            stream.boxed()
        } else {
            stream.boxed()
        };
        // TODO: we should plumb the builder through the http context, and use it here
        hyper::client::conn::http1::Builder::new()
            .handshake(crate::io::TokioIo::new(stream))
            .await
            .map_err(Error::from)
    };
    let (mut sender, conn) = tokio::time::timeout(connect_timeout, connect)
        .await
        .map_err(|_| Error::ConnectionTimeout)??;

    // at this point, the request contains the scheme and the authority, but
    // the http packet should only include those if addressing a proxy, so
    // remove them here, since SendRequest::send_request does not do it for us
    *req.uri_mut() = http::Uri::builder()
        .path_and_query(
            req.uri()
                .path_and_query()
                .map(|p| p.as_str())
                .unwrap_or("/"),
        )
        .build()
        .expect("comes from valid request");

    let (parts, body) = req.into_parts();
    let (body, request_body) = TrackedBody::new(body);
    let req = Request::from_parts(parts, body);
    let conn = async move {
        conn.await.map_err(|err| {
            if err.is_timeout() {
                Error::HttpResponseTimeout
            } else {
                err.into()
            }
        })
    };
    let (request_result_tx, request_result_rx) = oneshot::channel();
    let conn = Arc::new(wasmtime_wasi::runtime::spawn(drive_connection(
        conn,
        request_body,
        request_result_tx,
    )));

    let response_conn = Arc::clone(&conn);
    let send = async move {
        use core::task::Context;

        /// Wrapper around [hyper::body::Incoming] used to
        /// account for request option timeout configuration
        struct IncomingResponseBody {
            incoming: hyper::body::Incoming,
            timeout: tokio::time::Interval,
            _conn: Arc<AbortOnDropJoinHandle<()>>,
        }
        impl http_body::Body for IncomingResponseBody {
            type Data = <hyper::body::Incoming as http_body::Body>::Data;
            type Error = Error;

            fn poll_frame(
                mut self: Pin<&mut Self>,
                cx: &mut Context<'_>,
            ) -> Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
                match Pin::new(&mut self.as_mut().incoming).poll_frame(cx) {
                    Poll::Ready(None) => Poll::Ready(None),
                    Poll::Ready(Some(Err(err))) => {
                        let err = if err.is_timeout() {
                            Error::HttpResponseTimeout
                        } else {
                            Error::from(err)
                        };
                        Poll::Ready(Some(Err(err)))
                    }
                    Poll::Ready(Some(Ok(frame))) => {
                        self.timeout.reset();
                        Poll::Ready(Some(Ok(frame)))
                    }
                    Poll::Pending => {
                        ready!(self.timeout.poll_tick(cx));
                        Poll::Ready(Some(Err(Error::ConnectionReadTimeout)))
                    }
                }
            }
            fn is_end_stream(&self) -> bool {
                self.incoming.is_end_stream()
            }
            fn size_hint(&self) -> http_body::SizeHint {
                self.incoming.size_hint()
            }
        }

        let res = tokio::time::timeout(first_byte_timeout, sender.send_request(req))
            .await
            .map_err(|_| Error::ConnectionReadTimeout)?
            .map_err(Error::from)?;
        // Tokio panics on an `interval` with a zero duration, so clamp it to a
        // 1ns timeout which is sort of effectively zero anyway.
        let between_bytes_timeout = if between_bytes_timeout == Duration::ZERO {
            Duration::new(0, 1)
        } else {
            between_bytes_timeout
        };
        let mut timeout = tokio::time::interval(between_bytes_timeout);
        timeout.reset();
        Ok::<_, Error>(res.map(|incoming| IncomingResponseBody {
            incoming,
            timeout,
            _conn: response_conn,
        }))
    };
    let res = send.await?;
    Ok((res, async move {
        // The guest may drop the response while its request body is still
        // being uploaded.
        let _conn = conn;
        request_result_rx
            .await
            .unwrap_or(Err(Error::ConnectionTerminated))
    }))
}

pin_project_lite::pin_project! {
    /// Request body whose [`Weak`] handle expires once it is dropped.
    ///
    /// `BodyExt::map_frame` can't be used for this as it doesn't forward
    /// `size_hint`, so hyper would send known-length bodies chunked.
    struct TrackedBody<B> {
        #[pin]
        body: B,
        _alive: Arc<()>,
    }
}

impl<B> TrackedBody<B> {
    fn new(body: B) -> (Self, Weak<()>) {
        let alive = Arc::new(());
        let weak = Arc::downgrade(&alive);
        (
            Self {
                body,
                _alive: alive,
            },
            weak,
        )
    }
}

impl<B: Body> Body for TrackedBody<B> {
    type Data = B::Data;
    type Error = B::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut core::task::Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
        self.project().body.poll_frame(cx)
    }
    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }
    fn size_hint(&self) -> http_body::SizeHint {
        self.body.size_hint()
    }
}

/// Drives `conn` to completion, reporting the result of sending the request
/// on `request_result_tx` as soon as it is known.
async fn drive_connection(
    conn: impl Future<Output = Result<(), Error>>,
    request_body: Weak<()>,
    request_result_tx: oneshot::Sender<Result<(), Error>>,
) {
    let mut conn = pin!(conn);
    let mut request_result_tx = Some(request_result_tx);
    let res = poll_fn(|cx| {
        let res = conn.as_mut().poll(cx);
        // hyper drops the request body from within `poll`, once it has taken
        // its last frame or decided not to send it at all (e.g. a `GET` of
        // unknown length), and body errors make `poll` return `Ready`.
        if res.is_pending() && request_body.strong_count() == 0 {
            if let Some(tx) = request_result_tx.take() {
                _ = tx.send(Ok(()));
            }
        }
        res
    })
    .await;
    if let Some(tx) = request_result_tx {
        _ = tx.send(res);
    }
}

/// Resolve the rustls [`ServerName`] used for TLS certificate verification from
/// an outbound request `authority`.
///
/// `authority` is in `host:port` form, where an IPv6 `host` is wrapped in
/// brackets (for example `[::1]:443`). An IP literal is recognized by parsing
/// the whole authority as a [`SocketAddr`]; this handles the bracketed IPv6
/// form, which splitting on the first `:` would truncate. Anything else is
/// treated as a host name, with the port stripped off before it is handed to
/// rustls.
///
/// [`ServerName`]: rustls::pki_types::ServerName
/// [`SocketAddr`]: std::net::SocketAddr
pub(crate) fn tls_server_name(
    authority: &str,
) -> Result<rustls::pki_types::ServerName<'static>, rustls::pki_types::InvalidDnsNameError> {
    use rustls::pki_types::ServerName;

    if let Ok(addr) = authority.parse::<std::net::SocketAddr>() {
        return Ok(ServerName::from(addr.ip()));
    }
    let host = match authority.split_once(':') {
        Some((host, _port)) => host,
        None => authority,
    };
    Ok(ServerName::try_from(host)?.to_owned())
}

#[cfg(test)]
mod tls_server_name_tests {
    use super::tls_server_name;
    use rustls::pki_types::ServerName;

    #[test]
    fn resolves_server_name_from_authority() {
        // Host names keep their host and drop the port.
        assert_eq!(
            tls_server_name("example.com:443").unwrap(),
            ServerName::try_from("example.com").unwrap()
        );
        assert_eq!(
            tls_server_name("example.com").unwrap(),
            ServerName::try_from("example.com").unwrap()
        );

        // IP literals resolve to an `IpAddress` server name. The bracketed IPv6
        // form must not be truncated at the first `:`.
        assert_eq!(
            tls_server_name("127.0.0.1:80").unwrap(),
            ServerName::from(std::net::Ipv4Addr::LOCALHOST)
        );
        assert_eq!(
            tls_server_name("[::1]:443").unwrap(),
            ServerName::from(std::net::Ipv6Addr::LOCALHOST)
        );
        assert_eq!(
            tls_server_name("[2001:db8::1]:8443").unwrap(),
            ServerName::from("2001:db8::1".parse::<std::net::Ipv6Addr>().unwrap())
        );
    }
}

#[cfg(test)]
mod tracked_body_tests {
    use super::TrackedBody;
    use bytes::Bytes;
    use http_body::Body;
    use http_body_util::Full;

    #[test]
    fn preserves_framing_hints() {
        let (body, request_body) = TrackedBody::new(Full::new(Bytes::from_static(b"hello")));
        assert_eq!(body.size_hint().exact(), Some(5));
        assert!(!body.is_end_stream());
        assert_eq!(request_body.strong_count(), 1);
        drop(body);
        assert_eq!(request_body.strong_count(), 0);
    }
}

#[cfg(test)]
mod drive_connection_tests {
    use super::{TrackedBody, drive_connection};
    use crate::Error;
    use bytes::Bytes;
    use core::future::{Future, pending, poll_fn};
    use core::pin::pin;
    use core::task::{Context, Poll, Waker};
    use http_body_util::Full;
    use std::sync::Weak;
    use tokio::sync::oneshot;

    fn tracked_body() -> (TrackedBody<Full<Bytes>>, Weak<()>) {
        TrackedBody::new(Full::new(Bytes::from_static(b"hello")))
    }

    /// Polls `drive_connection` once and returns what it reported, if anything.
    fn poll_request_result(
        conn: impl Future<Output = Result<(), Error>>,
        request_body: Weak<()>,
    ) -> Result<Result<(), Error>, oneshot::error::TryRecvError> {
        let (tx, mut rx) = oneshot::channel();
        let driver = pin!(drive_connection(conn, request_body, tx));
        _ = driver.poll(&mut Context::from_waker(Waker::noop()));
        rx.try_recv()
    }

    #[test]
    fn sent_once_body_is_dropped_by_live_connection() {
        let (body, request_body) = tracked_body();
        let mut body = Some(body);
        let conn = poll_fn(move |_| {
            body.take();
            Poll::Pending
        });
        assert!(matches!(
            poll_request_result(conn, request_body),
            Ok(Ok(()))
        ));
    }

    #[test]
    fn pending_while_body_is_held() {
        let (_body, request_body) = tracked_body();
        assert!(matches!(
            poll_request_result(pending(), request_body),
            Err(oneshot::error::TryRecvError::Empty)
        ));
    }

    #[test]
    fn connection_error_wins_over_dropped_body() {
        let (body, request_body) = tracked_body();
        let mut body = Some(body);
        let conn = poll_fn(move |_| {
            body.take();
            Poll::Ready(Err(Error::ConnectionTerminated))
        });
        assert!(matches!(
            poll_request_result(conn, request_body),
            Ok(Err(Error::ConnectionTerminated))
        ));
    }
}

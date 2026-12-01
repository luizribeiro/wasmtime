//! `transmit` resolves once the request is sent, without waiting for the
//! response body, which the server stalls after its first chunk.
use std::time::Duration;

use test_programs::p3::wasi::http::client;
use test_programs::p3::wasi::http::types::{
    ErrorCode, Headers, Method, Request, RequestOptions, Response, Scheme,
};
use test_programs::p3::wit_future;

struct Component;

test_programs::p3::export!(Component);

impl test_programs::p3::exports::wasi::cli::run::Guest for Component {
    async fn run() -> Result<(), ()> {
        let addr = test_programs::p3::wasi::cli::environment::get_environment()
            .into_iter()
            .find_map(|(k, v)| k.eq("HTTP_SERVER").then_some(v))
            .unwrap();

        let options = RequestOptions::new();
        let between_bytes = Duration::from_millis(100).as_nanos() as u64;
        options
            .set_between_bytes_timeout(Some(between_bytes))
            .unwrap();

        let (_, trailers) = wit_future::new(|| Ok(None));
        let (request, transmit) = Request::new(Headers::new(), None, trailers, Some(options));
        request.set_method(&Method::Get).unwrap();
        request.set_scheme(Some(&Scheme::Http)).unwrap();
        request.set_authority(Some(&addr)).unwrap();
        request.set_path_with_query(Some("/")).unwrap();

        let response = client::send(request).await.unwrap();
        transmit.await.unwrap();

        // The connection must still be driven after `transmit` resolves.
        let (_, result_rx) = wit_future::new(|| Ok(()));
        let (body_rx, trailers_rx) = Response::consume_body(response, result_rx);
        assert_eq!(body_rx.collect().await, b"first");
        let err = trailers_rx.await.unwrap_err();
        assert!(
            matches!(err, ErrorCode::ConnectionReadTimeout),
            "expected a connection read timeout: {err:?}"
        );
        Ok(())
    }
}

fn main() {}

//! The server responds before it has the whole request body, so the upload
//! can still fail after the response arrives, and `transmit` must report it.
use futures::join;
use test_programs::p3::wasi::http::client;
use test_programs::p3::wasi::http::types::{ErrorCode, Headers, Method, Request, Scheme};
use test_programs::p3::{wit_future, wit_stream};

struct Component;

test_programs::p3::export!(Component);

const UPLOAD_ERROR: &str = "upload aborted after the response";

impl test_programs::p3::exports::wasi::cli::run::Guest for Component {
    async fn run() -> Result<(), ()> {
        let addr = test_programs::p3::wasi::cli::environment::get_environment()
            .into_iter()
            .find_map(|(k, v)| k.eq("HTTP_SERVER").then_some(v))
            .unwrap();

        let (mut contents_tx, contents_rx) = wit_stream::new();
        let (trailers_tx, trailers_rx) = wit_future::new(|| Ok(None));
        let (request, transmit) =
            Request::new(Headers::new(), Some(contents_rx), trailers_rx, None);
        request.set_method(&Method::Post).unwrap();
        request.set_scheme(Some(&Scheme::Http)).unwrap();
        request.set_authority(Some(&addr)).unwrap();
        request.set_path_with_query(Some("/")).unwrap();

        let (response, remaining) = join!(
            client::send(request),
            contents_tx.write_all(b"partial upload".to_vec()),
        );
        assert!(remaining.is_empty());
        let response = response.unwrap();
        assert_eq!(response.get_status_code(), 200);

        drop(contents_tx);
        trailers_tx
            .write(Err(ErrorCode::InternalError(Some(
                UPLOAD_ERROR.to_string(),
            ))))
            .await
            .unwrap();
        let err = transmit
            .await
            .expect_err("the upload failed after the response arrived");
        assert!(
            matches!(&err, ErrorCode::InternalError(Some(msg)) if msg == UPLOAD_ERROR),
            "unexpected error: {err:?}"
        );
        // The response keeps the connection alive until `transmit` resolves.
        drop(response);
        Ok(())
    }
}

fn main() {}

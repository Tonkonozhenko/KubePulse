//! Retries requests the API server is too busy for, except evictions.
//!
//! The server refuses an eviction that a disruption budget forbids with the
//! same status it uses for being busy, and a drain has to show that refusal.

use http::{Request, Response};
use kube::{
    Client, Config,
    client::{Body, ClientBuilder, retry::RetryPolicy},
};
use tower::{
    BoxError,
    buffer::BufferLayer,
    retry::{Policy, RetryLayer},
};

const BUFFERED_REQUESTS: usize = 1024;

#[derive(Clone)]
struct ExceptEvictions(RetryPolicy);

impl<B> Policy<Request<Body>, Response<B>, BoxError> for ExceptEvictions {
    type Future = tokio::time::Sleep;

    fn retry(
        &mut self,
        request: &mut Request<Body>,
        result: &mut Result<Response<B>, BoxError>,
    ) -> Option<Self::Future> {
        if request.uri().path().ends_with("/eviction") {
            return None;
        }
        self.0.retry(request, result)
    }

    fn clone_request(&mut self, request: &Request<Body>) -> Option<Request<Body>> {
        Policy::<_, Response<B>, _>::clone_request(&mut self.0, request)
    }
}

pub(crate) fn client(mut config: Config) -> kube::Result<Client> {
    config.default_retry = false;
    Ok(ClientBuilder::try_from(config)?
        // Retrying needs a service it can clone.
        .with_layer(&BufferLayer::new(BUFFERED_REQUESTS))
        .with_layer(&RetryLayer::new(ExceptEvictions(
            RetryPolicy::server_retry(),
        )))
        .build())
}

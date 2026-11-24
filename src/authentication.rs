//! Apply Basic or Digest credentials to a request.
//!
//! Request assembly and Digest retries live in `dispatch`.

use crate::{Auth, Client, Error};
use digest_auth::{AuthContext, HttpMethod};
use http::Method;
use reqwest::RequestBuilder;
use std::borrow::Cow;
use url::Url;

impl Client {
    /// Apply the current auth method to the request.
    ///
    /// Digest authentication is added only when a challenge is already cached.
    /// A 401 from a digest server is retried by `dispatch`, not by this method.
    pub(crate) async fn apply_authentication(
        &self,
        mut builder: RequestBuilder,
        method: &Method,
        url: &Url,
        body: Option<&[u8]>,
    ) -> Result<RequestBuilder, Error> {
        match &self.auth {
            Auth::Anonymous => {}
            Auth::Basic(username, password) => {
                builder = builder.basic_auth(username, Some(password));
            }
            Auth::Digest(username, password) => {
                let mut digest_state_lock = self.digest_auth.lock().await;
                if let Some(state) = digest_state_lock.as_mut() {
                    let mut context = AuthContext::new_with_method(
                        username.clone(),
                        password.clone(),
                        url.path().to_owned(),
                        Option::<Vec<u8>>::None,
                        HttpMethod::from(method.to_string()),
                    );
                    if let Some(body) = body {
                        context.body = Some(Cow::Borrowed(body));
                    }
                    let response = state.respond(&context)?;
                    builder = builder.header("Authorization", response.to_header_string());
                }
            }
        };
        Ok(builder)
    }

    /// Update the authentication context from a `WWW-Authenticate` value.
    #[cfg(test)]
    async fn update_auth_context(&self, auth_header: &str) -> Result<(), Error> {
        let auth_context = digest_auth::parse(auth_header)?;
        let mut session_auth = self.digest_auth.lock().await;
        *session_auth = Some(auth_context);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::{Auth, Client, ClientBuilder, Depth};
    use std::time::Duration;
    use wiremock::matchers::{basic_auth, header_exists, header_regex, method};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const DIGEST_HEADER: &str = "Digest realm=\"example.com\", qop=\"auth\", nonce=\"dcd98b7102dd2f0e8b11d0f600bfb0c093\", opaque=\"5ccc069c403ebaf9f0171e9517f40e41\"";

    fn setup_digest_client(host: String) -> Client {
        let reqwest_client = reqwest::ClientBuilder::new()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap();
        ClientBuilder::new()
            .set_host(host)
            .set_auth(Auth::Digest("user".to_owned(), "password".to_owned()))
            .set_agent(reqwest_client)
            .build()
            .unwrap()
    }

    #[tokio::test]
    async fn can_update_auth_context_with_valid_header() {
        let client = setup_digest_client("http://example.com".to_owned());
        client.update_auth_context(DIGEST_HEADER).await.unwrap();
        let auth_context = client.digest_auth.lock().await;
        assert!(auth_context.is_some());

        assert_eq!(auth_context.as_ref().unwrap().realm, "example.com");
    }

    #[tokio::test]
    async fn can_updated_existing_auth_context() {
        let client = setup_digest_client("http://example.com".to_owned());
        client.update_auth_context(DIGEST_HEADER).await.unwrap();
        let auth_header_2 = "Digest realm=\"example.com\", qop=\"auth\", nonce=\"notthesame\", opaque=\"5ccc069c403ebaf9f0171e9517f40e41\"";
        client.update_auth_context(auth_header_2).await.unwrap();
        let auth_context = client.digest_auth.lock().await;
        assert!(auth_context.is_some());

        assert_eq!(auth_context.as_ref().unwrap().nonce, "notthesame");
    }

    #[tokio::test]
    async fn returns_error_on_bad_header() {
        let client = setup_digest_client("http://example.com".to_owned());
        let auth_header = "Digest realm=\"example.com\", qop=\"auth\", opaque=\"5ccc069c403ebaf9f0171e9517f40e41\"";
        let result = client.update_auth_context(auth_header).await;
        assert!(result.is_err());
        let auth_context = client.digest_auth.lock().await;
        assert!(auth_context.is_none());
    }

    #[tokio::test]
    async fn adds_digest_header_to_request() {
        let client = setup_digest_client("http://example.com".to_owned());
        let method = http::Method::GET;
        let url = url::Url::parse("http://example.com").unwrap();
        client.update_auth_context(DIGEST_HEADER).await.unwrap();
        let builder = client.agent.request(method.clone(), url.as_str());
        let builder = client
            .apply_authentication(builder, &method, &url, None)
            .await
            .unwrap();
        let request = builder.build().unwrap();
        let headers = request.headers();
        let auth_header = headers.get("Authorization").unwrap().to_str().unwrap();
        assert!(auth_header.starts_with("Digest"));
    }

    #[tokio::test]
    async fn increments_nc_on_requests() {
        let client = setup_digest_client("http://example.com".to_owned());
        client.update_auth_context(DIGEST_HEADER).await.unwrap();
        let method = http::Method::GET;
        let url = url::Url::parse("http://example.com").unwrap();
        let builder = client.agent.request(method.clone(), url.as_str());
        let builder = client
            .apply_authentication(builder, &method, &url, None)
            .await
            .unwrap();
        let request = builder.build().unwrap();
        let headers = request.headers();
        let auth_header = headers.get("Authorization").unwrap().to_str().unwrap();
        assert!(auth_header.contains("nc=00000001"));

        let builder = client.agent.request(method.clone(), url.as_str());
        let builder = client
            .apply_authentication(builder, &method, &url, None)
            .await
            .unwrap();
        let request = builder.build().unwrap();
        let headers = request.headers();
        let auth_header = headers.get("Authorization").unwrap().to_str().unwrap();
        assert!(auth_header.contains("nc=00000002"));
    }

    #[tokio::test]
    async fn will_query_server_for_digest_auth_if_not_initialized() {
        let mock_server = MockServer::start().await;

        Mock::given(method("GET"))
            .and(header_exists("Authorization"))
            .respond_with(wiremock::ResponseTemplate::new(200))
            .expect(1)
            .mount(&mock_server)
            .await;

        Mock::given(method("GET"))
            .respond_with(
                wiremock::ResponseTemplate::new(401)
                    .append_header("WWW-Authenticate", DIGEST_HEADER),
            )
            .expect(1)
            .mount(&mock_server)
            .await;
        let client = setup_digest_client(mock_server.uri());
        let result = client.get_raw("/").await;
        assert!(result.is_ok());
        mock_server.verify().await;
    }

    #[tokio::test]
    async fn digest_initialisation_will_match_the_method_and_url() {
        let mock_server = MockServer::start().await;

        Mock::given(method("PROPFIND"))
            .and(header_exists("Authorization"))
            .respond_with(wiremock::ResponseTemplate::new(200))
            .expect(1)
            .mount(&mock_server)
            .await;

        Mock::given(method("PROPFIND"))
            .respond_with(
                wiremock::ResponseTemplate::new(401)
                    .append_header("WWW-Authenticate", DIGEST_HEADER),
            )
            .expect(1)
            .mount(&mock_server)
            .await;
        let client = setup_digest_client(mock_server.uri());
        let result = client.list_raw("/", Depth::Number(1)).await;
        assert!(result.is_ok());
        mock_server.verify().await;
        let requests = mock_server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 2);
        assert!(!requests[0].body.is_empty());
        assert_eq!(requests[0].body, requests[1].body);
    }

    #[tokio::test]
    async fn digest_put_learns_the_challenge_with_head_then_streams_once() {
        let mock_server = MockServer::start().await;

        Mock::given(method("PUT"))
            .and(header_exists("Authorization"))
            .respond_with(ResponseTemplate::new(201))
            .expect(1)
            .mount(&mock_server)
            .await;

        Mock::given(method("HEAD"))
            .respond_with(
                ResponseTemplate::new(401).append_header("WWW-Authenticate", DIGEST_HEADER),
            )
            .expect(1)
            .mount(&mock_server)
            .await;

        let client = setup_digest_client(mock_server.uri());
        client.put("/file.txt", "hello-body").await.unwrap();
        mock_server.verify().await;

        let requests = mock_server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].method, "HEAD");
        assert!(requests[0].headers.get("authorization").is_none());
        assert!(requests[0].body.is_empty());
        assert_eq!(requests[1].method, "PUT");
        assert!(requests[1].headers.get("authorization").is_some());
        assert_eq!(requests[1].body, b"hello-body");
    }

    #[tokio::test]
    async fn digest_stream_keeps_a_stale_challenge_for_the_next_put() {
        let mock_server = MockServer::start().await;
        let stale = "Digest realm=\"example.com\", qop=\"auth\", nonce=\"newnonce\", stale=true, opaque=\"5ccc069c403ebaf9f0171e9517f40e41\"";

        Mock::given(method("PUT"))
            .and(header_regex("authorization", "newnonce"))
            .respond_with(ResponseTemplate::new(201))
            .expect(1)
            .mount(&mock_server)
            .await;

        Mock::given(method("PUT"))
            .respond_with(ResponseTemplate::new(401).append_header("WWW-Authenticate", stale))
            .expect(1)
            .mount(&mock_server)
            .await;

        let client = setup_digest_client(mock_server.uri());
        client.update_auth_context(DIGEST_HEADER).await.unwrap();
        assert!(client.put("/file.txt", "hello-body").await.is_err());
        client.put("/file.txt", "hello-body").await.unwrap();
        mock_server.verify().await;

        let requests = mock_server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 2);
        let first = requests[0]
            .headers
            .get("authorization")
            .unwrap()
            .to_str()
            .unwrap();
        let second = requests[1]
            .headers
            .get("authorization")
            .unwrap()
            .to_str()
            .unwrap();
        assert!(first.contains("dcd98b7102dd2f0e8b11d0f600bfb0c093"));
        assert!(second.contains("newnonce"));
        assert_eq!(requests[0].body, b"hello-body");
        assert_eq!(requests[1].body, b"hello-body");
    }

    #[tokio::test]
    async fn test_basic_auth() {
        let mock_server = MockServer::start().await;

        Mock::given(basic_auth("user", "password"))
            .respond_with(ResponseTemplate::new(200))
            .expect(1..)
            .mount(&mock_server)
            .await;

        let client = ClientBuilder::new()
            .set_host(mock_server.uri())
            .set_auth(Auth::Basic("user".to_owned(), "password".to_owned()))
            .build()
            .unwrap();
        let response = client.get_raw("/").await.unwrap();
        assert_eq!(response.status().as_u16(), 200);
    }
}

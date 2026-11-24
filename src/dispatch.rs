//! Build and send WebDAV requests. Authentication is applied by `authentication`.

use crate::types::RequestOptions;
use crate::{join_url, Auth, Client, Error};
use bytes::Bytes;
use http::Method;
use reqwest::header::{HeaderMap, HeaderValue, CONTENT_TYPE, IF_MATCH, IF_NONE_MATCH};
use reqwest::{Body, RequestBuilder, Response};
use url::Url;

pub(crate) enum DispatchBody {
    Empty,
    Bytes(Bytes),
    Stream(Body),
}

impl Client {
    pub(crate) async fn dispatch(
        &self,
        method: Method,
        path: &str,
        mut headers: HeaderMap,
        body: DispatchBody,
        options: &RequestOptions,
    ) -> Result<Response, Error> {
        apply_option_headers(&mut headers, options)?;
        let url = join_url(&self.host, path)?;
        match &self.auth {
            Auth::Digest(_, _) => match body {
                DispatchBody::Stream(stream) => {
                    self.send_digest_stream(method, url, headers, stream, options)
                        .await
                }
                DispatchBody::Empty => self.send_digest(method, url, headers, None, options).await,
                DispatchBody::Bytes(bytes) => {
                    self.send_digest(method, url, headers, Some(bytes), options)
                        .await
                }
            },
            _ => self.send_simple(method, url, headers, body, options).await,
        }
    }

    /// Stream a Digest upload once. A missing challenge is fetched with HEAD so the file is not
    /// buffered for a possible retry.
    async fn send_digest_stream(
        &self,
        method: Method,
        url: Url,
        headers: HeaderMap,
        stream: Body,
        options: &RequestOptions,
    ) -> Result<Response, Error> {
        if self.digest_auth.lock().await.is_none() {
            self.probe_digest_challenge(&url, options).await?;
        }
        let mut builder = self.request_builder(&method, &url, &headers, options);
        builder = self
            .apply_authentication(builder, &method, &url, None)
            .await?;
        let response = builder.body(stream).send().await?;
        if response.status().as_u16() == 401 {
            self.store_challenge(&response).await?;
        }
        Ok(response)
    }

    /// HEAD the resource without caller headers to learn the Digest challenge.
    async fn probe_digest_challenge(
        &self,
        url: &Url,
        options: &RequestOptions,
    ) -> Result<(), Error> {
        let mut builder = self.agent.request(Method::HEAD, url.as_str());
        if let Some(timeout) = options.timeout {
            builder = builder.timeout(timeout);
        }
        let response = builder.send().await?;
        if response.status().as_u16() == 401 {
            self.store_challenge(&response).await?;
        }
        Ok(())
    }

    async fn store_challenge(&self, response: &Response) -> Result<(), Error> {
        let Some(value) = response.headers().get("www-authenticate") else {
            return Ok(());
        };
        let header = value.to_str()?.to_owned();
        let parsed = digest_auth::parse(&header)?;
        *self.digest_auth.lock().await = Some(parsed);
        Ok(())
    }

    async fn send_simple(
        &self,
        method: Method,
        url: Url,
        headers: HeaderMap,
        body: DispatchBody,
        options: &RequestOptions,
    ) -> Result<Response, Error> {
        let auth_body = match &body {
            DispatchBody::Bytes(bytes) => Some(bytes.as_ref()),
            DispatchBody::Empty | DispatchBody::Stream(_) => None,
        };
        let mut builder = self.request_builder(&method, &url, &headers, options);
        builder = self
            .apply_authentication(builder, &method, &url, auth_body)
            .await?;
        builder = match body {
            DispatchBody::Empty => builder,
            DispatchBody::Bytes(bytes) => builder.body(bytes),
            DispatchBody::Stream(stream) => builder.body(stream),
        };
        Ok(builder.send().await?)
    }

    /// Send a digest request, retrying once when the server challenges or reports a stale nonce.
    async fn send_digest(
        &self,
        method: Method,
        url: Url,
        headers: HeaderMap,
        body: Option<Bytes>,
        options: &RequestOptions,
    ) -> Result<Response, Error> {
        let mut refreshed = false;
        loop {
            // Decide from the context used for this attempt. Checking after the
            // response would treat another task's handshake as our own and skip the retry.
            let sent_with_digest = self.digest_auth.lock().await.is_some();
            let mut builder = self.request_builder(&method, &url, &headers, options);
            builder = self
                .apply_authentication(builder, &method, &url, body.as_deref())
                .await?;
            if let Some(bytes) = &body {
                builder = builder.body(bytes.clone());
            }
            let response = builder.send().await?;
            if response.status().as_u16() != 401 || refreshed {
                return Ok(response);
            }
            let www_auth = match response.headers().get("www-authenticate") {
                Some(value) => value.to_str()?.to_owned(),
                None => return Ok(response),
            };
            let parsed = digest_auth::parse(&www_auth)?;
            if sent_with_digest && !parsed.stale {
                return Ok(response);
            }
            *self.digest_auth.lock().await = Some(parsed);
            refreshed = true;
        }
    }

    fn request_builder(
        &self,
        method: &Method,
        url: &Url,
        headers: &HeaderMap,
        options: &RequestOptions,
    ) -> RequestBuilder {
        let mut builder = self.agent.request(method.clone(), url.as_str());
        if !headers.is_empty() {
            builder = builder.headers(headers.clone());
        }
        if let Some(timeout) = options.timeout {
            builder = builder.timeout(timeout);
        }
        builder
    }
}

fn apply_option_headers(headers: &mut HeaderMap, options: &RequestOptions) -> Result<(), Error> {
    if let Some(content_type) = &options.content_type {
        headers.insert(CONTENT_TYPE, HeaderValue::from_str(content_type)?);
    }
    if let Some(value) = &options.if_match {
        headers.insert(IF_MATCH, HeaderValue::from_str(value)?);
    }
    if let Some(value) = &options.if_none_match {
        headers.insert(IF_NONE_MATCH, HeaderValue::from_str(value)?);
    }
    if let Some(token) = &options.if_lock {
        headers.insert("if", HeaderValue::from_str(&format_if_lock(token))?);
    }
    if let Some(overwrite) = options.overwrite {
        headers.insert(
            "overwrite",
            HeaderValue::from_static(if overwrite { "T" } else { "F" }),
        );
    }
    Ok(())
}

pub(crate) fn format_lock_token(token: &str) -> String {
    let token = token.trim();
    if token.starts_with('<') && token.ends_with('>') {
        token.to_owned()
    } else {
        format!("<{token}>")
    }
}

pub(crate) fn format_if_lock(token: &str) -> String {
    let token = token.trim();
    if token.starts_with('(') {
        token.to_owned()
    } else {
        format!("({})", format_lock_token(token))
    }
}

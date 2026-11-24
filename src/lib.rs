//! Async WebDAV client built on reqwest.
//!
//! # Host and path
//!
//! [`ClientBuilder::set_host`] is the base URL. It can be an origin (`http://server`) or a
//! collection (`http://server/remote.php/dav/files/user`). Every method takes a path relative to
//! that base. One leading `/` is stripped, then the remainder is appended. `list` returns the
//! hrefs the server sent, which usually start at the origin. Pass those through
//! [`Client::href_to_path`] before giving them back to `get`, `delete`, `mv` or `cp`.
//!
//! # Authentication
//!
//! [`Auth::Basic`] is applied to every request. [`Auth::Digest`] streams upload bodies. When no
//! challenge is cached it sends `HEAD` first, then the body once. A stale nonce fails that upload
//! after the new challenge is stored; send the body again. Library-generated bodies are small and
//! are retried once. `qop=auth-int` is not used to pull a file into memory. Basic and anonymous
//! uploads are streamed. [`Client::start_request`] applies the current digest header and does not
//! retry.
//!
//! # Status codes
//!
//! A 207 Multi-Status response is success when every member is 2xx. If any member failed,
//! `delete`, `mv`, `cp`, `put` and `proppatch` return [`Error::Partial`].
//!
//! # TLS
//!
//! The default feature enables reqwest's default TLS backend and the `stream` feature, so a
//! `tokio::fs::File` can be passed to `put` and a download can be read with
//! [`Response::chunk`](reqwest::Response::chunk). Select `native-tls`, `rustls-tls` or
//! `rustls-tls-no-provider` instead when you need a specific backend. Keep `stream` in that list
//! when you still want file bodies.

use std::fmt::{self, Debug, Formatter};
use std::sync::Arc;

use bytes::Bytes;
use digest_auth::WwwAuthenticateHeader;
use reqwest::header::{HeaderMap, HeaderValue, CONTENT_TYPE};
use reqwest::{Method, RequestBuilder, Response};
use tokio::sync::Mutex;
use url::Url;

use crate::dispatch::{format_if_lock, format_lock_token, DispatchBody};
use crate::types::list_cmd::{ListEntity, ListMultiStatus, ListResponse};
pub use crate::types::*;

pub mod types;

mod authentication;
mod dispatch;
pub mod re_exports;

#[cfg(test)]
mod protocol_tests;

#[derive(Clone)]
pub struct Client {
    pub agent: reqwest::Client,
    pub host: String,
    pub auth: Auth,
    pub digest_auth: Arc<Mutex<Option<WwwAuthenticateHeader>>>,
}

#[derive(Debug, Clone)]
pub struct ClientBuilder {
    agent: Option<reqwest::Client>,
    host: Option<String>,
    auth: Option<Auth>,
}

impl Debug for Client {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("agent", &self.agent)
            .field("host", &self.host)
            .field("auth", &self.auth)
            .field("digest_auth", &self.digest_auth)
            .finish()
    }
}

impl Client {
    /// Build a request for `path` relative to the host base URL.
    ///
    /// The current `Authorization` header is applied when digest state already exists.
    /// This method does not retry a digest 401; the crate's own send methods do.
    pub async fn start_request(&self, method: Method, path: &str) -> Result<RequestBuilder, Error> {
        let url = join_url(&self.host, path)?;
        let mut builder = self.agent.request(method.clone(), url.as_str());
        builder = self
            .apply_authentication(builder, &method, &url, None)
            .await?;
        Ok(builder)
    }

    pub async fn get_raw(&self, path: &str) -> Result<Response, Error> {
        self.dispatch(
            Method::GET,
            path,
            HeaderMap::new(),
            DispatchBody::Empty,
            &RequestOptions::default(),
        )
        .await
    }

    /// Get a file from Webdav server
    ///
    /// `path` is relative to the host base URL. A single leading slash is stripped.
    pub async fn get(&self, path: &str) -> Result<Response, Error> {
        self.get_raw(path).await?.dav2xx().await
    }

    pub async fn put_raw<B: Into<reqwest::Body>>(
        &self,
        path: &str,
        body: B,
    ) -> Result<Response, Error> {
        self.put_raw_with(path, body, &RequestOptions::default())
            .await
    }

    /// Upload a file to the Webdav server.
    ///
    /// `body` may be any [`reqwest::Body`], including `Vec<u8>` and `String`.
    /// `path` is relative to the host base URL.
    pub async fn put<B: Into<reqwest::Body>>(&self, path: &str, body: B) -> Result<(), Error> {
        self.put_with(path, body, &RequestOptions::default()).await
    }

    /// [`put`](Client::put) with per-request options such as `Content-Type` and `If-Match`.
    pub async fn put_with<B: Into<reqwest::Body>>(
        &self,
        path: &str,
        body: B,
        options: &RequestOptions,
    ) -> Result<(), Error> {
        ensure_success(self.put_raw_with(path, body, options).await?).await
    }

    async fn put_raw_with<B: Into<reqwest::Body>>(
        &self,
        path: &str,
        body: B,
        options: &RequestOptions,
    ) -> Result<Response, Error> {
        let mut options = options.clone();
        if options.content_type.is_none() {
            options.content_type = Some("application/octet-stream".to_owned());
        }
        self.dispatch(
            Method::PUT,
            path,
            HeaderMap::new(),
            DispatchBody::Stream(body.into()),
            &options,
        )
        .await
    }

    pub async fn delete_raw(&self, path: &str) -> Result<Response, Error> {
        self.dispatch(
            Method::DELETE,
            path,
            HeaderMap::new(),
            DispatchBody::Empty,
            &RequestOptions::default(),
        )
        .await
    }

    /// Deletes the collection, file or folder at `path`.
    ///
    /// `path` is relative to the host base URL. A 207 response with a failed member returns
    /// [`Error::Partial`].
    pub async fn delete(&self, path: &str) -> Result<(), Error> {
        self.delete_with(path, &RequestOptions::default()).await
    }

    /// [`delete`](Client::delete) with per-request options such as `If-Match`.
    pub async fn delete_with(&self, path: &str, options: &RequestOptions) -> Result<(), Error> {
        let response = self
            .dispatch(
                Method::DELETE,
                path,
                HeaderMap::new(),
                DispatchBody::Empty,
                options,
            )
            .await?;
        ensure_success(response).await
    }

    pub async fn mkcol_raw(&self, path: &str) -> Result<Response, Error> {
        self.dispatch(
            dav_method(b"MKCOL"),
            path,
            HeaderMap::new(),
            DispatchBody::Empty,
            &RequestOptions::default(),
        )
        .await
    }

    /// Creates a directory at `path` relative to the host base URL.
    pub async fn mkcol(&self, path: &str) -> Result<(), Error> {
        ensure_success(self.mkcol_raw(path).await?).await
    }

    pub async fn unzip_raw(&self, path: &str) -> Result<Response, Error> {
        let mut headers = HeaderMap::new();
        headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_static("application/x-www-form-urlencoded"),
        );
        self.dispatch(
            Method::POST,
            path,
            headers,
            DispatchBody::Bytes(Bytes::from_static(b"method=UNZIP")),
            &RequestOptions::default(),
        )
        .await
    }

    /// Ask a Nextcloud server to unzip the archive at `path`.
    ///
    /// This is not part of RFC 4918. It sends `POST` with `method=UNZIP`.
    pub async fn unzip(&self, path: &str) -> Result<(), Error> {
        ensure_success(self.unzip_raw(path).await?).await
    }

    pub async fn mv_raw(&self, from: &str, to: &str) -> Result<Response, Error> {
        self.copy_move(dav_method(b"MOVE"), from, to, &RequestOptions::default())
            .await
    }

    /// Move or rename `from` to `to`. Both paths are relative to the host base URL.
    ///
    /// The `Destination` header is an absolute URI. A 207 response with a failed member returns
    /// [`Error::Partial`].
    pub async fn mv(&self, from: &str, to: &str) -> Result<(), Error> {
        self.mv_with(from, to, &RequestOptions::default()).await
    }

    /// [`mv`](Client::mv) with per-request options such as `overwrite` and `If-Match`.
    pub async fn mv_with(
        &self,
        from: &str,
        to: &str,
        options: &RequestOptions,
    ) -> Result<(), Error> {
        ensure_success(
            self.copy_move(dav_method(b"MOVE"), from, to, options)
                .await?,
        )
        .await
    }

    pub async fn cp_raw(&self, from: &str, to: &str, overwrite: bool) -> Result<Response, Error> {
        let options = RequestOptions {
            overwrite: Some(overwrite),
            ..RequestOptions::default()
        };
        self.copy_move(dav_method(b"COPY"), from, to, &options)
            .await
    }

    /// Copy `from` to `to`. Both paths are relative to the host base URL.
    ///
    /// Overwrites the destination. A 207 response with a failed member returns [`Error::Partial`].
    pub async fn cp(&self, from: &str, to: &str) -> Result<(), Error> {
        let options = RequestOptions {
            overwrite: Some(true),
            ..RequestOptions::default()
        };
        self.cp_with(from, to, &options).await
    }

    /// [`cp`](Client::cp) with per-request options. Overwrite stays enabled when `overwrite` is unset.
    pub async fn cp_with(
        &self,
        from: &str,
        to: &str,
        options: &RequestOptions,
    ) -> Result<(), Error> {
        let mut options = options.clone();
        if options.overwrite.is_none() {
            options.overwrite = Some(true);
        }
        ensure_success(
            self.copy_move(dav_method(b"COPY"), from, to, &options)
                .await?,
        )
        .await
    }

    pub async fn list_raw(&self, path: &str, depth: Depth) -> Result<Response, Error> {
        let body = r#"<?xml version="1.0" encoding="utf-8" ?>
            <D:propfind xmlns:D="DAV:">
                <D:allprop/>
            </D:propfind>
        "#;
        let mut headers = HeaderMap::new();
        insert_depth(&mut headers, &depth)?;
        headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_static("text/xml; charset=\"utf-8\""),
        );
        self.dispatch(
            dav_method(b"PROPFIND"),
            path,
            headers,
            DispatchBody::Bytes(Bytes::from(body)),
            &RequestOptions::default(),
        )
        .await
    }

    pub async fn list_rsp(&self, path: &str, depth: Depth) -> Result<Vec<ListResponse>, Error> {
        let reqwest_response = self.list_raw(path, depth).await?;
        let code = reqwest_response.status();
        if code.is_success() {
            let response = reqwest_response.text().await?;
            let mul: ListMultiStatus = serde_xml_rs::from_str(&response)?;
            Ok(mul.responses)
        } else {
            Err(Error::Decode(DecodeError::StatusMismatched(
                StatusMismatchedError {
                    response_code: code.as_u16(),
                    expected_code: 207,
                },
            )))
        }
    }

    /// List files and folders at `path` relative to the host base URL.
    ///
    /// Depth `0` applies only to the resource, `1` to the resource and its children, and
    /// `infinity` to every descendant. Returned hrefs are the raw server values. Convert them
    /// with [`href_to_path`](Client::href_to_path) before passing them back into other methods
    /// when `host` includes a path prefix.
    pub async fn list(&self, path: &str, depth: Depth) -> Result<Vec<ListEntity>, Error> {
        let responses = self.list_rsp(path, depth).await?;
        responses.into_iter().map(ListEntity::try_from).collect()
    }

    /// Convert a server href into a path that can be passed back to this client.
    ///
    /// Accepts an absolute path (`/remote.php/...`) or an absolute `http`/`https` URL on the same
    /// origin. The host base path is removed and each segment is percent-decoded once.
    pub fn href_to_path(&self, href: &str) -> Result<String, Error> {
        let base = Url::parse(&self.host)?;
        let target = resolve_href(&base, href)?;
        if target.scheme() != base.scheme()
            || target.host_str() != base.host_str()
            || target.port_or_known_default() != base.port_or_known_default()
        {
            return Err(href_not_under_base());
        }
        let base_path = trim_trailing_slash(base.path());
        let target_path = target.path();
        let remainder = if base_path == "/" || base_path.is_empty() {
            target_path.trim_start_matches('/')
        } else if target_path.trim_end_matches('/') == base_path {
            ""
        } else {
            let prefix = format!("{base_path}/");
            match target_path.strip_prefix(&prefix) {
                Some(rest) => rest,
                None => return Err(href_not_under_base()),
            }
        };
        let trailing = target_path.ends_with('/') && !remainder.is_empty();
        let mut decoded = String::new();
        for (index, segment) in remainder
            .split('/')
            .filter(|segment| !segment.is_empty())
            .enumerate()
        {
            if index > 0 {
                decoded.push('/');
            }
            decoded.push_str(&decode_percent(segment));
        }
        if trailing {
            decoded.push('/');
        }
        Ok(decoded)
    }

    /// Parse a response body as a WebDAV multistatus document.
    pub async fn response_multistatus(response: Response) -> Result<MultiStatus, Error> {
        let text = response.text().await?;
        MultiStatus::from_xml(&text)
    }

    /// Create a write lock. The token comes from the `Lock-Token` response header.
    pub async fn lock(&self, path: &str, options: &LockOptions) -> Result<LockResult, Error> {
        let mut headers = HeaderMap::new();
        insert_depth(&mut headers, &options.depth)?;
        if let Some(seconds) = options.timeout_seconds {
            headers.insert(
                "timeout",
                HeaderValue::from_str(&format!("Second-{seconds}"))?,
            );
        }
        headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_static("text/xml; charset=\"utf-8\""),
        );
        let response = self
            .dispatch(
                dav_method(b"LOCK"),
                path,
                headers,
                DispatchBody::Bytes(Bytes::from(lock_xml(options))),
                &RequestOptions::default(),
            )
            .await?;
        lock_result(response).await
    }

    /// Refresh an existing lock. `timeout_seconds` sets the WebDAV `Timeout` header.
    pub async fn refresh_lock(
        &self,
        path: &str,
        token: &str,
        timeout_seconds: Option<u64>,
    ) -> Result<LockResult, Error> {
        let mut headers = HeaderMap::new();
        headers.insert("if", HeaderValue::from_str(&format_if_lock(token))?);
        if let Some(seconds) = timeout_seconds {
            headers.insert(
                "timeout",
                HeaderValue::from_str(&format!("Second-{seconds}"))?,
            );
        }
        let response = self
            .dispatch(
                dav_method(b"LOCK"),
                path,
                headers,
                DispatchBody::Empty,
                &RequestOptions::default(),
            )
            .await?;
        match lock_result(response).await {
            Ok(result) => Ok(result),
            Err(Error::Decode(DecodeError::FieldNotFound(err))) if err.field == "lock-token" => {
                Ok(LockResult {
                    token: format_lock_token(token),
                })
            }
            Err(err) => Err(err),
        }
    }

    /// Remove a lock created by [`lock`](Client::lock).
    pub async fn unlock(&self, path: &str, token: &str) -> Result<(), Error> {
        let mut headers = HeaderMap::new();
        headers.insert(
            "lock-token",
            HeaderValue::from_str(&format_lock_token(token))?,
        );
        let response = self
            .dispatch(
                dav_method(b"UNLOCK"),
                path,
                headers,
                DispatchBody::Empty,
                &RequestOptions::default(),
            )
            .await?;
        ensure_success(response).await
    }

    /// Set or remove properties on `path`.
    ///
    /// A 207 response with a failed member returns [`Error::Partial`].
    pub async fn proppatch(&self, path: &str, changes: &[PropertyChange]) -> Result<(), Error> {
        let mut headers = HeaderMap::new();
        headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_static("text/xml; charset=\"utf-8\""),
        );
        let response = self
            .dispatch(
                dav_method(b"PROPPATCH"),
                path,
                headers,
                DispatchBody::Bytes(Bytes::from(property_update_xml(changes)?)),
                &RequestOptions::default(),
            )
            .await?;
        ensure_success(response).await
    }

    /// Send a REPORT body and return the parsed multistatus.
    ///
    /// `xml_body` is sent unchanged. Calendar and address-book queries are the caller's XML.
    /// Member statuses are returned even when some of them are not 2xx.
    pub async fn report(
        &self,
        path: &str,
        depth: Depth,
        xml_body: &str,
    ) -> Result<MultiStatus, Error> {
        let response = self.report_raw(path, depth, xml_body).await?;
        if !response.status().is_success() {
            return response.dav2xx().await.map(|_| MultiStatus {
                responses: Vec::new(),
            });
        }
        Client::response_multistatus(response).await
    }

    pub async fn report_raw(
        &self,
        path: &str,
        depth: Depth,
        xml_body: &str,
    ) -> Result<Response, Error> {
        let mut headers = HeaderMap::new();
        insert_depth(&mut headers, &depth)?;
        headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_static("text/xml; charset=\"utf-8\""),
        );
        self.dispatch(
            dav_method(b"REPORT"),
            path,
            headers,
            DispatchBody::Bytes(Bytes::from(xml_body.to_owned())),
            &RequestOptions::default(),
        )
        .await
    }

    async fn copy_move(
        &self,
        method: Method,
        from: &str,
        to: &str,
        options: &RequestOptions,
    ) -> Result<Response, Error> {
        let mut destination = join_url(&self.host, to)?;
        let _ = destination.set_username("");
        let _ = destination.set_password(None);
        let mut headers = HeaderMap::new();
        headers.insert("destination", HeaderValue::from_str(destination.as_str())?);
        self.dispatch(method, from, headers, DispatchBody::Empty, options)
            .await
    }
}

impl ClientBuilder {
    pub fn new() -> Self {
        Self {
            agent: None,
            host: None,
            auth: None,
        }
    }

    pub fn set_agent(mut self, agent: reqwest::Client) -> Self {
        self.agent = Some(agent);
        self
    }

    /// Base URL for later paths. See the crate docs for how this combines with method paths.
    pub fn set_host(mut self, host: String) -> Self {
        self.host = Some(host);
        self
    }

    pub fn set_auth(mut self, auth: Auth) -> Self {
        self.auth = Some(auth);
        self
    }

    pub fn build(self) -> Result<Client, Error> {
        Ok(Client {
            agent: if let Some(agent) = self.agent {
                agent
            } else {
                reqwest::Client::new()
            },
            host: self
                .host
                .ok_or(Error::Decode(DecodeError::FieldNotFound(FieldError {
                    field: "host".to_owned(),
                })))?,
            auth: if let Some(auth) = self.auth {
                auth
            } else {
                Auth::Anonymous
            },
            digest_auth: Arc::new(Default::default()),
        })
    }
}

pub(crate) fn join_url(host: &str, path: &str) -> Result<Url, Error> {
    let mut base = Url::parse(host)?;
    let relative = path.trim_start_matches('/');
    if relative.is_empty() {
        if !base.path().ends_with('/') {
            base.path_segments_mut()
                .map_err(|_| {
                    Error::ReqwestDecode(ReqwestDecodeError::Url(
                        url::ParseError::RelativeUrlWithoutBase,
                    ))
                })?
                .push("");
        }
        return Ok(base);
    }
    let trailing = relative.ends_with('/');
    {
        let mut segments = base.path_segments_mut().map_err(|_| {
            Error::ReqwestDecode(ReqwestDecodeError::Url(
                url::ParseError::RelativeUrlWithoutBase,
            ))
        })?;
        for segment in relative.split('/') {
            if segment.is_empty() {
                continue;
            }
            let decoded = decode_percent(segment);
            segments.push(&decoded);
        }
        if trailing {
            segments.push("");
        }
    }
    Ok(base)
}

fn resolve_href(base: &Url, href: &str) -> Result<Url, Error> {
    if href.starts_with("http://") || href.starts_with("https://") {
        return Ok(Url::parse(href)?);
    }
    if href.starts_with('/') {
        let mut origin = base.clone();
        origin.set_path("/");
        origin.set_query(None);
        origin.set_fragment(None);
        return Ok(origin.join(href)?);
    }
    join_url(base.as_str(), href)
}

fn trim_trailing_slash(path: &str) -> &str {
    if path == "/" {
        path
    } else {
        path.trim_end_matches('/')
    }
}

fn href_not_under_base() -> Error {
    Error::Decode(DecodeError::FieldNotFound(FieldError {
        field: "href".to_owned(),
    }))
}

fn decode_percent(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && bytes[index + 1].is_ascii_hexdigit()
            && bytes[index + 2].is_ascii_hexdigit()
        {
            let value = hex_value(bytes[index + 1]) << 4 | hex_value(bytes[index + 2]);
            decoded.push(value);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded)
        .unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned())
}

fn hex_value(byte: u8) -> u8 {
    match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'f' => byte - b'a' + 10,
        b'A'..=b'F' => byte - b'A' + 10,
        _ => 0,
    }
}

fn dav_method(name: &'static [u8]) -> Method {
    Method::from_bytes(name).expect("static WebDAV method")
}

fn insert_depth(headers: &mut HeaderMap, depth: &Depth) -> Result<(), Error> {
    let value = match depth {
        Depth::Number(value) => HeaderValue::from_str(&value.to_string())?,
        Depth::Infinity => HeaderValue::from_static("infinity"),
    };
    headers.insert("depth", value);
    Ok(())
}

async fn ensure_success(response: Response) -> Result<(), Error> {
    if response.status().as_u16() == 207 {
        let multi = Client::response_multistatus(response).await?;
        if multi.all_success() {
            Ok(())
        } else {
            Err(Error::Partial(multi))
        }
    } else {
        response.dav2xx().await?;
        Ok(())
    }
}

async fn lock_result(response: Response) -> Result<LockResult, Error> {
    let code = response.status().as_u16();
    if !response.status().is_success() || code == 207 {
        ensure_success(response).await?;
        return Err(Error::Decode(DecodeError::FieldNotFound(FieldError {
            field: "lock-token".to_owned(),
        })));
    }
    let token = response
        .headers()
        .get("lock-token")
        .ok_or_else(|| {
            Error::Decode(DecodeError::FieldNotFound(FieldError {
                field: "lock-token".to_owned(),
            }))
        })?
        .to_str()?
        .trim()
        .to_owned();
    Ok(LockResult { token })
}

fn lock_xml(options: &LockOptions) -> String {
    let scope = match options.scope {
        LockScope::Exclusive => "exclusive",
        LockScope::Shared => "shared",
    };
    let owner = match &options.owner_href {
        Some(href) => format!("<D:owner><D:href>{}</D:href></D:owner>", xml_escape(href)),
        None => String::new(),
    };
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><D:lockinfo xmlns:D=\"DAV:\"><D:lockscope><D:{scope}/></D:lockscope><D:locktype><D:write/></D:locktype>{owner}</D:lockinfo>"
    )
}

fn property_update_xml(changes: &[PropertyChange]) -> Result<String, Error> {
    let mut sets = String::new();
    let mut removes = String::new();
    for change in changes {
        match change {
            PropertyChange::Set { name, xmlns, value } => {
                sets.push_str(&property_element(name, xmlns, Some(value))?);
            }
            PropertyChange::Remove { name, xmlns } => {
                removes.push_str(&property_element(name, xmlns, None)?);
            }
        }
    }
    let mut body = String::from(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><D:propertyupdate xmlns:D=\"DAV:\">",
    );
    if !sets.is_empty() {
        body.push_str("<D:set><D:prop>");
        body.push_str(&sets);
        body.push_str("</D:prop></D:set>");
    }
    if !removes.is_empty() {
        body.push_str("<D:remove><D:prop>");
        body.push_str(&removes);
        body.push_str("</D:prop></D:remove>");
    }
    body.push_str("</D:propertyupdate>");
    Ok(body)
}

fn property_element(
    name: &str,
    xmlns: &Option<String>,
    inner: Option<&str>,
) -> Result<String, Error> {
    if !is_xml_name(name) {
        return Err(Error::Decode(DecodeError::FieldNotSupported(FieldError {
            field: name.to_owned(),
        })));
    }
    let (tag, xmlns_attr) = match xmlns {
        Some(namespace) => (
            name.to_owned(),
            format!(" xmlns=\"{}\"", xml_escape(namespace)),
        ),
        None => (format!("D:{name}"), String::new()),
    };
    Ok(match inner {
        Some(value) => format!("<{tag}{xmlns_attr}>{}</{tag}>", xml_escape(value)),
        None => format!("<{tag}{xmlns_attr}/>"),
    })
}

fn is_xml_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
}

fn xml_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(character),
        }
    }
    out
}

Reqwest dav
============

[![crates.io](https://img.shields.io/crates/v/reqwest_dav.svg)](https://crates.io/crates/reqwest_dav)
[![downloads](https://img.shields.io/crates/d/reqwest_dav.svg)](https://crates.io/crates/reqwest_dav)
[![recent downloads](https://img.shields.io/crates/dr/reqwest_dav.svg)](https://crates.io/crates/reqwest_dav)
[![Documentation](https://docs.rs/reqwest_dav/badge.svg)](https://docs.rs/reqwest_dav)
[![MIT/Apache-2 licensed](https://img.shields.io/crates/l/reqwest_dav.svg)](./LICENSE-APACHE)
[![CI](https://github.com/niuhuan/reqwest_dav/workflows/Rust/badge.svg)](https://github.com/niuhuan/reqwest_dav/actions?query=workflow%3ARust)


An async webdav client for rust with tokio and reqwest.

Minimum supported Rust version: 1.88.0. Changes are listed in [CHANGELOG.md](CHANGELOG.md).

## Install

```toml
[dependencies]
reqwest_dav = "0.4"
tokio = { version = "1", features = ["rt", "macros", "fs", "io-util"] }
```

The default features use reqwest's default TLS backend and turn on `stream`, which accepts a `tokio::fs::File` as a `put` body. To use rustls instead:

```toml
reqwest_dav = { version = "0.4", default-features = false, features = ["rustls-tls", "stream"] }
```

`native-tls` and `rustls-tls-no-provider` are the other backend features. Drop `stream` only if you never upload a file handle or wrap your own body stream.

## Features

- [x] Authentication
  - [x] Anonymous
  - [x] Basic
  - [x] Digest (streamed uploads; see below)
- [x] Files management
  - [x] Get, streamed with `chunk`
  - [x] Put, including a file body, with optional `Content-Type` and `If-Match`
  - [x] Mv
  - [x] Cp
  - [x] Delete
  - [x] Mkcol
  - [x] List
- [x] LOCK, refresh and UNLOCK
- [x] PROPPATCH
- [x] REPORT with a caller-supplied XML body
- [x] Nextcloud UNZIP (`POST` `method=UNZIP`)

## Authentication

```rust
use reqwest_dav::{Auth, ClientBuilder};

let anonymous = ClientBuilder::new()
    .set_host("http://server".to_owned())
    .set_auth(Auth::Anonymous)
    .build()?;

let basic = ClientBuilder::new()
    .set_host("http://server".to_owned())
    .set_auth(Auth::Basic("username".to_owned(), "password".to_owned()))
    .build()?;

let digest = ClientBuilder::new()
    .set_host("http://server".to_owned())
    .set_auth(Auth::Digest("username".to_owned(), "password".to_owned()))
    .build()?;
```

Omitting `set_auth` is the same as `Auth::Anonymous`.

Digest uploads are streamed. The file is not read into memory. When the client has no challenge yet, it sends `HEAD` to the same URL and then sends the body once with `Authorization`. `qop=auth-int` is not used to hash that stream. If the nonce is stale, that `put` fails after the new challenge is stored; call `put` again with the body.

Small bodies the library creates itself, such as PROPFIND XML, are retried once on a challenge or a stale nonce.

## Client

`Client::new` is not used directly. `ClientBuilder` builds a client with reqwest's default settings, which include no request timeout. Pass your own client when you need a timeout, a proxy, or custom certificates. That requires a direct `reqwest` 0.13 dependency.

```rust
let agent = reqwest::Client::builder()
    .timeout(std::time::Duration::from_secs(30))
    .build()?;
let client = ClientBuilder::new()
    .set_agent(agent)
    .set_host("http://server".to_owned())
    .build()?;
```

## Paths

`set_host` is the base URL. A method path is relative to that base. One leading `/` is removed, then the rest is appended and percent-encoded.

```text
host http://server + path /remote.php/dav/files/user/a.txt
    -> http://server/remote.php/dav/files/user/a.txt

host http://server/remote.php/dav/files/user + path a.txt
    -> http://server/remote.php/dav/files/user/a.txt
```

`list` returns the href from the server. That href usually starts at the origin, for example `/remote.php/dav/files/user/a.txt`. When the host already contains a path, pass the href through `href_to_path` before calling `get`, `delete`, `mv` or `cp`.

`Depth::Number(0)` lists only the resource. `Depth::Number(1)` includes its children. `Depth::Infinity` walks every descendant and can be expensive on a large tree.

`MOVE` and `COPY` send `Destination` as an absolute URI.

## Streaming

Uploads and downloads are streamed. `put` sends a `reqwest::Body` as it is produced. `get` returns the response after the status is checked, and the body stays unread until you pull it.

```rust
use tokio::io::AsyncWriteExt;

let upload = tokio::fs::File::open("local.bin").await?;
client.put("remote.bin", upload).await?;

let mut remote = client.get("remote.bin").await?;
let mut local = tokio::fs::File::create("copy.bin").await?;
while let Some(chunk) = remote.chunk().await? {
    local.write_all(&chunk).await?;
}
```

`chunk` yields one piece at a time, so a large file is not collected into a single buffer. `bytes` does that collection when you want the whole body at once. With the `stream` feature you can also pass `reqwest::Body::wrap_stream(...)` to `put`.

Digest follows the same path: the file is not buffered. See Authentication for the `HEAD` challenge and stale-nonce retry.

`cargo run --example stream` uploads a temp file and writes the download back out, against an in-process wiremock server.

## Requests

`get` returns the `reqwest::Response`. The streaming loop above is the usual way to save it. `bytes().await` reads the whole body into memory.

`put_with`, `delete_with`, `mv_with`, and `cp_with` take `RequestOptions`. Unset fields keep the normal defaults. `cp` still overwrites when `overwrite` is unset.

```rust
use std::time::Duration;
use reqwest_dav::RequestOptions;

let options = RequestOptions {
    content_type: Some("text/plain".to_owned()),
    if_match: Some("\"etag\"".to_owned()),
    timeout: Some(Duration::from_secs(30)),
    ..RequestOptions::default()
};
client.put_with("a.txt", "hello", &options).await?;
```

`timeout` applies only to that call.

## Partial success

A 207 Multi-Status result is success when every member is 2xx. Otherwise `delete`, `mv`, `cp`, `put`, and `proppatch` return `Error::Partial`:

```rust
use reqwest_dav::Error;

match client.delete("folder").await {
    Ok(()) => {}
    Err(Error::Partial(status)) => {
        for item in status.responses {
            println!("{} {}", item.href, item.status);
        }
    }
    Err(err) => return Err(err),
}
```

## Properties, locks, and reports

```rust
use reqwest_dav::{Depth, LockOptions, PropertyChange};

let locked = client.lock("a.txt", &LockOptions::default()).await?;
client.unlock("a.txt", &locked.token).await?;

client.proppatch("a.txt", &[PropertyChange::Set {
    name: "displayname".to_owned(),
    xmlns: None,
    value: "Hello".to_owned(),
}]).await?;

let xml = r#"<?xml version="1.0"?><D:sync-collection xmlns:D="DAV:"/>"#;
let report = client.report("/", Depth::Number(1), xml).await?;
```

`report` sends the XML unchanged and returns every multistatus member, including non-2xx ones. Calendar and address-book queries are that XML.

## Manual

Paths below are relative to `set_host`. A server href from `list` goes through `href_to_path` first when the host already contains a path.

List a folder. `Depth::Number(1)` is the resource plus its children. `Depth::Infinity` recurses through every descendant.

```rust
use reqwest_dav::list_cmd::ListEntity;
use reqwest_dav::Depth;

for entry in client.list("notes", Depth::Number(1)).await? {
    let path = client.href_to_path(entry.href())?;
    match entry {
        ListEntity::Folder(folder) => println!("dir  {path} {}", folder.tag.unwrap_or_default()),
        ListEntity::File(file) => println!("file {path} {} bytes", file.content_length),
    }
}
```

Create a folder, upload, download, rename, copy, and delete:

```rust
client.mkcol("notes").await?;
client.put("notes/a.txt", "hello").await?;
let text = client.get("notes/a.txt").await?.text().await?;
client.mv("notes/a.txt", "notes/b.txt").await?;
client.cp("notes/b.txt", "notes/c.txt").await?;
client.delete("notes/b.txt").await?;
```

`cp` overwrites an existing target. `mv` leaves the `Overwrite` header unset, and the server then uses its default, which is overwrite. Pass `overwrite: Some(false)` to `mv_with` or `cp_with` to refuse an existing target.

Conditional upload and a per-request timeout:

```rust
use std::time::Duration;
use reqwest_dav::RequestOptions;

client.put_with("notes/a.txt", "hello", &RequestOptions {
    content_type: Some("text/plain".to_owned()),
    if_match: Some("\"etag\"".to_owned()),
    timeout: Some(Duration::from_secs(30)),
    ..RequestOptions::default()
}).await?;
```

Lock a file, upload only while that lock is held, refresh the lock, then unlock:

```rust
use reqwest_dav::{LockOptions, RequestOptions};

let locked = client.lock("notes/a.txt", &LockOptions::default()).await?;
client.put_with("notes/a.txt", "hello", &RequestOptions {
    if_lock: Some(locked.token.clone()),
    ..RequestOptions::default()
}).await?;
client.refresh_lock("notes/a.txt", &locked.token, Some(600)).await?;
client.unlock("notes/a.txt", &locked.token).await?;
```

Change or remove a DAV property. `xmlns: None` sends the property in the `DAV:` namespace.

```rust
use reqwest_dav::PropertyChange;

client.proppatch("notes/a.txt", &[
    PropertyChange::Set {
        name: "displayname".to_owned(),
        xmlns: None,
        value: "Hello".to_owned(),
    },
    PropertyChange::Remove {
        name: "getcontentlanguage".to_owned(),
        xmlns: None,
    },
]).await?;
```

REPORT is a generic query. The body is your XML:

```rust
let xml = r#"<?xml version="1.0"?><D:sync-collection xmlns:D="DAV:"/>"#;
let found = client.report("notes", reqwest_dav::Depth::Number(1), xml).await?;
```

Nextcloud can unpack a zip that is already on the server. This is not part of RFC 4918:

```rust
client.unzip("notes/archive.zip").await?;
```

When a 207 body contains a failed member, match `Error::Partial` and read `responses`. Each item has `href` and `status`.

## Examples

```rust
use reqwest_dav::{Auth, ClientBuilder, Depth};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), reqwest_dav::Error> {
    let client = ClientBuilder::new()
        .set_host("http://server".to_owned())
        .set_auth(Auth::Basic("username".to_owned(), "password".to_owned()))
        .build()?;

    let entries = client
        .list("/remote.php/dav/files/username", Depth::Number(1))
        .await?;
    for entry in &entries {
        println!("{}", client.href_to_path(entry.href())?);
    }

    client.delete("1.txt").await?;
    Ok(())
}
```

`cargo run --example basic` starts an in-process wiremock server and runs list, put, move, and delete against it. No environment variables are required.

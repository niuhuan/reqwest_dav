//! Run a WebDAV client against an in-process wiremock server.
//!
//! ```text
//! cargo run --example basic
//! ```

use reqwest_dav::list_cmd::ListEntity;
use reqwest_dav::{Auth, ClientBuilder, Depth};
use wiremock::matchers::{basic_auth, method};
use wiremock::{Mock, MockServer, ResponseTemplate};

const LIST_XML: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<D:multistatus xmlns:D="DAV:">
    <D:response>
        <D:href>/notes/</D:href>
        <D:propstat>
            <D:status>HTTP/1.1 200 OK</D:status>
            <D:prop>
                <D:getlastmodified>Wed, 10 Apr 2019 14:00:00 GMT</D:getlastmodified>
                <D:resourcetype><D:collection/></D:resourcetype>
                <D:getetag>"folder"</D:getetag>
            </D:prop>
        </D:propstat>
    </D:response>
    <D:response>
        <D:href>/%E6%96%87%E4%BB%B6.txt</D:href>
        <D:propstat>
            <D:status>HTTP/1.1 200 OK</D:status>
            <D:prop>
                <D:getlastmodified>Wed, 10 Apr 2019 14:00:00 GMT</D:getlastmodified>
                <D:resourcetype/>
                <D:getetag>"file"</D:getetag>
                <D:getcontenttype>text/plain</D:getcontenttype>
                <D:getcontentlength>11</D:getcontentlength>
            </D:prop>
        </D:propstat>
    </D:response>
</D:multistatus>"#;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let server = MockServer::start().await;
    Mock::given(method("PROPFIND"))
        .and(basic_auth("demo", "secret"))
        .respond_with(ResponseTemplate::new(207).set_body_string(LIST_XML))
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(basic_auth("demo", "secret"))
        .respond_with(ResponseTemplate::new(201))
        .mount(&server)
        .await;
    Mock::given(method("MOVE"))
        .and(basic_auth("demo", "secret"))
        .respond_with(ResponseTemplate::new(204))
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(basic_auth("demo", "secret"))
        .respond_with(ResponseTemplate::new(204))
        .mount(&server)
        .await;

    let client = ClientBuilder::new()
        .set_host(server.uri())
        .set_auth(Auth::Basic("demo".to_owned(), "secret".to_owned()))
        .build()?;

    println!("mock server {}", server.uri());
    println!("list /");
    for entry in client.list("/", Depth::Number(1)).await? {
        let kind = match entry {
            ListEntity::Folder(_) => "folder",
            ListEntity::File(_) => "file",
        };
        println!("  {kind} {}", client.href_to_path(entry.href())?);
    }

    client.put("notes/hello.txt", "hello").await?;
    println!("put notes/hello.txt");

    client.mv("notes/hello.txt", "notes/已移动.txt").await?;
    println!("move notes/hello.txt -> notes/已移动.txt");

    client.delete("notes/已移动.txt").await?;
    println!("delete notes/已移动.txt");

    println!("requests seen by the server:");
    let requests = server.received_requests().await.unwrap();
    for request in requests {
        let destination = request
            .headers
            .get("destination")
            .and_then(|value| value.to_str().ok())
            .unwrap_or("-");
        println!(
            "  {} {} destination={destination}",
            request.method,
            request.url.path()
        );
    }
    Ok(())
}

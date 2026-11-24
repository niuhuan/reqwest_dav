use std::time::Duration;

use wiremock::matchers::{body_string, header, method};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::{
    join_url, Auth, Client, ClientBuilder, Depth, Error, LockOptions, LockScope, PropertyChange,
    RequestOptions,
};

fn client(host: String) -> Client {
    ClientBuilder::new().set_host(host).build().unwrap()
}

#[test]
fn joins_relative_and_leading_slash_the_same_way() {
    let relative = join_url("http://server/dav/user", "a.txt").unwrap();
    let rooted = join_url("http://server/dav/user", "/a.txt").unwrap();
    assert_eq!(relative.as_str(), rooted.as_str());
    assert_eq!(relative.path(), "/dav/user/a.txt");
}

#[test]
fn encodes_non_ascii_and_spaces_once() {
    let url = join_url("http://server/dav", "文件.txt").unwrap();
    assert_eq!(url.path(), "/dav/%E6%96%87%E4%BB%B6.txt");
    assert!(!url.path().contains("%25"));

    let spaced = join_url("http://server/dav", "my file.txt").unwrap();
    assert_eq!(spaced.path(), "/dav/my%20file.txt");

    let already = join_url("http://server/dav", "%E6%96%87%E4%BB%B6.txt").unwrap();
    assert_eq!(already.path(), "/dav/%E6%96%87%E4%BB%B6.txt");
}

#[test]
fn preserves_trailing_slash() {
    let url = join_url("http://server/dav", "folder/").unwrap();
    assert_eq!(url.path(), "/dav/folder/");
}

#[test]
fn href_to_path_round_trips_unicode() {
    let webdav = client("http://server/remote.php/dav/files/user".to_owned());
    let path = webdav
        .href_to_path("/remote.php/dav/files/user/%E6%96%87%E4%BB%B6.txt")
        .unwrap();
    assert_eq!(path, "文件.txt");
    let again = join_url(&webdav.host, &path).unwrap();
    assert_eq!(
        again.path(),
        "/remote.php/dav/files/user/%E6%96%87%E4%BB%B6.txt"
    );

    let absolute = webdav
        .href_to_path("http://server/remote.php/dav/files/user/a%20b.txt")
        .unwrap();
    assert_eq!(absolute, "a b.txt");
}

#[test]
fn href_outside_base_is_an_error() {
    let webdav = client("http://server/dav/user".to_owned());
    assert!(webdav.href_to_path("/other/a.txt").is_err());
}

#[test]
fn debug_redacts_passwords() {
    let auth = Auth::Basic("user".to_owned(), "s3cret".to_owned());
    let printed = format!("{auth:?}");
    assert!(printed.contains("user"));
    assert!(printed.contains("***"));
    assert!(!printed.contains("s3cret"));

    let digest = Auth::Digest("user".to_owned(), "s3cret".to_owned());
    assert!(!format!("{digest:?}").contains("s3cret"));

    let webdav = ClientBuilder::new()
        .set_host("http://server".to_owned())
        .set_auth(Auth::Basic("user".to_owned(), "s3cret".to_owned()))
        .build()
        .unwrap();
    assert!(!format!("{webdav:?}").contains("s3cret"));
}

#[tokio::test]
async fn move_destination_is_an_absolute_encoded_uri() {
    let mock_server = MockServer::start().await;
    Mock::given(method("MOVE"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&mock_server)
        .await;

    let host = format!("{}/base", mock_server.uri());
    let webdav = client(host.clone());
    webdav.mv("from.txt", "子 目录.txt").await.unwrap();

    let requests = mock_server.received_requests().await.unwrap();
    let destination = requests[0]
        .headers
        .get("destination")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(destination.starts_with(&mock_server.uri()));
    assert!(destination.contains("/base/"));
    assert!(destination.contains("%20"));
    assert!(!destination.contains('子'));
    assert!(!destination.contains(' '));
    assert_eq!(requests[0].url.path(), "/base/from.txt");
}

#[tokio::test]
async fn delete_207_partial_failure_is_an_error() {
    let mock_server = MockServer::start().await;
    let xml = r#"<?xml version="1.0" encoding="utf-8"?>
        <D:multistatus xmlns:D="DAV:">
            <D:response>
                <D:href>/ok</D:href>
                <D:status>HTTP/1.1 204 No Content</D:status>
            </D:response>
            <D:response>
                <D:href>/missing</D:href>
                <D:status>HTTP/1.1 404 Not Found</D:status>
            </D:response>
        </D:multistatus>"#;
    Mock::given(method("DELETE"))
        .respond_with(ResponseTemplate::new(207).set_body_string(xml))
        .mount(&mock_server)
        .await;

    let error = client(mock_server.uri())
        .delete("/folder")
        .await
        .unwrap_err();
    match error {
        Error::Partial(status) => {
            assert!(status
                .responses
                .iter()
                .any(|response| response.href == "/missing" && response.status == 404));
        }
        other => panic!("expected partial failure, got {other:?}"),
    }
}

#[tokio::test]
async fn delete_207_all_success_is_ok() {
    let mock_server = MockServer::start().await;
    let xml = r#"<?xml version="1.0" encoding="utf-8"?>
        <D:multistatus xmlns:D="DAV:">
            <D:response>
                <D:href>/a</D:href>
                <D:status>HTTP/1.1 204 No Content</D:status>
            </D:response>
        </D:multistatus>"#;
    Mock::given(method("DELETE"))
        .respond_with(ResponseTemplate::new(207).set_body_string(xml))
        .expect(1)
        .mount(&mock_server)
        .await;
    client(mock_server.uri()).delete("folder").await.unwrap();
    mock_server.verify().await;
}

#[tokio::test]
async fn put_with_sends_if_match_and_content_type() {
    let mock_server = MockServer::start().await;
    Mock::given(method("PUT"))
        .and(header("if-match", "\"etag\""))
        .and(header("content-type", "text/plain"))
        .respond_with(ResponseTemplate::new(201))
        .expect(1)
        .mount(&mock_server)
        .await;

    let options = RequestOptions {
        content_type: Some("text/plain".to_owned()),
        if_match: Some("\"etag\"".to_owned()),
        ..RequestOptions::default()
    };
    client(mock_server.uri())
        .put_with("/note.txt", "hello", &options)
        .await
        .unwrap();
    mock_server.verify().await;
}

#[tokio::test]
async fn copy_with_can_disable_overwrite() {
    let mock_server = MockServer::start().await;
    Mock::given(method("COPY"))
        .and(header("overwrite", "F"))
        .respond_with(ResponseTemplate::new(201))
        .expect(1)
        .mount(&mock_server)
        .await;
    let options = RequestOptions {
        overwrite: Some(false),
        ..RequestOptions::default()
    };
    client(mock_server.uri())
        .cp_with("a.txt", "b.txt", &options)
        .await
        .unwrap();
    mock_server.verify().await;
}

#[tokio::test]
async fn request_timeout_is_applied() {
    let mock_server = MockServer::start().await;
    Mock::given(method("DELETE"))
        .respond_with(ResponseTemplate::new(204).set_delay(Duration::from_secs(2)))
        .mount(&mock_server)
        .await;
    let options = RequestOptions {
        timeout: Some(Duration::from_millis(200)),
        ..RequestOptions::default()
    };
    let error = client(mock_server.uri())
        .delete_with("/slow", &options)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Reqwest(_)));
}

#[tokio::test]
async fn lock_unlock_proppatch_and_report() {
    let mock_server = MockServer::start().await;
    Mock::given(method("LOCK"))
        .respond_with(
            ResponseTemplate::new(200).append_header("Lock-Token", "<opaquelocktoken:abc>"),
        )
        .expect(2)
        .mount(&mock_server)
        .await;
    Mock::given(method("UNLOCK"))
        .and(header("lock-token", "<opaquelocktoken:abc>"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&mock_server)
        .await;
    Mock::given(method("PROPPATCH"))
        .respond_with(ResponseTemplate::new(207).set_body_string(
            r#"<?xml version="1.0" encoding="utf-8"?>
            <D:multistatus xmlns:D="DAV:">
                <D:response>
                    <D:href>/note.txt</D:href>
                    <D:status>HTTP/1.1 200 OK</D:status>
                </D:response>
            </D:multistatus>"#,
        ))
        .expect(1)
        .mount(&mock_server)
        .await;
    let report_body = r#"<?xml version="1.0"?><D:sync-collection xmlns:D="DAV:"/>"#;
    Mock::given(method("REPORT"))
        .and(header("depth", "1"))
        .and(body_string(report_body))
        .respond_with(ResponseTemplate::new(207).set_body_string(
            r#"<?xml version="1.0" encoding="utf-8"?>
            <D:multistatus xmlns:D="DAV:">
                <D:response>
                    <D:href>/note.txt</D:href>
                    <D:status>HTTP/1.1 200 OK</D:status>
                </D:response>
            </D:multistatus>"#,
        ))
        .expect(1)
        .mount(&mock_server)
        .await;

    let webdav = client(mock_server.uri());
    let options = LockOptions {
        scope: LockScope::Exclusive,
        owner_href: Some("me".to_owned()),
        depth: Depth::Infinity,
        timeout_seconds: Some(60),
    };
    let locked = webdav.lock("/note.txt", &options).await.unwrap();
    assert_eq!(locked.token, "<opaquelocktoken:abc>");
    webdav
        .refresh_lock("/note.txt", &locked.token, Some(30))
        .await
        .unwrap();
    webdav.unlock("/note.txt", &locked.token).await.unwrap();
    webdav
        .proppatch(
            "/note.txt",
            &[
                PropertyChange::Set {
                    name: "displayname".to_owned(),
                    xmlns: None,
                    value: "a<b&c".to_owned(),
                },
                PropertyChange::Remove {
                    name: "getcontentlanguage".to_owned(),
                    xmlns: None,
                },
            ],
        )
        .await
        .unwrap();
    let report = webdav
        .report("/note.txt", Depth::Number(1), report_body)
        .await
        .unwrap();
    assert_eq!(report.responses[0].status, 200);
    mock_server.verify().await;

    let requests = mock_server.received_requests().await.unwrap();
    let lock_body = String::from_utf8(requests[0].body.clone()).unwrap();
    assert!(lock_body.contains("<D:exclusive/>"));
    assert!(lock_body.contains("<D:write/>"));
    assert!(lock_body.contains("<D:href>me</D:href>"));
    assert_eq!(
        requests[0].headers.get("depth").unwrap().to_str().unwrap(),
        "infinity"
    );
    assert_eq!(
        requests[0]
            .headers
            .get("timeout")
            .unwrap()
            .to_str()
            .unwrap(),
        "Second-60"
    );
    assert_eq!(
        requests[1].headers.get("if").unwrap().to_str().unwrap(),
        "(<opaquelocktoken:abc>)"
    );
    let patch = requests
        .iter()
        .find(|request| request.method == "PROPPATCH")
        .unwrap();
    let patch_body = String::from_utf8(patch.body.clone()).unwrap();
    assert!(patch_body.contains("<D:propertyupdate"));
    assert!(patch_body.contains("<D:displayname>a&lt;b&amp;c</D:displayname>"));
    assert!(patch_body.contains("<D:getcontentlanguage/>"));
}

#[test]
fn basic_auth_builder_debug_does_not_leak_when_printed_from_builder() {
    let builder =
        ClientBuilder::new().set_auth(Auth::Digest("user".to_owned(), "s3cret".to_owned()));
    assert!(!format!("{builder:?}").contains("s3cret"));
}

//! Stream a file up and back down against an in-process wiremock server.
//!
//! ```text
//! cargo run --example stream
//! ```

use std::io::Write;

use reqwest_dav::{Auth, ClientBuilder};
use tokio::io::AsyncWriteExt;
use wiremock::matchers::{basic_auth, method};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let server = MockServer::start().await;
    Mock::given(method("PUT"))
        .and(basic_auth("demo", "secret"))
        .respond_with(ResponseTemplate::new(201))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(basic_auth("demo", "secret"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"hello-stream".to_vec()))
        .mount(&server)
        .await;

    let dir = std::env::temp_dir().join(format!("reqwest-dav-stream-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let src = dir.join("local.bin");
    let dst = dir.join("copy.bin");
    let mut file = std::fs::File::create(&src)?;
    file.write_all(b"hello-stream")?;
    file.sync_all()?;
    drop(file);

    let client = ClientBuilder::new()
        .set_host(server.uri())
        .set_auth(Auth::Basic("demo".to_owned(), "secret".to_owned()))
        .build()?;

    let upload = tokio::fs::File::open(&src).await?;
    client.put("remote.bin", upload).await?;
    println!("uploaded {}", src.display());

    let mut remote = client.get("remote.bin").await?;
    let mut local = tokio::fs::File::create(&dst).await?;
    let mut total = 0usize;
    while let Some(chunk) = remote.chunk().await? {
        total += chunk.len();
        local.write_all(&chunk).await?;
    }
    local.flush().await?;
    println!("downloaded {total} bytes to {}", dst.display());

    let saved = std::fs::read(&dst)?;
    assert_eq!(saved, b"hello-stream");
    std::fs::remove_dir_all(&dir)?;
    Ok(())
}

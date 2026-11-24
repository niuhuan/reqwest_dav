# Changelog

## Unreleased

## 0.4.0

- Request paths and `Destination` are percent-encoded, and `Destination` is an absolute URI.
- `delete`, `mv`, `cp`, `put` and `proppatch` return `Error::Partial` when a 207 Multi-Status body contains a failed member.
- Digest uploads are streamed. With no cached challenge the client sends `HEAD`, then the body once. A stale nonce fails that streamed upload after the challenge is updated. Small generated bodies still retry once.
- The default `stream` feature enables reqwest's `stream` feature so a file can be uploaded and a download can be read in chunks.
- `Debug` for `Auth` and `Client` redacts passwords.
- Added `RequestOptions` via `put_with`, `delete_with`, `mv_with` and `cp_with` (`Content-Type`, `Overwrite`, `If-Match`, `If-None-Match`, lock tokens, per-request timeout).
- Added `lock`, `refresh_lock`, `unlock`, `proppatch` and a generic `report`.
- Added `Client::href_to_path` and `ListEntity::href`.
- Minimum supported Rust version is 1.88.0. Current releases of `encoding_rs` and the ICU crates pulled in by `url` require it.

Earlier releases were not recorded in this file.

//! Per-request options and the LOCK / PROPPATCH inputs.

use super::Depth;
use std::time::Duration;

/// Options that apply to a single WebDAV call.
///
/// Existing methods keep their previous defaults. Use `put_with`, `delete_with`,
/// `mv_with` or `cp_with` to set any of these fields.
#[derive(Debug, Clone, Default)]
pub struct RequestOptions {
    /// `Content-Type` for this request. `put` / `put_with` use
    /// `application/octet-stream` when this is unset.
    pub content_type: Option<String>,
    /// `Overwrite` header. `T` when true, `F` when false.
    /// Leave unset on MOVE to omit the header. COPY defaults to overwrite.
    pub overwrite: Option<bool>,
    /// `If-Match` header, usually a quoted etag.
    pub if_match: Option<String>,
    /// `If-None-Match` header.
    pub if_none_match: Option<String>,
    /// Lock token written as an `If` header. Angle brackets are added when missing.
    pub if_lock: Option<String>,
    /// Deadline for this request only.
    pub timeout: Option<Duration>,
}

/// Exclusive or shared write lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockScope {
    Exclusive,
    Shared,
}

/// Body of a LOCK request.
#[derive(Debug, Clone)]
pub struct LockOptions {
    pub scope: LockScope,
    /// Optional owner href recorded in the lock.
    pub owner_href: Option<String>,
    pub depth: Depth,
    /// `Timeout: Second-N` when set. The server chooses when this is unset.
    pub timeout_seconds: Option<u64>,
}

impl Default for LockOptions {
    fn default() -> Self {
        Self {
            scope: LockScope::Exclusive,
            owner_href: None,
            depth: Depth::Infinity,
            timeout_seconds: None,
        }
    }
}

/// Token returned by LOCK, suitable for UNLOCK and `RequestOptions::if_lock`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockResult {
    pub token: String,
}

/// One property to set or remove with PROPPATCH.
#[derive(Debug, Clone)]
pub enum PropertyChange {
    Set {
        name: String,
        /// Namespace URI. `None` sends the property in the `DAV:` namespace.
        xmlns: Option<String>,
        value: String,
    },
    Remove {
        name: String,
        /// Namespace URI. `None` sends the property in the `DAV:` namespace.
        xmlns: Option<String>,
    },
}

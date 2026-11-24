//! 207 Multi-Status bodies shared by DELETE, MOVE, COPY, PROPPATCH and REPORT.

use super::{DecodeError, Error, FieldError};
use serde_derive::Deserialize;

/// One href and the HTTP status that applies to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HrefStatus {
    pub href: String,
    pub status: u16,
}

/// Parsed WebDAV multistatus body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MultiStatus {
    pub responses: Vec<HrefStatus>,
}

impl MultiStatus {
    /// True when every member status is in the 2xx range.
    ///
    /// An empty body is treated as success.
    pub fn all_success(&self) -> bool {
        self.responses
            .iter()
            .all(|response| (200..300).contains(&response.status))
    }

    pub fn from_xml(xml: &str) -> Result<Self, Error> {
        let parsed: RawMultiStatus = serde_xml_rs::from_str(xml)?;
        let mut responses = Vec::new();
        for response in parsed.responses {
            responses.extend(response.into_statuses()?);
        }
        Ok(MultiStatus { responses })
    }
}

#[derive(Deserialize)]
struct RawMultiStatus {
    #[serde(rename = "response", default)]
    responses: Vec<RawResponse>,
}

#[derive(Deserialize)]
struct RawResponse {
    href: String,
    status: Option<String>,
    #[serde(rename = "propstat", default)]
    prop_stat: Vec<RawPropStat>,
}

#[derive(Deserialize)]
struct RawPropStat {
    status: String,
}

impl RawResponse {
    fn into_statuses(self) -> Result<Vec<HrefStatus>, Error> {
        let href = self.href.trim().to_owned();
        if let Some(status) = self.status {
            return Ok(vec![HrefStatus {
                href,
                status: parse_status_code(&status)?,
            }]);
        }
        if self.prop_stat.is_empty() {
            return Err(missing_status());
        }
        let mut statuses = Vec::with_capacity(self.prop_stat.len());
        for prop_stat in self.prop_stat {
            statuses.push(HrefStatus {
                href: href.clone(),
                status: parse_status_code(&prop_stat.status)?,
            });
        }
        Ok(statuses)
    }
}

fn parse_status_code(status: &str) -> Result<u16, Error> {
    status
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .ok_or_else(missing_status)
}

fn missing_status() -> Error {
    Error::Decode(DecodeError::FieldNotFound(FieldError {
        field: "status".to_owned(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_response_status_and_propstat() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
        <D:multistatus xmlns:D="DAV:">
            <D:response>
                <D:href>/ok.txt</D:href>
                <D:status>HTTP/1.1 204 No Content</D:status>
            </D:response>
            <D:response>
                <D:href>/locked.txt</D:href>
                <D:propstat>
                    <D:status>HTTP/1.1 423 Locked</D:status>
                </D:propstat>
            </D:response>
        </D:multistatus>"#;

        let parsed = MultiStatus::from_xml(xml).unwrap();
        assert_eq!(
            parsed.responses,
            vec![
                HrefStatus {
                    href: "/ok.txt".to_owned(),
                    status: 204,
                },
                HrefStatus {
                    href: "/locked.txt".to_owned(),
                    status: 423,
                },
            ]
        );
        assert!(!parsed.all_success());
    }

    #[test]
    fn all_success_when_every_member_is_2xx() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
        <D:multistatus xmlns:D="DAV:">
            <D:response>
                <D:href>/a</D:href>
                <D:status>HTTP/1.1 200 OK</D:status>
            </D:response>
            <D:response>
                <D:href>/b</D:href>
                <D:status>HTTP/1.1 204 No Content</D:status>
            </D:response>
        </D:multistatus>"#;
        let parsed = MultiStatus::from_xml(xml).unwrap();
        assert!(parsed.all_success());
    }
}

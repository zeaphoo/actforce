//! MIME parsing: raw RFC 5322 bytes → normalized mail or an ignore reason.
//!
//! Rules (design.md §12): prefer `text/plain`, convert HTML to text (keeping
//! links), never store raw HTML, keep inline images and attachments, and derive
//! a stable message id when `Message-ID` is missing.

use mail_parser::{MessageParser, MimeHeaders};
use sha2::{Digest, Sha256};

use crate::channels::support::connectors::email::config::EmailSecrets;
use crate::channels::support::connectors::ConnectorError;
use crate::channels::support::inbound::{ignore_reason, normalize_message_id, MailMeta};

#[derive(Debug, Clone)]
pub struct ParsedAttachment {
    pub filename: String,
    pub content_type: Option<String>,
    pub content_id: Option<String>,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct ParsedMail {
    pub external_message_id: String,
    pub from_address: String,
    pub from_name: String,
    pub reply_to: Option<String>,
    pub subject: Option<String>,
    pub content: String,
    pub references: Vec<String>,
    pub attachments: Vec<ParsedAttachment>,
}

#[derive(Debug)]
pub enum ParseOutcome {
    Ignored(&'static str),
    Mail(Box<ParsedMail>),
}

fn header<'a>(message: &'a mail_parser::Message<'a>, name: &str) -> Option<&'a str> {
    message
        .headers_raw()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.trim())
        .filter(|value| !value.is_empty())
}

/// Inline link targets before HTML→text conversion: html2text drops URLs by
/// default, and a mail without the URL is useless to an agent or a human.
fn inline_link_targets(html: &str) -> String {
    static LINK_RE: once_cell::sync::Lazy<regex::Regex> = once_cell::sync::Lazy::new(|| {
        regex::Regex::new(r#"(?is)<a\b[^>]*?href\s*=\s*["']([^"']+)["'][^>]*>(.*?)</a>"#)
            .expect("link regex")
    });
    LINK_RE
        .replace_all(html, |caps: &regex::Captures<'_>| {
            format!("{} ({})", &caps[2], &caps[1])
        })
        .to_string()
}

fn is_html_part(part: &mail_parser::MessagePart<'_>) -> bool {
    part.content_type()
        .and_then(|value| value.subtype())
        .map(|subtype| subtype.eq_ignore_ascii_case("html"))
        .unwrap_or(false)
}

fn html_to_text(html: &str) -> String {
    let html = inline_link_targets(html);
    html2text::from_read(html.as_bytes(), 100)
        .map(|text| text.trim().to_string())
        .unwrap_or_default()
}

fn body_text(message: &mail_parser::Message<'_>) -> String {
    // mail-parser classifies `text/html` parts as text bodies too, so the
    // subtype has to be checked before treating one as plain text.
    let mut plain = Vec::new();
    let mut html_parts = Vec::new();
    for part in message.text_bodies() {
        let Some(text) = part.text_contents().map(str::trim).filter(|text| !text.is_empty()) else {
            continue;
        };
        if is_html_part(part) {
            html_parts.push(text.to_string());
        } else {
            plain.push(text.to_string());
        }
    }
    if !plain.is_empty() {
        return plain.join("\n\n");
    }
    if html_parts.is_empty() {
        for part in message.html_bodies() {
            if let Some(text) = part.text_contents().map(str::trim).filter(|text| !text.is_empty()) {
                html_parts.push(text.to_string());
            }
        }
    }
    for html in html_parts {
        let text = html_to_text(&html);
        if !text.is_empty() {
            return text;
        }
    }
    String::new()
}

fn reference_ids(raw: Option<&str>) -> Vec<String> {
    raw.map(|value| {
        value
            .split_whitespace()
            .map(normalize_message_id)
            .filter(|id| id.contains('@'))
            .collect()
    })
    .unwrap_or_default()
}

fn fallback_message_id(
    from: &str,
    date: Option<&str>,
    subject: &str,
    content: &str,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(from.as_bytes());
    hasher.update(b"\n");
    hasher.update(date.unwrap_or_default().as_bytes());
    hasher.update(b"\n");
    hasher.update(subject.as_bytes());
    hasher.update(b"\n");
    hasher.update(content.as_bytes());
    let digest = hasher.finalize();
    format!("fallback-{}", digest.iter().map(|byte| format!("{byte:02x}")).collect::<String>())
}

/// Parse one raw message. `self_addresses` are the connector's own addresses
/// (used to drop mail loops).
pub fn parse(raw: &[u8], self_addresses: &[String]) -> ParseOutcome {
    let Some(message) = MessageParser::default().parse(raw) else {
        return ParseOutcome::Ignored("unparsable");
    };

    let from = message.from().and_then(|address| address.first());
    let from_address = from.and_then(|addr| addr.address()).unwrap_or("").trim().to_string();
    let from_name = from
        .and_then(|addr| addr.name())
        .unwrap_or("")
        .trim()
        .to_string();
    let reply_to = message
        .reply_to()
        .and_then(|address| address.first())
        .and_then(|addr| addr.address())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());

    let content = body_text(&message);
    let mut attachments = Vec::new();
    for part in message.attachments() {
        let data = part.contents();
        if data.is_empty() {
            continue;
        }
        attachments.push(ParsedAttachment {
            filename: part.attachment_name().unwrap_or("attachment.bin").to_string(),
            content_type: part
                .content_type()
                .map(|value| format!("{}/{}", value.ctype(), value.subtype().unwrap_or("octet-stream"))),
            content_id: part.content_id().map(str::to_string),
            data: data.to_vec(),
        });
    }

    let auto_submitted = header(&message, "Auto-Submitted");
    let precedence = header(&message, "Precedence");
    let list_id = header(&message, "List-Id");
    let suppress = header(&message, "X-Auto-Response-Suppress");
    let content_type = header(&message, "Content-Type").unwrap_or("");
    let has_content = !content.trim().is_empty() || !attachments.is_empty();

    let meta = MailMeta {
        auto_submitted,
        precedence,
        list_id,
        auto_response_suppress: suppress.is_some(),
        is_report: content_type.to_ascii_lowercase().contains("multipart/report"),
        from: Some(from_address.as_str()).filter(|value| !value.is_empty()),
        has_content,
        self_addresses,
    };
    if let Some(reason) = ignore_reason(&meta) {
        return ParseOutcome::Ignored(reason);
    }

    let subject = message
        .subject()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let date = header(&message, "Date");

    let external_message_id = message
        .message_id()
        .map(normalize_message_id)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| {
            fallback_message_id(
                &from_address,
                date,
                subject.as_deref().unwrap_or(""),
                &content,
            )
        });

    let mut references = reference_ids(header(&message, "In-Reply-To"));
    references.extend(reference_ids(header(&message, "References")));
    references.dedup();

    ParseOutcome::Mail(Box::new(ParsedMail {
        external_message_id,
        from_address,
        from_name,
        reply_to,
        subject,
        content,
        references,
        attachments,
    }))
}

/// Quick password check without touching the network (used by `poll`).
pub fn require_secrets(secrets: &EmailSecrets) -> Result<(), ConnectorError> {
    secrets.validate()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT_MAIL: &str = "From: Zhang San <Zhang@Example.com>\r\n\
To: support@example.com\r\n\
Subject: Re: 回复: 订单问题\r\n\
Message-ID: <M1@client>\r\n\
In-Reply-To: <M0@client>\r\n\
References: <M0@client> <M00@client>\r\n\
Date: Mon, 1 Jan 2024 10:00:00 +0000\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/alternative; boundary=b1\r\n\
\r\n\
--b1\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
\r\n\
正文第一行\r\n\
--b1\r\n\
Content-Type: text/html; charset=utf-8\r\n\
\r\n\
<p>html 版本</p>\r\n\
--b1--\r\n";

    const HTML_ONLY: &str = "From: a@example.com\r\n\
Subject: html only\r\n\
Message-ID: <M2@client>\r\n\
Content-Type: text/html; charset=utf-8\r\n\
\r\n\
<p>点击 <a href=\"https://example.com/x\">链接</a></p>\r\n";

    const WITH_ATTACHMENT: &str = "From: a@example.com\r\n\
Subject: files\r\n\
Message-ID: <M3@client>\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=b2\r\n\
\r\n\
--b2\r\n\
Content-Type: text/plain\r\n\
\r\n\
see attached\r\n\
--b2\r\n\
Content-Type: application/pdf; name=\"report.pdf\"\r\n\
Content-Disposition: attachment; filename=\"report.pdf\"\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
JVBERi0xLjQK\r\n\
--b2--\r\n";

    fn parse_mail(raw: &str) -> ParsedMail {
        match parse(raw.as_bytes(), &[]) {
            ParseOutcome::Mail(mail) => *mail,
            ParseOutcome::Ignored(reason) => panic!("unexpected ignore: {reason}"),
        }
    }

    #[test]
    fn prefers_plain_text_and_decodes_headers() {
        let mail = parse_mail(TEXT_MAIL);
        assert_eq!(mail.external_message_id, "M1@client");
        assert_eq!(mail.from_address, "Zhang@Example.com");
        assert_eq!(mail.from_name, "Zhang San");
        assert_eq!(mail.subject.as_deref(), Some("Re: 回复: 订单问题"));
        assert_eq!(mail.content, "正文第一行");
        assert_eq!(mail.references, vec!["M0@client", "M00@client"]);
        assert!(mail.attachments.is_empty());
    }

    #[test]
    fn html_only_is_converted_with_links() {
        let mail = parse_mail(HTML_ONLY);
        assert!(mail.content.contains("链接"), "{}", mail.content);
        assert!(
            mail.content.contains("https://example.com/x"),
            "links are kept: {}",
            mail.content
        );
        assert!(!mail.content.contains("<p>"));
    }

    #[test]
    fn attachments_are_extracted() {
        let mail = parse_mail(WITH_ATTACHMENT);
        assert_eq!(mail.attachments.len(), 1);
        let attachment = &mail.attachments[0];
        assert_eq!(attachment.filename, "report.pdf");
        assert_eq!(attachment.content_type.as_deref(), Some("application/pdf"));
        assert!(attachment.data.starts_with(b"%PDF"));
    }

    #[test]
    fn missing_message_id_gets_a_stable_fallback() {
        let raw = "From: a@example.com\r\nSubject: no id\r\n\r\nhello\r\n";
        let first = parse_mail(raw);
        let second = parse_mail(raw);
        assert!(first.external_message_id.starts_with("fallback-"));
        assert_eq!(first.external_message_id, second.external_message_id);
    }

    #[test]
    fn ignored_mail_reasons() {
        let auto = "From: a@example.com\r\nSubject: auto\r\nMessage-ID: <A@x>\r\n\
                    Auto-Submitted: auto-replied\r\n\r\nhi\r\n";
        assert!(matches!(parse(auto.as_bytes(), &[]), ParseOutcome::Ignored("auto_submitted")));

        let bounce = "From: Mailer-Daemon@example.com\r\nSubject: bounced\r\n\
                      Message-ID: <B@x>\r\n\r\nfailure\r\n";
        assert!(matches!(parse(bounce.as_bytes(), &[]), ParseOutcome::Ignored("bounce_report")));

        let own = "From: support@example.com\r\nSubject: loop\r\nMessage-ID: <C@x>\r\n\r\nhi\r\n";
        assert!(matches!(
            parse(own.as_bytes(), &["support@example.com".to_string()]),
            ParseOutcome::Ignored("self_sent")
        ));

        let list = "From: a@example.com\r\nSubject: list\r\nMessage-ID: <D@x>\r\n\
                    List-Id: <list.example.com>\r\n\r\nhi\r\n";
        assert!(matches!(parse(list.as_bytes(), &[]), ParseOutcome::Ignored("list_id")));

        let empty = "From: a@example.com\r\nSubject: empty\r\nMessage-ID: <E@x>\r\n\r\n\r\n";
        assert!(matches!(parse(empty.as_bytes(), &[]), ParseOutcome::Ignored("empty")));
    }
}

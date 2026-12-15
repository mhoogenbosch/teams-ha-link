//! Toast content and safe toast XML.
//!
//! Text from MQTT is untrusted. It is only ever placed inside `<text>` elements after XML
//! escaping, so it can never add elements, attributes, images, actions or protocol launches.
//!
//! [`ToastContent`] is deliberately a struct and [`build_toast_xml`] renders it in one place,
//! so later additions (an image, buttons) become new optional fields and a few more lines in
//! the renderer, without changing callers.

/// What a toast shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToastContent {
    pub title: Option<String>,
    pub message: String,
}

/// Escapes text for use inside an XML element or attribute value and drops characters that
/// are not allowed in XML 1.0.
pub fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' | '\r' => out.push(c),
            c if (c as u32) < 0x20 => {}
            '\u{FFFE}' | '\u{FFFF}' => {}
            c => out.push(c),
        }
    }
    out
}

/// Builds the toast XML (`ToastGeneric` template, text only).
pub fn build_toast_xml(content: &ToastContent) -> String {
    let mut xml = String::from(r#"<toast><visual><binding template="ToastGeneric">"#);
    let title = content
        .title
        .as_deref()
        .filter(|t| !t.trim().is_empty())
        .unwrap_or("Home Assistant");
    xml.push_str("<text>");
    xml.push_str(&xml_escape(title));
    xml.push_str("</text><text>");
    xml.push_str(&xml_escape(&content.message));
    xml.push_str("</text></binding></visual></toast>");
    xml
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_everything() {
        assert_eq!(
            xml_escape(r#"<a href="x">&'</a>"#),
            "&lt;a href=&quot;x&quot;&gt;&amp;&apos;&lt;/a&gt;"
        );
        assert_eq!(xml_escape("a\u{0}b\u{7}c\nd"), "abc\nd");
    }

    #[test]
    fn injection_stays_text() {
        let evil = ToastContent {
            title: Some("</text><image src='file:///c:/x.png'/><text>".into()),
            message: "<actions><action activationType=\"protocol\" arguments=\"calc:\"/></actions>"
                .into(),
        };
        let xml = build_toast_xml(&evil);
        assert_eq!(xml.matches("<text>").count(), 2);
        assert!(!xml.contains("<image"));
        assert!(!xml.contains("<action"));
        assert!(xml.starts_with("<toast>"));
        assert!(xml.ends_with("</toast>"));
    }

    #[test]
    fn default_title() {
        let xml = build_toast_xml(&ToastContent {
            title: None,
            message: "hi".into(),
        });
        assert!(xml.contains("<text>Home Assistant</text><text>hi</text>"));
    }
}

//! Toast content and safe toast XML.
//!
//! Text from MQTT is untrusted. It is only ever placed inside `<text>` elements after XML
//! escaping, so it can never add elements, attributes, images, actions or protocol launches.
//!
//! [`ToastContent`] is deliberately a struct and [`build_toast_xml`] renders it in one place,
//! so later additions (an image, buttons) become new optional fields and a few more lines in
//! the renderer, without changing callers.

/// The error text when Windows notifications are turned off for the app: the only rich-toast
/// failure that marks notifications as limited (#71 review).
pub const NOTIFICATIONS_OFF: &str = "notifications are turned off";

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

/// Turns a local file path into a `file:///` URI for a toast image: forward slashes, and
/// every byte other than `A-Z a-z 0-9 - . _ ~ / :` percent-encoded (spaces, `#`, `%`,
/// non-ASCII user names).
pub fn file_uri(path: &std::path::Path) -> String {
    use std::fmt::Write as _;
    let s = path.to_string_lossy().replace('\\', "/");
    let mut out = String::from("file:///");
    for b in s.trim_start_matches('/').bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/' | b':') {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// Builds the XML of a rich toast (#59): the text as in [`build_toast_xml`], an optional
/// image (`image_uri`, a `file:///` URI of a PNG the app wrote itself) and the buttons. The
/// buttons only carry fixed arguments with their index; a click starts nothing.
pub fn build_rich_toast_xml(
    content: &ToastContent,
    image_uri: Option<&str>,
    buttons: &[super::richtoast::Button],
) -> String {
    use super::richtoast::{BODY_ARGUMENT, button_argument};
    // Always the long duration, never `scenario="reminder"`: a reminder breaks through
    // Do not disturb, also while presenting or sharing the screen (#71 re-review). The
    // price: a click from the notification centre may not reach the app (no COM
    // activator), so the answer can then be `timeout`.
    let mut xml = format!(
        r#"<toast launch="{}" activationType="foreground" duration="long"><visual><binding template="ToastGeneric">"#,
        xml_escape(BODY_ARGUMENT)
    );
    let title = content
        .title
        .as_deref()
        .filter(|t| !t.trim().is_empty())
        .unwrap_or("Home Assistant");
    xml.push_str("<text>");
    xml.push_str(&xml_escape(title));
    xml.push_str("</text><text>");
    xml.push_str(&xml_escape(&content.message));
    xml.push_str("</text>");
    if let Some(uri) = image_uri {
        xml.push_str(r#"<image src=""#);
        xml.push_str(&xml_escape(uri));
        xml.push_str(r#""/>"#);
    }
    xml.push_str("</binding></visual>");
    if !buttons.is_empty() {
        xml.push_str("<actions>");
        for (i, b) in buttons.iter().enumerate() {
            xml.push_str(r#"<action content=""#);
            xml.push_str(&xml_escape(&b.title));
            xml.push_str(r#"" arguments=""#);
            xml.push_str(&xml_escape(&button_argument(i)));
            xml.push_str(r#"" activationType="foreground"/>"#);
        }
        xml.push_str("</actions>");
    }
    xml.push_str("</toast>");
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
    fn rich_toast_xml_keeps_everything_text() {
        use crate::core::richtoast::Button;
        let evil = ToastContent {
            title: Some("</text><image src='http://x'/>".into()),
            message: "m\"><action/>".into(),
        };
        let buttons = vec![
            Button {
                id: "open".into(),
                title: "Open\" arguments=\"calc:\" activationType=\"protocol".into(),
            },
            Button {
                id: "no".into(),
                title: "<b>No</b>".into(),
            },
        ];
        let xml = build_rich_toast_xml(
            &evil,
            Some("file:///C:/Users/a%20b/AppData/Local/TeamsHaLink/toast/1.png"),
            &buttons,
        );
        assert_eq!(xml.matches("<text>").count(), 2);
        assert_eq!(xml.matches("<image ").count(), 1);
        assert_eq!(xml.matches("<action ").count(), 2);
        assert!(!xml.contains("activationType=\"protocol"));
        assert!(!xml.contains("arguments=\"calc:"));
        // The text may say "http://", but only escaped: no image points to it.
        assert!(!xml.contains("src='http") && !xml.contains("src=\"http"));
        assert!(xml.contains(r#"arguments="thl;button;0""#));
        assert!(xml.contains(r#"arguments="thl;button;1""#));
        assert!(xml.contains(r#"launch="thl;body""#));
        // The button ids from MQTT are not in the XML at all.
        assert!(!xml.contains("open\""));
        // Also with buttons the long duration, never a reminder that breaks through
        // Do not disturb.
        assert!(xml.contains(r#"duration="long""#) && !xml.contains("scenario"));
        // Without image and buttons: no image, no actions, and the long duration.
        let plain = build_rich_toast_xml(&evil, None, &[]);
        assert!(!plain.contains("<image") && !plain.contains("<actions"));
        assert!(plain.contains(r#"duration="long""#) && !plain.contains("scenario"));
    }

    #[test]
    fn file_uris_are_percent_encoded() {
        let p =
            std::path::Path::new(r"C:\Users\Jän de Vries\AppData\Local\TeamsHaLink\toast\7.png");
        assert_eq!(
            file_uri(p),
            "file:///C:/Users/J%C3%A4n%20de%20Vries/AppData/Local/TeamsHaLink/toast/7.png"
        );
        assert_eq!(
            file_uri(std::path::Path::new("/tmp/x#y.png")),
            "file:///tmp/x%23y.png"
        );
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

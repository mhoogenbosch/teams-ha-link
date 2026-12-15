//! Windows toast notifications (WinRT). The XML is built by
//! [`build_toast_xml`](teams_ha_link::core::toast::build_toast_xml), which escapes all text.

use teams_ha_link::core::engine::PlatformError;
use teams_ha_link::core::toast::{ToastContent, build_toast_xml};
use windows::Data::Xml::Dom::XmlDocument;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
use windows::core::HSTRING;

use super::AUMID;
use super::util::map_err;

pub fn show(content: &ToastContent) -> Result<(), PlatformError> {
    let xml = build_toast_xml(content);
    let doc = XmlDocument::new().map_err(|e| map_err(&e))?;
    doc.LoadXml(&HSTRING::from(xml)).map_err(|e| map_err(&e))?;
    let toast = ToastNotification::CreateToastNotification(&doc).map_err(|e| map_err(&e))?;
    let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(AUMID))
        .map_err(|e| map_err(&e))?;
    notifier.Show(&toast).map_err(|e| map_err(&e))
}

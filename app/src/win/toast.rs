//! Windows toast notifications (WinRT). The XML is built by
//! [`build_toast_xml`](teams_ha_link::core::toast::build_toast_xml) and
//! [`build_rich_toast_xml`](teams_ha_link::core::toast::build_rich_toast_xml), which escape
//! all text.

use std::time::{Duration, Instant, SystemTime};

use teams_ha_link::core::engine::{PlatformError, PlatformEvent};
use teams_ha_link::core::richtoast::{Outcome, parse_activation};
use teams_ha_link::core::toast::{NOTIFICATIONS_OFF, ToastContent, build_toast_xml};
use tokio::sync::mpsc::UnboundedSender;
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::{DateTime, IReference, PropertyValue, TypedEventHandler};
use windows::UI::Notifications::{
    NotificationSetting, ToastActivatedEventArgs, ToastDismissalReason, ToastDismissedEventArgs,
    ToastFailedEventArgs, ToastNotification, ToastNotificationManager,
};
use windows::core::{HSTRING, IInspectable, Interface};

use super::AUMID;
use super::util::map_err;

/// Notification-centre group of the rich toasts (#59); the tag is the serial number.
const RICH_GROUP: &str = "thl-rich";
/// Notification-centre group of the plain toasts, so they can be removed before a
/// confirmation question (pre-release review N1).
const PLAIN_GROUP: &str = "thl-plain";
/// 100-ns intervals between 1601-01-01 (WinRT `DateTime`) and 1970-01-01.
const EPOCH_DIFF_TICKS: u128 = 116_444_736_000_000_000;

/// Shows a plain toast. `tag` is unique per toast, so a toast never replaces an earlier one
/// in [`PLAIN_GROUP`].
pub fn show(content: &ToastContent, tag: u64) -> Result<ToastNotification, PlatformError> {
    let xml = build_toast_xml(content);
    let doc = XmlDocument::new().map_err(|e| map_err(&e))?;
    doc.LoadXml(&HSTRING::from(xml)).map_err(|e| map_err(&e))?;
    let toast = ToastNotification::CreateToastNotification(&doc).map_err(|e| map_err(&e))?;
    toast
        .SetTag(&HSTRING::from(tag.to_string()))
        .map_err(|e| map_err(&e))?;
    toast
        .SetGroup(&HSTRING::from(PLAIN_GROUP))
        .map_err(|e| map_err(&e))?;
    let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(AUMID))
        .map_err(|e| map_err(&e))?;
    notifier.Show(&toast).map_err(|e| map_err(&e))?;
    Ok(toast)
}

/// Removes plain toasts from the screen (`ToastNotifier.Hide`, for the ones still known)
/// and every plain toast of the app from the notification centre
/// (`ToastNotificationHistory.RemoveGroup`). Errors are ignored: they may already be gone.
pub fn hide_plain(toasts: &[ToastNotification]) {
    if let Ok(n) = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(AUMID)) {
        for t in toasts {
            let _ = n.Hide(t);
        }
    }
    if let Ok(history) = ToastNotificationManager::History() {
        let _ = history.RemoveGroupWithId(&HSTRING::from(PLAIN_GROUP), &HSTRING::from(AUMID));
    }
}

/// `now + timeout` as a WinRT date for [`ToastNotification::SetExpirationTime`].
fn expiration(timeout: Duration) -> windows::core::Result<IReference<DateTime>> {
    let since_1970 = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        + timeout;
    let ticks = since_1970.as_nanos() / 100 + EPOCH_DIFF_TICKS;
    PropertyValue::CreateDateTime(DateTime {
        universal_time: i64::try_from(ticks).unwrap_or(i64::MAX),
    })?
    .cast()
}

/// Shows a rich toast (#59). Its outcome is sent to the engine as
/// [`PlatformEvent::RichToast`]; a click only sends the button index, nothing runs.
pub fn show_rich(
    serial: u64,
    xml: &str,
    timeout: Duration,
    tx: &UnboundedSender<PlatformEvent>,
) -> Result<ToastNotification, PlatformError> {
    let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(AUMID))
        .map_err(|e| map_err(&e))?;
    // Notifications turned off for the app (or by policy): say so instead of showing
    // nothing. A failed query does not block the toast.
    if let Ok(setting) = notifier.Setting()
        && setting != NotificationSetting::Enabled
    {
        return Err(PlatformError::Other(NOTIFICATIONS_OFF.into()));
    }
    let doc = XmlDocument::new().map_err(|e| map_err(&e))?;
    doc.LoadXml(&HSTRING::from(xml)).map_err(|e| map_err(&e))?;
    let toast = ToastNotification::CreateToastNotification(&doc).map_err(|e| map_err(&e))?;
    toast
        .SetTag(&HSTRING::from(serial.to_string()))
        .map_err(|e| map_err(&e))?;
    toast
        .SetGroup(&HSTRING::from(RICH_GROUP))
        .map_err(|e| map_err(&e))?;
    // Also gone from the notification centre when its time is up, even if the app stopped.
    if let Ok(when) = expiration(timeout) {
        let _ = toast.SetExpirationTime(&when);
    }

    let activated = tx.clone();
    toast
        .Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(
            move |_, args| {
                let arguments = args
                    .as_ref()
                    .and_then(|a| a.cast::<ToastActivatedEventArgs>().ok())
                    .and_then(|a| a.Arguments().ok())
                    .map(|h| h.to_string_lossy())
                    .unwrap_or_default();
                // Unknown arguments count as a click on the toast itself.
                let button = parse_activation(&arguments).unwrap_or(None);
                let _ = activated.send(PlatformEvent::RichToast {
                    serial,
                    outcome: Outcome::Activated(button),
                    at: Instant::now(),
                });
                Ok(())
            },
        ))
        .map_err(|e| map_err(&e))?;
    let dismissed = tx.clone();
    toast
        .Dismissed(&TypedEventHandler::<
            ToastNotification,
            ToastDismissedEventArgs,
        >::new(move |_, args| {
            // Only the user closing it ends it. `TimedOut` means the banner went to the
            // notification centre, where it can still be clicked; `ApplicationHidden` is us.
            let by_user = args
                .as_ref()
                .and_then(|a| a.Reason().ok())
                .is_some_and(|r| r == ToastDismissalReason::UserCanceled);
            if by_user {
                let _ = dismissed.send(PlatformEvent::RichToast {
                    serial,
                    outcome: Outcome::Dismissed,
                    at: Instant::now(),
                });
            }
            Ok(())
        }))
        .map_err(|e| map_err(&e))?;
    let failed = tx.clone();
    toast
        .Failed(
            &TypedEventHandler::<ToastNotification, ToastFailedEventArgs>::new(move |_, _| {
                let _ = failed.send(PlatformEvent::RichToast {
                    serial,
                    outcome: Outcome::Failed,
                    at: Instant::now(),
                });
                Ok(())
            }),
        )
        .map_err(|e| map_err(&e))?;
    notifier.Show(&toast).map_err(|e| map_err(&e))?;
    Ok(toast)
}

/// Removes a rich toast from the screen and the notification centre. Errors are ignored:
/// it may already be gone.
pub fn hide_rich(serial: u64, toast: Option<&ToastNotification>) {
    if let Some(t) = toast
        && let Ok(n) = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(AUMID))
    {
        let _ = n.Hide(t);
    }
    if let Ok(history) = ToastNotificationManager::History() {
        let _ = history.RemoveGroupedTagWithId(
            &HSTRING::from(serial.to_string()),
            &HSTRING::from(RICH_GROUP),
            &HSTRING::from(AUMID),
        );
    }
}

/// Notification-centre group of the update question (#2).
const UPDATE_GROUP: &str = "thl-update";

/// Shows the update question (#2): `xml` from `core::update::question_toast_xml`. A click
/// on Install or Later calls `answer` with the button's arguments; a click on the toast
/// itself passes an empty string. Earlier questions are removed first.
pub fn show_update_question(
    xml: &str,
    answer: impl Fn(&str) + Send + Sync + 'static,
) -> Result<ToastNotification, PlatformError> {
    hide_update_question();
    let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(AUMID))
        .map_err(|e| map_err(&e))?;
    let doc = XmlDocument::new().map_err(|e| map_err(&e))?;
    doc.LoadXml(&HSTRING::from(xml)).map_err(|e| map_err(&e))?;
    let toast = ToastNotification::CreateToastNotification(&doc).map_err(|e| map_err(&e))?;
    toast
        .SetGroup(&HSTRING::from(UPDATE_GROUP))
        .map_err(|e| map_err(&e))?;
    toast
        .SetTag(&HSTRING::from("question"))
        .map_err(|e| map_err(&e))?;
    toast
        .Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(
            move |_, args| {
                let arguments = args
                    .as_ref()
                    .and_then(|a| a.cast::<ToastActivatedEventArgs>().ok())
                    .and_then(|a| a.Arguments().ok())
                    .map(|h| h.to_string_lossy())
                    .unwrap_or_default();
                answer(&arguments);
                Ok(())
            },
        ))
        .map_err(|e| map_err(&e))?;
    notifier.Show(&toast).map_err(|e| map_err(&e))?;
    Ok(toast)
}

/// Removes the update question from the notification centre. Errors are ignored.
pub fn hide_update_question() {
    if let Ok(history) = ToastNotificationManager::History() {
        let _ = history.RemoveGroupWithId(&HSTRING::from(UPDATE_GROUP), &HSTRING::from(AUMID));
    }
}
